//! Checks the referee with a second one.
//!
//! The log of a run contains all moves and what the engines said about them. Here
//! the games are played again from the log, and what the lab made of them is
//! worked out a second time: who was to move, from whose point of view a score
//! is, whether a game was over and who had won it, what the clocks showed, and
//! how the numbers in the report come about.
//!
//! A mistake in any of this would not look like one. It would look like an engine
//! that is a little stronger or weaker than it is.

#![cfg(unix)]

mod common;

use common::json::Json;
use common::{CHESS, Room, list, text, uint};
use limitless::eval::Evaluator;
use limitless::icn;
use limitless::movegen::Breadth;
use limitless::piece::Color;
use limitless::position::Position;
use limitless::rng::Rng;
use limitless::variants;
use std::collections::{BTreeMap, BTreeSet};

/// When to end games early, as a manifest says it.
struct Limits {
    win: (i32, usize),
    draw: (i32, usize, usize),
    cap: (usize, i32),
}

impl Limits {
    fn of(manifest: &Json) -> Limits {
        let stated = text(manifest, "adjudication");
        let numbers: Vec<i32> = stated
            .split(|c: char| !c.is_ascii_digit())
            .filter_map(|n| n.parse().ok())
            .collect();
        let [win, win_moves, draw, draw_moves, after, cap, cap_win] = numbers[..] else {
            panic!("what does {stated:?} mean?");
        };
        Limits {
            win: (win, win_moves as usize),
            draw: (draw, draw_moves as usize, after as usize),
            cap: (cap as usize, cap_win),
        }
    }

    /// Result and reason if a game has to end here. The scores are those of all
    /// moves so far, from White's point of view.
    fn end(&self, pos: &mut Position, scores: &[Option<i32>]) -> Option<(&'static str, String)> {
        if let Some(o) = pos.outcome() {
            return Some((o.result(), o.reason.termination(pos.rules.move_rule)));
        }
        // Whether both engines have said such a thing with each of their last
        // moves.
        let agreed = |moves: usize, thing: &dyn Fn(i32) -> bool| {
            let count = scores.iter().rev().take(2 * moves);
            moves > 0
                && scores.len() >= 2 * moves
                && count.into_iter().all(|s| s.is_some_and(thing))
        };
        let won = |limit: i32, moves: usize| {
            let white = limit > 0 && agreed(moves, &|s| s >= limit);
            let black = limit > 0 && agreed(moves, &|s| -s >= limit);
            match (white, black) {
                (true, _) => Some("1-0"),
                (_, true) => Some("0-1"),
                _ => None,
            }
        };
        if let Some(result) = won(self.win.0, self.win.1) {
            return Some((result, "Material adjudication".into()));
        }
        let (level, moves, after) = self.draw;
        let quiet = pos.state().clock >= 10;
        if scores.len() >= after && quiet && agreed(moves, &|s| s.abs() <= level) {
            return Some(("1/2-1/2", "Material adjudication (draw)".into()));
        }
        if scores.len() >= self.cap.0 {
            return Some(match won(self.cap.1, 1) {
                Some(result) => (result, "Max-ply adjudication".into()),
                None => ("1/2-1/2", "Maximum moves reached".into()),
            });
        }
        None
    }
}

/// Everything that is counted, once for each variant and once for all.
#[derive(Clone, Debug, Default, PartialEq)]
struct Sum {
    pairs: [u64; 5],
    wdl: [u64; 3],
    white_wins: u64,
    plies: u64,
}

impl Sum {
    fn matches(&self, json: &Json) {
        let numbers = |key: &str| -> Vec<u64> {
            list(json, key)
                .iter()
                .map(|n| n.as_u64().unwrap())
                .collect()
        };
        let found = Sum {
            pairs: numbers("pairs").try_into().unwrap(),
            wdl: numbers("wdl").try_into().unwrap(),
            white_wins: uint(json, "white_wins"),
            plies: uint(json, "plies"),
        };
        assert_eq!(&found, self);
        assert_eq!(uint(json, "games"), self.wdl.iter().sum());
        assert_eq!(uint(json, "games"), 2 * self.pairs.iter().sum::<u64>());
    }
}

#[derive(Debug, Default)]
struct Account {
    total: Sum,
    variants: BTreeMap<String, Sum>,
    /// Result, reason and winning engine.
    ends: BTreeMap<(String, String, Option<usize>), u64>,
    /// Moves, depth, nodes and time of each engine.
    effort: [[u64; 4]; 2],
    /// In how many pairs each engine has White first.
    first_white: [u64; 2],
}

/// Replays all games of a run and checks everything that is on record about them.
/// `opinion` is what an engine thinks of a position, from the point of view of the
/// side to move, if that is known.
fn examine(room: &Room, run: &str, opinion: impl Fn(usize, &Position) -> Option<i32>) -> Account {
    let limits = Limits::of(&room.json(&format!("{run}/manifest.json")));
    let mut account = Account::default();
    for pair in room.log(run) {
        let variant = text(&pair, "variant");
        let games = list(&pair, "games");
        let whites: Vec<u64> = games.iter().map(|g| uint(g, "white")).collect();
        assert!(whites == [0, 1] || whites == [1, 0], "{whites:?}");
        account.first_white[whites[0] as usize] += 1;
        let mut sum = Sum::default();
        let mut half_points = 0;
        for game in games {
            let place = format!("{run}, pair {}, white {}", uint(&pair, "pair"), whites[0]);
            let white = uint(game, "white") as usize;
            let start = variants::find(variant).unwrap().setup();
            let mut pos = Position::new(&start).unwrap();
            let play = |pos: &mut Position, text: &str| {
                let mv = icn::parse_move(text).and_then(|m| pos.find_move(m));
                let mv = mv.unwrap_or_else(|| panic!("{place}: {text} is illegal"));
                assert_eq!(icn::write_move(pos, mv), text, "{place}");
                pos.play(mv);
            };
            for text in text(&pair, "opening").split_whitespace() {
                play(&mut pos, text);
            }
            let mut scores = Vec::new();
            let moves: Vec<&str> = text(game, "moves").split_whitespace().collect();
            for (i, text) in moves.iter().enumerate() {
                let end = limits.end(&mut pos, &scores);
                assert_eq!(end, None, "{place}: the game went on after {i} moves");
                let mover = if pos.turn() == Color::White {
                    white
                } else {
                    1 - white
                };
                let column = |key: &str| list(game, key)[i].clone();
                let score = column("cp").as_f64().map(|v| v as i32);
                if let Some(own) = opinion(mover, &pos) {
                    let expected = if pos.turn() == Color::White {
                        own
                    } else {
                        -own
                    };
                    assert_eq!(score, Some(expected), "{place}, move {i}");
                }
                scores.push(score);
                let numbers = ["depth", "nodes", "ms"].map(|k| column(k).as_u64().unwrap());
                // This is what the fake engine says there.
                let (own_moves, choices) = (i as u64 / 2 + 1, pos.legal_candidates(Breadth::Wide));
                assert_eq!(numbers[..2], [own_moves, choices.len() as u64], "{place}");
                let effort = &mut account.effort[mover];
                for (total, n) in effort.iter_mut().zip([1].into_iter().chain(numbers)) {
                    *total += n;
                }
                play(&mut pos, text);
            }
            let found = (text(game, "result"), text(game, "reason").to_string());
            assert_eq!(
                limits.end(&mut pos, &scores),
                Some(found.clone()),
                "{place}"
            );
            let winner = match found.0 {
                "1-0" => Some(white),
                "0-1" => Some(1 - white),
                _ => None,
            };
            half_points += winner.map_or(1, |w| 2 * (w == 0) as usize);
            sum.wdl[winner.map_or(1, |w| 2 * w)] += 1;
            sum.white_wins += (found.0 == "1-0") as u64;
            sum.plies += moves.len() as u64;
            let end = (found.0.to_string(), found.1, winner);
            *account.ends.entry(end).or_default() += 1;
        }
        sum.pairs[half_points] = 1;
        let of_variant = account.variants.entry(variant.to_string()).or_default();
        for total in [&mut account.total, of_variant] {
            total.white_wins += sum.white_wins;
            total.plies += sum.plies;
            for (a, b) in total.pairs.iter_mut().zip(sum.pairs) {
                *a += b;
            }
            for (a, b) in total.wdl.iter_mut().zip(sum.wdl) {
                *a += b;
            }
        }
    }
    account
}

/// What the fake engine says without any habit concerning scores.
fn static_evaluation(_: usize, pos: &Position) -> Option<i32> {
    Some(Evaluator::new().evaluate(pos))
}

/// Openings of a few random moves, after which either side may be to move.
fn random_book(codes: &[&str], size: usize) -> String {
    let mut book = String::new();
    for code in codes {
        let mut rng = Rng::new(size as u64);
        let mut lines = BTreeSet::new();
        while lines.len() < size {
            let mut pos = Position::new(&variants::find(code).unwrap().setup()).unwrap();
            let mut moves = Vec::new();
            for _ in 0..1 + rng.below(4) {
                if pos.outcome().is_none() {
                    let mv = *rng.pick(&pos.legal_candidates(Breadth::Narrow));
                    moves.push(icn::write_move(&pos, mv));
                    pos.play(mv);
                }
            }
            if pos.outcome().is_none() {
                lines.insert(format!("{code}\t{}\n", moves.join(" ")));
            }
        }
        book.extend(lines);
    }
    book
}

#[test]
fn games_end_when_and_how_they_have_to() {
    let room = Room::new("referee");
    // In Omega, Black begins.
    let codes = ["Classical", "Omega", "Chess", "CoaIP"];
    room.write("book.txt", &random_book(&codes, 6));
    room.engine("new", &["random"]);
    room.engine("base", &["random", "seed:1"]);
    room.lab(&format!(
        "match --new new --base base --book book.txt --variants {} --max-games 48 \
         --tc nodes=1 --out run",
        codes.join(",")
    ))
    .expect(0, &[]);
    let account = examine(&room, "run", static_evaluation);
    account.total.matches(&room.json("run/result.json"));
    assert!(account.first_white.iter().all(|&n| n > 5), "{account:?}");
    // This says something only if either engine has won and lost with either
    // colour.
    for result in ["1-0", "0-1"] {
        for winner in [0, 1] {
            let end = (result, "Material adjudication", Some(winner));
            let n = account
                .ends
                .iter()
                .find(|((a, b, c), _)| (&**a, &**b, *c) == end);
            assert!(n.is_some(), "no {end:?} in {:?}", account.ends);
        }
    }
}

/// The same with engines that always say the same, so that there can be no doubt
/// about what has to come out.
#[test]
fn a_game_is_decided_when_both_engines_say_so() {
    let room = Room::new("agreement");
    let run = "--new new --base base --max-games 8 --out run";
    let play = |new: &str, base: &str, options: &str, wdl: [u64; 3], reason: &str| {
        let _ = std::fs::remove_dir_all(room.path("run"));
        room.engine("new", &[&format!("score:{new}")]);
        room.engine("base", &[&format!("score:{base}"), "seed:1"]);
        room.lab(&format!("match {CHESS} {run} {options}"))
            .expect(0, &[]);
        // Mates count more than anything else.
        let value = |claim: &str| match claim.split_once(' ') {
            Some(("cp", n)) => n.parse().unwrap(),
            Some((_, n)) => n.parse::<i32>().map(|n| n.signum() * 30_000 - n).unwrap(),
            None => panic!("no score: {claim}"),
        };
        let values = [value(new), value(base)];
        let account = examine(&room, "run", |engine, _| Some(values[engine]));
        let what = format!("{new} against {base} {options}");
        assert_eq!(account.total.wdl, wdl, "{what}");
        assert!(account.ends.keys().all(|(_, r, _)| r == reason), "{what}");
        account.total.plies / 8
    };
    let won = "Material adjudication";
    let none = "Threefold repetition";
    // Four moves of each engine are enough, but not less.
    assert_eq!(play("cp 1200", "cp -1200", "", [8, 0, 0], won), 8);
    assert_eq!(play("cp -1200", "cp 1200", "", [0, 0, 8], won), 8);
    assert_eq!(play("mate 7", "mate -7", "", [8, 0, 0], won), 8);
    assert_eq!(play("mate -1", "cp 5000", "", [0, 0, 8], won), 8);
    // One of them is not quite so sure, or they contradict each other.
    for (new, base) in [
        ("cp 1200", "cp -1199"),
        ("cp -1199", "cp 1200"),
        ("mate 1", "mate 1"),
        ("cp -5000", "cp -5000"),
    ] {
        assert!(play(new, base, "", [0, 8, 0], none) > 8);
    }
    // Games that get too long need less.
    let (won, none) = ("Max-ply adjudication", "Maximum moves reached");
    let short = "--max-plies 6";
    assert_eq!(play("cp 600", "cp -600", short, [8, 0, 0], won), 6);
    assert_eq!(play("cp -600", "mate 9", short, [0, 0, 8], won), 6);
    assert_eq!(play("cp 599", "cp -600", short, [0, 8, 0], none), 6);
    assert_eq!(play("cp -600", "cp 599", short, [0, 8, 0], none), 6);
    // All this can be turned off.
    let play_on = "--no-adjudication --max-plies 9";
    assert_eq!(play("mate 1", "mate -1", play_on, [0, 8, 0], none), 9);
}

/// A level game goes on for a while, and as long as something happens in it.
#[test]
fn a_game_is_drawn_when_both_engines_say_so() {
    let room = Room::new("level");
    let run = format!("match {CHESS} --new new --base base --max-games 8 --max-plies 600");
    for (n, (new, base, drawn)) in [(8, -8, true), (-8, 0, true), (0, 9, false)]
        .into_iter()
        .enumerate()
    {
        room.engine("new", &["random", &format!("score:cp {new}")]);
        room.engine("base", &["random", "seed:1", &format!("score:cp {base}")]);
        room.lab(&format!("{run} --out run{n}")).expect(0, &[]);
        let account = examine(&room, &format!("run{n}"), |engine, _| {
            Some([new, base][engine])
        });
        let level = account.ends.keys().any(|(_, r, _)| r.ends_with("(draw)"));
        assert_eq!(level, drawn, "{:?}", account.ends);
        // It would have been over sooner if nothing had happened.
        assert!(account.total.plies > 8 * 100);
    }
    // One of them comes to this opinion late, and has to keep it for a while.
    room.engine("new", &["random", "score:cp 5@from=70", "score:cp 50"]);
    room.engine("base", &["random", "seed:1", "score:cp 0"]);
    room.lab(&format!("{run} --out late")).expect(0, &[]);
    let account = examine(&room, "late", |_, _| None);
    let level = account
        .ends
        .iter()
        .filter(|((_, r, _), _)| r.ends_with("(draw)"));
    assert!(level.map(|(_, n)| n).sum::<u64>() > 3, "{account:?}");
}

/// The numbers in the report, in the result for programs and in the ledger are
/// those of the games.
#[test]
fn reports_add_up() {
    let room = Room::new("sums");
    let several = ["Chess", "Classical", "Confined_Classical"];
    let books = several.map(|v| common::chess_book(20).replace("Chess", v));
    room.write("book.txt", &books.concat());
    room.engine("new", &["lose:25", "wait:3"]);
    room.engine("base", &["lose:45", "seed:1", "wait:1"]);
    room.lab(&format!(
        "sprt --new new --base base --book book.txt --variants {} --tc nodes=1 --bounds -20,150 \
         --alpha 0.0001 --beta 0.001 --max-games 90 --name sums --ledger ledger.jsonl --out run",
        several.join(",")
    ))
    .expect(2, &["INCONCLUSIVE"]);
    let account = examine(&room, "run", static_evaluation);
    let result = room.json("run/result.json");
    let report = room.read("run/report.txt");
    let sum = &account.total;
    sum.matches(&result);
    let (games, [won, drawn, lost]) = (90.0, sum.wdl);
    assert_eq!(won + drawn + lost, 90);
    assert!(won > lost && lost > 0, "{sum:?}");

    let share = |n: u64| 100.0 * n as f64 / games;
    let average = sum.plies as f64 / games;
    let mut lines = vec![format!(
        "Games  90 : +{won} ={drawn} -{lost}   draws {:.1}%   White wins {:.1}%   {average:.0} plies on average",
        share(drawn),
        share(sum.white_wins),
    )];
    let p = sum.pairs;
    lines.push(format!(
        "Pairs  {p:?} (0, ½, 1, 1½, 2 points)   won/lost {:.2}",
        (p[3] + p[4]) as f64 / (p[0] + p[1]) as f64
    ));
    for (name, [moves, depth, nodes, ms]) in ["new ", "base"].iter().zip(account.effort) {
        let per_move = |n: u64| n as f64 / moves as f64;
        lines.push(format!(
            "{name}   depth {:.2}   {:.0} knps   {:.0} ms per move",
            per_move(depth),
            nodes as f64 / ms as f64,
            per_move(ms)
        ));
    }
    let mut reasons: BTreeMap<&str, u64> = BTreeMap::new();
    for ((_, reason, _), n) in &account.ends {
        *reasons.entry(reason).or_default() += n;
    }
    let mut reasons: Vec<(&str, u64)> = reasons.into_iter().collect();
    reasons.sort_by_key(|(reason, n)| (u64::MAX - n, *reason));
    let reasons: Vec<String> = reasons.iter().map(|(r, n)| format!("{r} {n}")).collect();
    lines.push(format!("Ends   {}", reasons.join(", ")));
    for (variant, sum) in &account.variants {
        let entry = result.get("variants").and_then(|v| v.get(variant));
        sum.matches(entry.unwrap());
        let share = |n: u64| 100.0 * n as f64 / 30.0;
        lines.push(format!(
            "{variant:<20}     30 {:>6.0}% {:>6.0}%  ",
            share(sum.wdl[1]),
            share(sum.white_wins)
        ));
    }
    for line in &lines {
        assert!(report.contains(line), "{line:?} is not in\n{report}");
    }

    // The statistics are tested elsewhere. Here they have to be about the right
    // numbers.
    let score = (won as f64 + drawn as f64 / 2.0) / games;
    let elo = -400.0 * (1.0 / score - 1.0).log10();
    let number = |json: &Json, key: &str| json.get(key).and_then(Json::as_f64).unwrap();
    assert!((number(&result, "elo") - elo).abs() < 1e-6);
    let [a, b, c, d, e] = p;
    let bounds = "--bounds -20,150 --alpha 0.0001 --beta 0.001";
    let stats = room
        .lab(&format!("stats {a} {b} {c} {d} {e} {bounds}"))
        .text;
    let single_spaces = |text: &str| text.split_whitespace().collect::<Vec<_>>().join(" ");
    let report_text = single_spaces(&report);
    let estimates = stats.lines().next().unwrap();
    for part in estimates.split("   ").skip(1) {
        let part = single_spaces(part);
        assert!(report_text.contains(&part), "{part:?} is not in\n{report}");
    }
    let llr = number(&result, "llr");
    assert!(
        stats.contains(&format!("LLR {llr:+.3} for nElo [-20, 150]")),
        "{stats}"
    );
    // ln(0.001 / 0.9999) and ln(0.999 / 0.0001)
    assert!(report.contains(&format!(
        "LLR    {llr:+.3}   bounds (-6.91, +9.21)   nElo [-20, 150]"
    )));

    let ledger = Json::parse(&room.read("ledger.jsonl")).unwrap();
    assert_eq!(text(&ledger, "verdict"), "inconclusive");
    assert_eq!(text(&ledger, "name"), "sums");
    assert_eq!(
        (text(&ledger, "new"), text(&ledger, "base")),
        ("new", "base")
    );
    assert_eq!(uint(&ledger, "games"), 90);
    let pairs: Vec<u64> = list(&ledger, "pairs")
        .iter()
        .filter_map(Json::as_u64)
        .collect();
    assert_eq!(pairs, p);
    for key in ["elo", "elo_error", "nelo", "llr"] {
        let difference = number(&ledger, key) - number(&result, key);
        assert!(difference.abs() <= 0.005001, "{key}");
    }

    // Merging reads the test from the manifest, the unit of its bounds included.
    room.lab("merge run --out merged").expect(2, &[]);
    for file in ["report.txt", "result.json"] {
        assert_eq!(
            room.read(&format!("merged/{file}")),
            room.read(&format!("run/{file}"))
        );
    }
    let elo = room
        .read("run/manifest.json")
        .replace("\"normalized\"", "\"logistic\"")
        .replace("\"elo1\": 150", "\"elo1\": 40");
    room.write("merged/manifest.json", &elo);
    let bounds = "--model logistic --bounds -20,40 --alpha 0.0001 --beta 0.001";
    let stats = room
        .lab(&format!("stats {a} {b} {c} {d} {e} {bounds}"))
        .text;
    let stats = single_spaces(stats.lines().last().unwrap());
    let llr = stats.split(' ').nth(1).unwrap();
    assert!(stats.contains("for Elo [-20, 40]"), "{stats}");
    let line = format!("LLR    {llr}   bounds (-6.91, +9.21)   Elo [-20, 40]");
    room.lab("merge merged").expect(2, &[&line]);
}

/// The clocks of White and Black and their increments, as an engine was told them
/// for each of its moves, game by game.
fn told_clocks(room: &Room, log: &str) -> Vec<Vec<[i64; 4]>> {
    let clocks = |line: &str| {
        let words: Vec<&str> = line.strip_prefix("go ")?.split(' ').collect();
        let names = ["wtime", "btime", "winc", "binc"];
        assert!(words.iter().step_by(2).eq(&names), "{line}");
        Some([1, 3, 5, 7].map(|i| words[i].parse().unwrap()))
    };
    let log = room.read(log);
    let games = log.split("ucinewgame\n").skip(1);
    games
        .map(|g| g.lines().filter_map(clocks).collect())
        .collect()
}

/// Handicaps are of no use if the wrong side has them.
#[test]
fn each_engine_gets_its_own_limits() {
    let room = Room::new("limits");
    for (n, (controls, new, base)) in [
        ("--tc nodes=7 --base-tc nodes=9", "nodes 7", "nodes 9"),
        (
            "--tc depth=3 --base-tc movetime=0.25",
            "depth 3",
            "movetime 250",
        ),
        (
            "--tc movetime=2 --base-tc nodes=5",
            "movetime 2000",
            "nodes 5",
        ),
        ("--tc 60+1 --base-tc depth=4", "wtime ", "depth 4"),
        ("--tc depth=4 --base-tc 60+1", "depth 4", "wtime "),
    ]
    .into_iter()
    .enumerate()
    {
        let logs = [format!("{n}-new.log"), format!("{n}-base.log")];
        room.engine("new", &[&format!("log:{}", logs[0])]);
        room.engine("base", &["seed:1", &format!("log:{}", logs[1])]);
        room.lab(&format!(
            "match --new new --base base --book book.txt --variants Chess {controls} \
             --margin 9000 --max-games 4 --force --out run{n}"
        ))
        .expect(0, &["Match complete."]);
        for (log, limit) in logs.iter().zip([new, base]) {
            let log = room.read(log);
            let limits = log.lines().filter_map(|l| l.strip_prefix("go "));
            let limits: Vec<&str> = limits.collect();
            assert!(limits.len() > 8, "{controls}: {limits:?}");
            assert!(
                limits.iter().all(|l| l.starts_with(limit)),
                "{controls}: {limits:?}"
            );
        }
    }
}

/// Everybody pays for the own moves and nothing else, and gets the increment
/// afterwards.
#[test]
fn clocks_show_what_was_used() {
    let room = Room::new("clocks");
    // What is done before a game begins costs nothing.
    room.engine("new", &["wait:40", "wait:200@on=isready", "log:0.log"]);
    room.engine("base", &["wait:15", "seed:1", "log:1.log"]);
    room.lab(
        "match --new new --base base --book book.txt --variants Chess --tc 9+0.3 --base-tc 5+0.1 \
         --margin 500 --max-games 6 --concurrency 1 --force --out run",
    )
    .expect(0, &["Match complete."]);
    let told = [0, 1].map(|i| told_clocks(&room, &format!("{i}.log")));
    let (base, increment, least) = ([9000, 5000], [300, 100], [40, 15]);
    let log = room.log("run");
    let games = log
        .iter()
        .flat_map(|p| list(p, "games").iter().map(move |g| (p, g)));
    let mut moves = 0;
    for (n, (pair, game)) in games.enumerate() {
        let white = uint(game, "white") as usize;
        let opening = text(pair, "opening").split_whitespace().count();
        // The engines' clocks, as far as this can be known from numbers that have
        // been rounded down: the true value is at most 1 ms less.
        let mut clocks = base;
        for (i, ms) in list(game, "ms").iter().enumerate() {
            let mover = (i + opening + white) % 2;
            let other = 1 - mover;
            let color = |engine: usize| (engine != white) as usize;
            let shown = told[mover][n][i / 2];
            let place = format!("game {n}, move {i}: {shown:?} against {clocks:?}");
            for engine in [mover, other] {
                let time = shown[color(engine)];
                assert!(
                    (clocks[engine] - 1..=clocks[engine]).contains(&time),
                    "{place}"
                );
                assert_eq!(shown[2 + color(engine)], increment[engine], "{place}");
                clocks[engine] = time;
            }
            let ms = ms.as_u64().unwrap() as i64;
            assert!(ms >= least[mover], "{place}");
            clocks[mover] += increment[mover] - ms;
            moves += 1;
        }
    }
    assert!(moves > 40, "{moves}");
}

/// The margin is for accidents. It does not add to the clock.
#[test]
fn a_small_delay_is_forgiven_but_not_forgotten() {
    let room = Room::new("margin");
    room.engine("base", &["seed:1"]);
    let run = "match --new new --base base --book book.txt --variants Chess --max-games 2 \
               --concurrency 2 --force";
    // Half a second too late, and the next move begins with the increment alone.
    room.engine("new", &["wait:1500@move=1", "log:new.log"]);
    room.lab(&format!(
        "{run} --tc 1+0.5 --base-tc 60+1 --margin 9000 --out forgiven"
    ))
    .expect(0, &["Match complete.", "Games  2 : +0 =2 -0"]);
    let games = told_clocks(&room, "new.log");
    assert_eq!(games.len(), 2);
    for told in games {
        // Its increment tells which colour it has.
        let color = (told[0][3] == 500) as usize;
        assert_eq!((told[0][color], told[1][color]), (1000, 500), "{told:?}");
    }
    // The same with a fixed time for each move.
    room.lab(&format!(
        "{run} --tc movetime=0.2 --margin 9000 --out movetime"
    ))
    .expect(0, &["Match complete.", "Games  2 : +0 =2 -0"]);
    assert!(room.read("new.log").contains("\ngo movetime 200\n"));
    // An increment is for the next move, not for the one that is late.
    room.lab(&format!(
        "{run} --tc 1+30 --base-tc 60+1 --margin 200 --out late"
    ))
    .expect(0, &["Games  2 : +0 =0 -2", "FAULT  new: 2 x time loss"]);
}

/// With clocks that count nodes, games with a time control are as repeatable as
/// others, and everybody agrees on how much a move has cost.
#[test]
fn a_clock_can_count_nodes() {
    let room = Room::new("node-clock");
    room.engine("new", &["real"]);
    room.engine("base", &["real"]);
    let run = "match --new new --base base --book book.txt --variants Chess --self-test \
               --max-games 4 --max-plies 60 --tc 0.3+0.004 --base-tc 0.6+0.008 --node-clock 100";
    for (name, concurrency) in [("one", 1), ("two", 2)] {
        room.lab(&format!("{run} --concurrency {concurrency} --out {name}"))
            .expect(0, &["with 100 nodes for a millisecond", "Match complete."]);
    }
    assert_eq!(room.pairs("one"), room.pairs("two"));
    let mut nodes = 0;
    for pair in room.log("one") {
        for game in list(&pair, "games") {
            let (counts, times) = (list(game, "nodes"), list(game, "ms"));
            for (n, ms) in counts.iter().zip(times) {
                let n = n.as_u64().unwrap();
                assert_eq!(ms.as_u64(), Some(n / 100));
                nodes += n;
            }
        }
    }
    assert!(nodes > 100_000, "{nodes}");
    room.lab("match --new new --base base --max-games 2 --tc depth=3 --node-clock 100")
        .expect(4, &["--node-clock needs a time control"]);
}
