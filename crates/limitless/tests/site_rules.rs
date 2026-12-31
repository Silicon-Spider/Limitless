//! The rules, compared with the recorded behaviour of infinitechess.org.
//!
//! The files in `tests/data` say what the site did when given certain positions
//! and moves. They are observations, not derived from this engine.

use limitless::icn;
use limitless::outcome::{Outcome, Reason};
use limitless::piece::Color;
use limitless::position::Position;

fn lines(text: &str) -> impl Iterator<Item = (&str, &str)> {
    text.lines()
        .filter(|l| !l.starts_with('#') && !l.trim().is_empty())
        .map(|l| l.split_once('\t').expect("tab-separated line"))
}

/// The site's name for an ending, or `-`.
fn describe(outcome: Option<Outcome>) -> String {
    let Some(o) = outcome else {
        return "-".into();
    };
    let reason = match o.reason {
        Reason::Checkmate => "checkmate",
        Reason::RoyalCapture => "royalcapture",
        Reason::AllRoyalsCaptured => "allroyalscaptured",
        Reason::AllPiecesCaptured => "allpiecescaptured",
        Reason::KingOfTheHill => "koth",
        Reason::Stalemate => "stalemate",
        Reason::Repetition => "repetition",
        Reason::MoveRule => "moverule",
        Reason::InsufficientMaterial => "insuffmat",
    };
    let winner = match o.winner {
        Some(Color::White) => "white",
        Some(Color::Black) => "black",
        _ => "None",
    };
    format!("{reason} {winner}")
}

/// Order of the pieces in a position text carries no meaning.
fn canonical(text: &str) -> String {
    let (head, pieces) = text.rsplit_once(' ').unwrap_or(("", text));
    let mut pieces: Vec<&str> = pieces.split('|').collect();
    pieces.sort_unstable();
    format!("{head} {}", pieces.join("|"))
}

/// Records where the engine differs on purpose.
const DELIBERATE: [(&str, &str); 2] = [
    // The site also awards the hill to a side that moves its king while the
    // *enemy* king stands there. No variant uses this win condition.
    (
        "koth quirk: enemy king in centre, any king move wins",
        "-50,3>-51,3",
    ),
    // The reader does not insist on upper case for White's promotions.
    ("promotion rules", "5,7>5,8=q"),
];

#[test]
fn recorded_games() {
    let mut failures = Vec::new();
    let mut name = "";
    let mut pos: Option<Position> = None;
    let mut games = 0;
    for (kind, value) in lines(include_str!("data/site_games.txt")) {
        let mut expect = |what: &str, got: String, want: &str| {
            if got != want && !DELIBERATE.contains(&(name, what)) {
                failures.push(format!("{name}: {what}: got {got:?}, site says {want:?}"));
            }
        };
        match kind {
            "game" => {
                name = value;
                games += 1;
            }
            "icn" => {
                pos = match Position::from_icn(value) {
                    Ok(p) => Some(p),
                    Err(e) => {
                        failures.push(format!("{name}: {value}: {e}"));
                        None
                    }
                }
            }
            _ => {
                let Some(pos) = &mut pos else { continue };
                match kind {
                    "start" => expect("start", describe(pos.outcome()), value),
                    "illegal" => {
                        let m = icn::parse_move(value).and_then(|m| pos.find_move(m));
                        expect(value, format!("{}", m.is_some()), "false");
                    }
                    "move" => {
                        let mut words = value.splitn(4, ' ');
                        let text = words.next().unwrap();
                        let Some(mv) = icn::parse_move(text).and_then(|m| pos.find_move(m)) else {
                            failures.push(format!("{name}: {text} should be legal"));
                            continue;
                        };
                        let captures = mv.is_capture();
                        pos.play(mv);
                        pos.validate().unwrap();
                        let check = pos.in_check(pos.turn());
                        expect(
                            text,
                            if check { "check" } else { "-" }.into(),
                            words.next().unwrap(),
                        );
                        expect(
                            text,
                            if captures { "capture" } else { "-" }.into(),
                            words.next().unwrap(),
                        );
                        expect(text, describe(pos.outcome()), words.next().unwrap());
                    }
                    "final" => expect(
                        "final position",
                        canonical(&pos.setup().to_string()),
                        &canonical(value),
                    ),
                    other => panic!("unknown record {other}"),
                }
            }
        }
    }
    assert!(games >= 70);
    assert!(
        failures.is_empty(),
        "{} failures:\n{}",
        failures.len(),
        failures.join("\n")
    );
}

#[test]
fn recorded_material_verdicts() {
    let mut failures = Vec::new();
    let recorded = lines(include_str!("data/site_material.txt"));
    let explored = lines(include_str!("data/drawn_material.txt"));
    for (verdict, text) in recorded.chain(explored) {
        let pos = Position::from_icn(text).unwrap();
        if pos.is_material_drawn() != (verdict == "drawn") {
            failures.push(format!("{text}: site says {verdict}"));
        }
    }
    assert!(
        failures.is_empty(),
        "{} failures:\n{}",
        failures.len(),
        failures.join("\n")
    );
}

#[test]
fn everything_the_site_accepts_can_be_read() {
    for (verdict, text) in lines(include_str!("data/icn_syntax.txt")) {
        let text = text.replace("\\n", "\n");
        // Two things are accepted there but not here: texts without any pieces,
        // and coordinates beyond the engine's range.
        let supported = text.contains(',') && !text.contains("123456789012345678901234567890");
        if verdict == "valid" && supported {
            let game = icn::parse(&text).unwrap_or_else(|e| panic!("{text:?}: {e}"));
            // What we write must be understood again and mean the same.
            let setup = game.setup.unwrap();
            assert_eq!(
                icn::parse(&setup.to_string()).unwrap().setup.unwrap(),
                setup
            );
        }
    }
}
