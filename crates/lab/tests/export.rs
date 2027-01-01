//! Games written for the validator of infinitechess.org.
//!
//! The validator takes a list of games in ICN. It insists on the exact syntax,
//! on legal moves, on games that go on no longer than the rules allow, and on
//! endings that are what the board says they are. The first function checks the
//! syntax as strictly as the website does; our own reader is more liberal.

#![cfg(unix)]

mod common;

use common::{Room, chess_book};
use limitless::icn;
use limitless::movegen::Breadth;
use limitless::piece::Color;
use limitless::position::Position;
use limitless::variants;
use std::collections::BTreeMap;

/// Tags in the order in which the website writes them.
const TAGS: [&str; 11] = [
    "Event",
    "Site",
    "Variant",
    "Round",
    "UTCDate",
    "UTCTime",
    "TimeControl",
    "White",
    "Black",
    "Result",
    "Termination",
];

/// A game taken apart: the tags and the moves without comments.
type Parts<'a> = (Vec<(&'a str, &'a str)>, Vec<&'a str>);

/// Takes a game apart. Fails where the website would not understand it.
fn dissect(text: &str) -> Result<Parts<'_>, String> {
    let error = |what: &str, rest: &str| {
        let rest: String = rest.chars().take(60).collect();
        Err(format!("{what} at {rest:?}"))
    };
    // `[Name "value"]`, each followed by one space.
    let mut tags = Vec::new();
    let mut rest = text;
    while let Some(tag) = rest.strip_prefix('[') {
        let parts = tag.split_once(" \"").and_then(|(name, r)| {
            let (value, r) = r.split_once('"')?;
            Some((name, value, r.strip_prefix("] ")?))
        });
        let Some((name, value, r)) = parts else {
            return error("bad tag", rest);
        };
        let letters = !name.is_empty() && name.bytes().all(|b| b.is_ascii_alphabetic());
        if !letters || !(1..=200).contains(&value.chars().count()) {
            return error("bad tag", rest);
        }
        tags.push((name, value));
        rest = r;
    }
    let mut order = TAGS.iter();
    if !tags.iter().all(|(n, _)| order.any(|t| t == n)) {
        return error("tags out of order", text);
    }
    // The position is that of the variant, with all rules, in the strict order.
    let named = tags.iter().find(|(n, _)| *n == "Variant");
    let variant = named.and_then(|(_, v)| variants::all().iter().find(|w| w.name == *v));
    let Some(variant) = variant else {
        return error("unknown variant", text);
    };
    let Some(moves) = rest.strip_prefix(variant.icn) else {
        return error("another position", rest);
    };
    if moves.trim().is_empty() {
        return Ok((tags, Vec::new()));
    }
    let Some(moves) = moves.strip_prefix(' ') else {
        return error("no space before the moves", moves);
    };
    // `x,y>x,y=Q{comment}`, separated by bars.
    let integer = |text: &str| {
        let digits = text.strip_prefix('-').unwrap_or(text);
        let zero = digits.starts_with('0') && text != "0";
        !digits.is_empty() && !zero && digits.bytes().all(|b| b.is_ascii_digit())
    };
    let square = |text: &str| match text.split_once(',') {
        Some((x, y)) => integer(x) && integer(y),
        None => false,
    };
    let mut list = Vec::new();
    for item in moves.split('|') {
        let (mv, comment) = item.split_once('{').unwrap_or((item, "none}"));
        let Some(comment) = comment.strip_suffix('}').filter(|c| !c.is_empty()) else {
            return error("bad comment", item);
        };
        // Commands in comments look like `[%eval +0.35]`.
        if comment.contains(['{', '}'])
            || comment.matches("[%").count() != comment.matches(']').count()
        {
            return error("bad comment", item);
        }
        let (squares, promotion) = mv.split_once('=').unwrap_or((mv, "Q"));
        let good = match squares.split_once('>') {
            Some((from, to)) => square(from) && square(to),
            None => false,
        };
        let letters = (1..=2).contains(&promotion.len())
            && (promotion.bytes().all(|b| b.is_ascii_uppercase())
                || promotion.bytes().all(|b| b.is_ascii_lowercase()));
        if !good || !letters {
            return error("bad move", item);
        }
        list.push(mv);
    }
    Ok((tags, list))
}

/// Checks a game like the validator. Returns its termination.
fn validate(text: &str) -> Result<String, String> {
    let (tags, moves) = dissect(text)?;
    let game = icn::parse(text)?;
    let tag = |name: &str| game.tag(name).ok_or_else(|| format!("no tag {name}"));
    if game.moves.len() != moves.len() || game.tags.len() != tags.len() {
        return Err("the two readers disagree".into());
    }
    let mut pos = Position::new(&game.setup.clone().ok_or("no position")?)?;
    for (i, (m, text)) in game.moves.iter().zip(&moves).enumerate() {
        if let Some(o) = pos.outcome() {
            return Err(format!("the game was over after {i} moves: {:?}", o.reason));
        }
        let mv = pos
            .find_move(*m)
            .ok_or_else(|| format!("move {} is illegal: {text}", i + 1))?;
        // Promotions are written in the case of the side that promotes.
        if let Some((_, letters)) = text.split_once('=') {
            let upper = letters.bytes().all(|b| b.is_ascii_uppercase());
            if upper != (pos.turn() == Color::White) {
                return Err(format!("wrong case in {text}"));
            }
        }
        pos.play(mv);
    }
    let (result, termination) = (tag("Result")?, tag("Termination")?);
    let agreed = [
        "Maximum moves reached",
        "Material adjudication",
        "Max-ply adjudication",
    ];
    match pos.outcome() {
        Some(o) => {
            let expected = (o.result(), o.reason.termination(pos.rules.move_rule));
            if (result, termination) != (expected.0, expected.1.as_str()) {
                return Err(format!("{result} {termination:?} instead of {expected:?}"));
            }
        }
        None if agreed.iter().any(|a| termination.starts_with(a)) => {}
        None => return Err(format!("not over, but {termination:?}")),
    }
    let date = tag("UTCDate")?.split('.').map(str::len);
    let time = tag("UTCTime")?.split(':').map(str::len);
    if !date.eq([4, 2, 2]) || !time.eq([2, 2, 2]) {
        return Err("bad date".into());
    }
    Ok(termination.to_string())
}

/// Exports runs and checks all their games. Counts the terminations.
#[track_caller]
fn export(room: &Room, runs: &str, games: usize) -> BTreeMap<String, usize> {
    room.lab(&format!("export {runs} --out games.json"))
        .expect(0, &[&format!("{games} games written to games.json")]);
    let list = room.json("games.json");
    let list = list.as_arr().expect("a list");
    assert_eq!(list.len(), games);
    let mut endings = BTreeMap::new();
    let mut records = runs.split(' ').flat_map(|run| records(room, run));
    for game in list {
        let text = game.as_str().expect("a list of texts");
        let ending = validate(text).unwrap_or_else(|e| panic!("{e}\n{text}"));
        *endings.entry(ending).or_default() += 1;
        let (tags, moves) = records.next().unwrap();
        for tag in tags {
            assert!(text.contains(&tag), "{tag} is not in\n{text}");
        }
        assert!(text.ends_with(&moves), "{moves}\nis not in\n{text}");
    }
    endings
}

/// What has to be written about the games of a run: some of the tags, and the
/// moves with what the engines said about them.
fn records(room: &Room, run: &str) -> Vec<(Vec<String>, String)> {
    let mut records = Vec::new();
    for pair in room.log(run) {
        for game in common::list(&pair, "games") {
            if game.get("fault").is_some() {
                continue;
            }
            let players = ["Limitless new", "Limitless base"];
            let white = common::uint(game, "white") as usize;
            let tags = vec![
                format!("[Round \"{}\"]", common::uint(&pair, "pair") + 1),
                format!("[White \"{}\"]", players[white]),
                format!("[Black \"{}\"]", players[1 - white]),
                format!("[Result \"{}\"]", common::text(game, "result")),
            ];
            let mut moves: Vec<String> = common::text(&pair, "opening")
                .split_whitespace()
                .map(String::from)
                .collect();
            for (i, text) in common::text(game, "moves").split_whitespace().enumerate() {
                let number = |column: &str| common::list(game, column)[i].as_f64().unwrap();
                moves.push(format!(
                    "{text}{{[%eval {:+.2}] depth {}, {} ms}}",
                    number("cp") / 100.0,
                    number("depth"),
                    number("ms")
                ));
            }
            records.push((tags, moves.join("|")));
        }
    }
    records
}

#[test]
fn every_ending_is_what_the_board_says() {
    let room = Room::new("export");
    // A book as it is made for real tests, only smaller and with odd openings.
    room.lab(
        "book --out small.txt --variants wide --per-variant 2 --nodes 20 --verify 60 \
         --band 3000 --min-plies 1 --max-plies 4 --sample 4",
    )
    .expect(0, &["32 openings written to small.txt"]);
    // The remaining variants favour one side, so take the first and last move.
    let mut book = room.read("small.txt");
    for v in variants::all() {
        if !book.contains(&format!("\n{}\t", v.code)) {
            let mut pos = Position::new(&v.setup()).unwrap();
            let moves = pos.legal_candidates(Breadth::Narrow);
            for mv in [moves[0], moves[moves.len() - 1]] {
                book += &format!("{}\t{}\n", v.code, icn::write_move(&pos, mv));
            }
        }
    }
    room.write("small.txt", &book);
    room.engine("a", &["random"]);
    room.engine("b", &["random", "seed:1"]);
    let run = "match --new a --base b --tc nodes=1";
    // By name, because the set called "all" leaves out the showcase Omega, in
    // which Black begins.
    let codes: Vec<&str> = variants::all().iter().map(|v| v.code).collect();
    let all = format!(
        "--book small.txt --variants {} --max-games 80",
        codes.join(",")
    );
    room.lab(&format!("{run} {all} --max-plies 100 --out all"))
        .expect(0, &["Games  80"]);
    let mut endings = export(&room, "all", 80);

    // Random games on the small board, until the rules end them.
    let mut runs = vec!["all".to_string()];
    let natural = ["50-move rule", "Insufficient material"];
    while !natural.iter().all(|n| endings.contains_key(*n)) {
        let out = format!("random{}", runs.len());
        assert!(runs.len() < 12, "no such endings in 100 games: {endings:?}");
        room.lab(&format!(
            "{run} --book book.txt --variants Chess --seed {} --max-games 8 --out {out} \
             --no-adjudication --max-plies 5000",
            runs.len()
        ))
        .expect(0, &[]);
        for (ending, n) in export(&room, &out, 8) {
            *endings.entry(ending).or_default() += n;
        }
        runs.push(out);
    }

    // Mates and repetitions.
    room.engine("c", &["lose:50"]);
    room.engine("d", &["lose:50", "seed:1"]);
    let chess = "--book book.txt --variants Chess --tc nodes=1";
    room.lab(&format!(
        "match --new c --base d {chess} --max-games 20 --out mates"
    ))
    .expect(0, &[]);
    runs.push("mates".into());

    // Stalemate after ten moves, the last of which is up to the engines.
    room.write(
        "stalemate.txt",
        "Chess\t5,2>5,3 1,7>1,5 4,1>8,5 1,8>1,6 8,5>1,5 8,7>8,5 8,2>8,4 1,6>8,6 1,5>3,7 \
         6,7>6,6 3,7>4,7 5,8>6,7 4,7>2,7 4,8>4,3 2,7>2,8 4,3>8,7 2,8>3,8 6,7>7,6\n",
    );
    room.engine("e", &["say:3,8>5,6"]);
    room.lab(
        "match --new e --base e --self-test --book stalemate.txt --variants Chess --tc nodes=1 \
         --max-games 2 --out stalemate",
    )
    .expect(0, &["Stalemate 2"]);
    runs.push("stalemate".into());

    // Engines that see nothing but level positions.
    room.engine("f", &["random", "score:cp 0"]);
    room.engine("g", &["random", "score:cp 3", "seed:1"]);
    room.lab(&format!(
        "match --new f --base g {chess} --max-games 6 --out level"
    ))
    .expect(0, &["Material adjudication (draw)"]);
    runs.push("level".into());

    // All together in one file.
    let games = 80 + 8 * (runs.len() - 4) + 20 + 2 + 6;
    let endings = export(&room, &runs.join(" "), games);
    for ending in [
        "50-move rule",
        "Checkmate",
        "Insufficient material",
        "Material adjudication",
        "Material adjudication (draw)",
        "Max-ply adjudication",
        "Maximum moves reached",
        "Stalemate",
        "Threefold repetition",
    ] {
        assert!(
            endings.contains_key(ending),
            "{ending} is missing: {endings:?}"
        );
    }
    assert_eq!(endings.len(), 9, "{endings:?}");
}

/// The validator does not know games that were lost on time or broken off.
#[test]
fn games_with_faults_are_left_out() {
    let room = Room::new("export-faults");
    room.engine("late", &["wait:2500@move=2@once=mark"]);
    room.engine("base", &["lose:50"]);
    room.lab(
        "match --new late --base base --book book.txt --variants Chess --tc movetime=0.1 \
         --margin 1500 --max-games 8 --out slow",
    )
    .expect(0, &["FAULT  new: 1 x time loss"]);
    export(&room, "slow", 7);
    // The first game of a ruined pair was still a good one.
    room.engine("crashing", &["crash@game=4"]);
    room.lab(
        "match --new crashing --base base --book book.txt --variants Chess --tc nodes=1 \
         --max-games 8 --concurrency 1 --out ruined",
    )
    .expect(3, &["VOID"]);
    export(&room, "ruined", 3);
    export(&room, "ruined slow", 10);
}

#[test]
fn names_do_not_break_the_file() {
    let room = Room::new("export-names");
    room.engine("a", &["lose:50"]);
    room.engine("b", &["lose:20"]);
    for (n, (name, shown)) in [
        ("a \"new\" idea", "a 'new' idea"),
        ("[%eval] {curly} | \\ é", "[%eval] {curly} | \\ é"),
        ("two\nlines", "two lines"),
        ("", "?"),
    ]
    .into_iter()
    .enumerate()
    {
        let out = format!("run{n}");
        let words = "match --new a --base b --book book.txt --variants Chess --tc nodes=1 \
                     --max-games 2 --out";
        let mut words: Vec<&str> = words.split_whitespace().collect();
        words.extend([out.as_str(), "--name", name]);
        room.lab_words(":", &words).expect(0, &[]);
        export(&room, &out, 2);
        let list = room.json("games.json");
        let game = list.as_arr().unwrap()[0].as_str().unwrap();
        assert_eq!(icn::parse(game).unwrap().tag("Event"), Some(shown));
    }
}

/// Games made for tuning are recorded in the same way.
#[test]
fn games_for_tuning_can_be_exported_too() {
    let room = Room::new("export-data");
    room.lab("datagen --games 12 --nodes 40 --seed 3 --variants Chess,Core,Omega --out data")
        .expect(0, &[]);
    let games = room.log("data").len();
    assert!(games > 0);
    export(&room, "data", games);
}

/// The checks above are only as good as the reader that makes them.
#[test]
fn the_strict_reader_is_strict() {
    let start = variants::find("Chess").unwrap().icn;
    let tags = "[Event \"x\"] [Variant \"Chess\"] [Result \"1/2-1/2\"]";
    let game = |moves: &str| dissect(&format!("{tags} {start} {moves}")).is_ok();
    assert!(game("5,2>5,4|5,7>5,5"));
    assert!(game("5,2>5,4{[%eval +0.35] depth 9, 80 ms}|5,7>5,5{x}"));
    for bad in [
        "5,2>5,4 5,7>5,5",
        "5,2>5,4||5,7>5,5",
        "5,2>5,4|",
        "5,2>5,4{}",
        "5,2>5,4{x",
        "05,2>5,4",
        "-0,2>5,4",
        "+5,2>5,4",
        "5,2>5",
        "5,2-5,4",
        "5,2>5,8=",
        "5,2>5,8=Qq",
        "5,2>5,8Q",
        "junk",
    ] {
        assert!(!game(bad), "{bad}");
    }
    for bad in [
        format!("[Event \"\"] [Variant \"Chess\"] {start}"),
        format!("[Event \"a \"b\"\"] [Variant \"Chess\"] {start}"),
        format!("[Variant \"Chess\"] [Event \"x\"] {start}"),
        format!("[Variant \"Chess\"][Result \"1-0\"] {start}"),
        format!("[Event \"x\"] {start}"),
        format!("[Variant \"Classical\"] {start}"),
        format!(
            "[Event \"{}\"] [Variant \"Chess\"] {start}",
            "x".repeat(201)
        ),
    ] {
        assert!(dissect(&bad).is_err(), "{bad}");
    }
    // A wrong result, a wrong reason, moves after the end.
    let mate = "6,2>6,3|5,7>5,5|7,2>7,4|4,8>8,4";
    let ended = |result: &str, reason: &str, moves: &str| {
        validate(&format!(
            "[Variant \"Chess\"] [UTCDate \"2026.12.31\"] [UTCTime \"23:59:59\"] \
             [Result \"{result}\"] [Termination \"{reason}\"] {start} {moves}"
        ))
    };
    assert_eq!(ended("0-1", "Checkmate", mate), Ok("Checkmate".into()));
    assert!(ended("1-0", "Checkmate", mate).is_err());
    assert!(ended("0-1", "Stalemate", mate).is_err());
    assert!(ended("0-1", "Material adjudication", mate).is_err());
    assert!(ended("0-1", "Checkmate", &mate[..23]).is_err());
    assert!(ended("0-1", "Checkmate", &format!("{mate}|1,2>1,3")).is_err());
    assert!(ended("0-1", "Material adjudication", &mate[..23]).is_ok());
    assert!(ended("0-1", "Time forfeit", &mate[..23]).is_err());
    assert_eq!(chess_book(5).lines().count(), 5);
}
