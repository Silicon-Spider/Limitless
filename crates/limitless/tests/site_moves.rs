//! Legal moves, compared with infinitechess.org.
//!
//! `site_moves.txt` contains random positions with all kinds of pieces, borders,
//! win conditions, several royals and special rights. For each, it lists every
//! legal move with a destination in the window [-8, 8]², as decided by the
//! site. (Pawns that promote were only offered a queen.)
//!
//! `legal_moves.txt` contains bounded positions with their complete lists of
//! legal moves.

use limitless::geometry::Square;
use limitless::graph::Id;
use limitless::icn::write_move;
use limitless::movegen::Breadth;
use limitless::piece::Kind;
use limitless::position::{Move, Position};
use std::collections::BTreeSet;

const WINDOW: i64 = 8;

fn cases() -> impl Iterator<Item = (&'static str, BTreeSet<&'static str>)> {
    include_str!("data/site_moves.txt")
        .lines()
        .filter(|l| !l.starts_with('#'))
        .map(|l| {
            let (icn, moves) = l.split_once('\t').unwrap();
            (icn, moves.split_whitespace().collect())
        })
}

/// Bounded positions with all their legal moves.
fn bounded_cases() -> impl Iterator<Item = (&'static str, BTreeSet<String>)> {
    include_str!("data/legal_moves.txt")
        .lines()
        .filter(|l| !l.starts_with('#'))
        .map(|l| {
            let (icn, groups) = l.split_once('\t').unwrap();
            let mut moves = BTreeSet::new();
            for group in groups.split(';').filter(|g| !g.is_empty()) {
                let (from, targets) = group.split_once('>').unwrap();
                moves.extend(targets.split(' ').map(|to| format!("{from}>{to}")));
            }
            (icn, moves)
        })
}

fn in_window(s: Square) -> bool {
    s.x.abs() <= WINDOW && s.y.abs() <= WINDOW
}

/// The recording leaves out promotions to anything but a queen.
fn recorded(mv: &Move) -> bool {
    in_window(mv.to) && mv.promo.is_none_or(|k| k == Kind::Queen)
}

/// Every square of the window is tried for every piece, which tests move
/// recognition and legality independently of move generation.
#[test]
fn move_legality_agrees_with_the_site() {
    let mut failures = Vec::new();
    let mut checked = 0;
    for (icn, expected) in cases() {
        let mut pos = Position::from_icn(icn).unwrap();
        let info = pos.check_info();
        let ids: Vec<Id> = pos.pieces(pos.turn()).collect();
        let mut got = BTreeSet::new();
        for id in ids {
            for x in -WINDOW..=WINDOW {
                for y in -WINDOW..=WINDOW {
                    for promo in [None, Some(Kind::Queen)] {
                        if let Some(mv) = pos.complete(id, Square::new(x, y), promo)
                            && pos.is_legal(mv, &info)
                        {
                            got.insert(write_move(&pos, mv));
                        }
                    }
                    checked += 1;
                }
            }
        }
        let got: BTreeSet<&str> = got.iter().map(|s| s.as_str()).collect();
        if got != expected {
            let extra: Vec<_> = got.difference(&expected).take(6).collect();
            let missing: Vec<_> = expected.difference(&got).take(6).collect();
            failures.push(format!(
                "{icn}\n   illegal but accepted: {extra:?}\n   legal but refused: {missing:?}"
            ));
        }
    }
    assert!(checked > 100_000);
    assert!(
        failures.is_empty(),
        "{} positions differ:\n{}",
        failures.len(),
        failures.join("\n")
    );
}

/// Generated moves must be legal and unique, and must contain every move that
/// is not a quiet slide.
#[test]
fn generated_moves_agree_with_the_site() {
    let mut failures = Vec::new();
    for (icn, expected) in cases() {
        let mut pos = Position::from_icn(icn).unwrap();
        for breadth in [Breadth::Narrow, Breadth::Wide] {
            // Replies to check must be complete, where a check has to be answered.
            let forced = pos.check_info().in_check() && pos.rules.must_avoid_check(pos.turn());
            let moves = pos.legal_candidates(breadth);
            let texts: Vec<String> = moves
                .iter()
                .filter(|m| recorded(m))
                .map(|m| write_move(&pos, *m))
                .collect();
            for t in &texts {
                if !expected.contains(t.as_str()) {
                    failures.push(format!("{icn}\n   {breadth:?} generates illegal {t}"));
                }
            }
            for text in &expected {
                let m = limitless::icn::parse_move(text).unwrap();
                let id = pos.graph.at(m.from);
                let mv = pos.complete(id, m.to, m.promo).unwrap();
                let slide = pos.kind(id).slides() != 0 || matches!(pos.kind(id), Kind::Huygen);
                let optional = slide && mv.is_quiet() && (!forced || pos.kind(id).is_royal());
                if !optional && !texts.iter().any(|t| t == text) {
                    failures.push(format!("{icn}\n   {breadth:?} misses {text}"));
                }
            }
        }
        // If the site finds no move at all, neither may we, and vice versa.
        if expected.is_empty() == pos.has_legal_move() && !far_moves_possible(&pos) {
            failures.push(format!(
                "{icn}\n   has_legal_move is {}",
                pos.has_legal_move()
            ));
        }
    }
    assert!(
        failures.is_empty(),
        "{} problems:\n{}",
        failures.len(),
        failures.join("\n")
    );
}

/// On a bounded board the list of moves can be compared as a whole.
#[test]
fn complete_move_lists_agree() {
    let (mut positions, mut total) = (0, 0);
    for (icn, expected) in bounded_cases() {
        let mut pos = Position::from_icn(icn).unwrap();
        for breadth in [Breadth::Complete, Breadth::Wide, Breadth::Narrow] {
            let moves = pos.legal_candidates(breadth);
            let got: BTreeSet<String> = moves.iter().map(|&m| write_move(&pos, m)).collect();
            assert_eq!(got.len(), moves.len(), "{icn}: a move is listed twice");
            let extra: Vec<_> = got.difference(&expected).collect();
            assert!(extra.is_empty(), "{icn}: {breadth:?} has illegal {extra:?}");
            if breadth == Breadth::Complete {
                let missing: Vec<_> = expected.difference(&got).collect();
                assert!(missing.is_empty(), "{icn}: misses {missing:?}");
            }
        }
        assert_eq!(pos.has_legal_move(), !expected.is_empty(), "{icn}");
        positions += 1;
        total += expected.len();
    }
    assert_eq!((positions, total), (420, 20171));
}

/// Sliders may have legal moves outside the recorded window only.
fn far_moves_possible(pos: &Position) -> bool {
    pos.pieces(pos.turn())
        .any(|id| pos.kind(id).slides() != 0 || pos.kind(id) == Kind::Huygen)
}

/// Making and unmaking any legal move restores everything, and incremental
/// data always equals recomputed data.
#[test]
fn make_and_unmake_are_inverse() {
    for (icn, _) in cases() {
        let mut pos = Position::from_icn(icn).unwrap();
        let (before, key) = (pos.setup(), pos.key());
        for mv in pos.legal_candidates(Breadth::Wide) {
            pos.make(mv);
            pos.validate()
                .unwrap_or_else(|e| panic!("{icn} after {}: {e}", mv.to));
            for reply in pos.legal_candidates(Breadth::Narrow).into_iter().step_by(5) {
                pos.make(reply);
                pos.validate()
                    .unwrap_or_else(|e| panic!("{icn} two plies deep: {e}"));
                pos.unmake();
            }
            pos.unmake();
            assert_eq!(pos.key(), key);
        }
        assert_eq!(pos.setup(), before);
        pos.validate().unwrap();
    }
}

/// The fast check test equals playing the move and looking.
#[test]
fn check_prediction_is_exact() {
    let mut checks = 0;
    let bounded = bounded_cases().map(|(icn, _)| icn);
    // A hawk and a huygen that discover check by jumping over the king.
    let jumps = [
        "w (8|1) checkmate K0,-9|R-5,0|HA-2,0|k0,0|p9,9",
        "w (8|1) checkmate K0,-9|R-5,0|HU-3,0|k0,0|p9,9",
    ];
    for icn in cases().map(|(icn, _)| icn).chain(bounded).chain(jumps) {
        let mut pos = Position::from_icn(icn).unwrap();
        if pos.in_check(pos.turn().other()) {
            continue; // cannot arise in a game that is played for checkmate
        }
        let info = pos.check_info();
        let breadth = if pos.is_bounded() {
            Breadth::Complete
        } else {
            Breadth::Wide
        };
        for mv in pos.legal_candidates(breadth) {
            let predicted = pos.gives_check(mv, &info);
            pos.make(mv);
            let actual = pos.in_check(pos.turn());
            // The child node must see the same thing.
            assert_eq!(pos.check_info().in_check(), actual, "{icn}");
            pos.unmake();
            assert_eq!(predicted, actual, "{icn}: {}", write_move(&pos, mv));
            checks += actual as usize;
        }
    }
    assert!(
        checks > 2000,
        "only {checks} checks among the test positions"
    );
}

/// Hand-picked positions that catch typical misunderstandings of the rules.
#[test]
fn worked_examples() {
    let mut failures = Vec::new();
    let (mut title, mut icn) = ("", "");
    let mut pos: Option<Position> = None;
    let mut positions = 0;
    let legal_from = |pos: &mut Position, from: Square, to: Square, promo: Option<Kind>| {
        let m = limitless::icn::MoveText { from, to, promo };
        pos.find_move(m).is_some()
    };
    for line in include_str!("data/site_examples.txt")
        .lines()
        .filter(|l| !l.starts_with('#'))
    {
        let (kind, value) = line.split_once('\t').unwrap();
        match kind {
            "position" => {
                title = value;
                positions += 1;
            }
            "icn" => {
                icn = value;
                pos = Position::from_icn(value)
                    .map_err(|e| failures.push(format!("{title}: {icn}: {e}")))
                    .ok();
            }
            _ => {
                let Some(pos) = &mut pos else { continue };
                match kind {
                    "legal" | "illegal" => {
                        let m = limitless::icn::parse_move(value).unwrap();
                        if legal_from(pos, m.from, m.to, m.promo) != (kind == "legal") {
                            failures.push(format!("{title}: {icn}\n   {value} should be {kind}"));
                        }
                    }
                    "complete" => {
                        let mut words = value.split(' ');
                        let square = |t: &str| {
                            let (x, y) = t.split('=').next().unwrap().split_once(',').unwrap();
                            Square::new(x.parse().unwrap(), y.parse().unwrap())
                        };
                        let from = square(words.next().unwrap());
                        let expected: BTreeSet<Square> = words.map(square).collect();
                        let mut got = BTreeSet::new();
                        for x in -15..=15 {
                            for y in -15..=15 {
                                let to = Square::new(x, y);
                                let promos = [None, Some(Kind::Queen), Some(Kind::Knight)];
                                if promos.into_iter().any(|p| legal_from(pos, from, to, p)) {
                                    got.insert(to);
                                }
                            }
                        }
                        if got != expected {
                            failures.push(format!("{title}: {icn}\n   from {from}: got {got:?}\n   expected {expected:?}"));
                        }
                    }
                    other => panic!("unknown record {other}"),
                }
            }
        }
    }
    assert!(positions >= 39, "{positions}");
    assert!(
        failures.is_empty(),
        "{} failures:\n{}",
        failures.len(),
        failures.join("\n")
    );
}
