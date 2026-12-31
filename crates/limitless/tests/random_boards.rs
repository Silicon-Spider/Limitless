//! Random positions with all kinds of pieces, compared with the simplest possible
//! implementation of the same rules, and long lines of moves taken back again.

use limitless::geometry::{Coord, Square};
use limitless::graph::NONE;
use limitless::icn::write_move;
use limitless::movegen::Breadth;
use limitless::piece::{Color, Kind, Piece};
use limitless::position::{MoveKind, Placement, Position, Setup};
use limitless::rng::Rng;
use limitless::rules::{Border, Promotion, Rules, Wins};
use std::collections::{BTreeMap, BTreeSet};

const OFFICERS: [Kind; 17] = [
    Kind::Knight,
    Kind::Bishop,
    Kind::Rook,
    Kind::Queen,
    Kind::Guard,
    Kind::Hawk,
    Kind::Chancellor,
    Kind::Archbishop,
    Kind::Amazon,
    Kind::Knightrider,
    Kind::Huygen,
    Kind::Rose,
    Kind::Centaur,
    Kind::Camel,
    Kind::Giraffe,
    Kind::Zebra,
    Kind::Rook,
];

/// A number between -n and n.
fn within(rng: &mut Rng, n: Coord) -> Coord {
    rng.below(2 * n as u64 + 1) as Coord - n
}

/// Whether some royal of `side` is attacked, one attacker and one royal at a time.
fn attacked(pos: &Position, side: Color) -> bool {
    let royals: Vec<_> = pos
        .pieces(side)
        .filter(|&i| pos.kind(i).is_royal())
        .collect();
    royals.iter().any(|&r| {
        pos.pieces(side.other())
            .any(|e| pos.attacks(e, pos.node(r).at, NONE))
    })
}

/// Pieces on a small board, some of them royals, obstacles or voids.
fn crowded_board(rng: &mut Rng) -> (Setup, Coord, Coord) {
    let mut rules = Rules::default();
    if rng.below(8) == 0 {
        rules.wins = [Wins::ROYAL_CAPTURE; 2];
    }
    for (c, rank) in [4, -4].into_iter().enumerate() {
        rules.promotion[c] = Promotion {
            ranks: vec![rank],
            kinds: vec![Kind::Queen, Kind::Knight],
        };
    }
    let (w, h) = (2 + rng.below(8) as Coord, 2 + rng.below(8) as Coord);
    rules.border = Border {
        left: -w,
        right: w,
        bottom: -h,
        top: h,
    };
    let dense = rng.below(3) == 0;
    let mut pieces: Vec<Placement> = Vec::new();
    for i in 0..3 + rng.below(if dense { 24 } else { 10 }) {
        let mut color = Color::PLAYERS[(rng.below(5) < 3) as usize];
        let kind = match i {
            0 => {
                color = Color::White;
                *rng.pick(&[Kind::King, Kind::King, Kind::RoyalQueen, Kind::RoyalCentaur])
            }
            1 => {
                color = Color::Black;
                Kind::King
            }
            2 if rng.below(5) == 0 => {
                color = Color::White;
                Kind::King
            }
            _ if rng.below(4) == 0 => Kind::Pawn,
            _ if rng.below(if dense { 3 } else { 10 }) == 0 => {
                color = Color::Neutral;
                *rng.pick(&[Kind::Obstacle, Kind::Void])
            }
            _ => *rng.pick(&OFFICERS),
        };
        for _ in 0..30 {
            let at = Square::new(within(rng, w), within(rng, h));
            if pieces.iter().all(|p| p.at != at) {
                pieces.push(Placement {
                    piece: Piece::new(kind, color),
                    at,
                    special: color != Color::Neutral && rng.below(2) == 0,
                });
                break;
            }
        }
    }
    let setup = Setup {
        rules,
        turn: Color::White,
        pieces,
        en_passant: None,
        clock: 0,
        fullmove: 1,
    };
    (setup, w, h)
}

#[test]
fn legality_and_generation_agree_with_brute_force() {
    let mut rng = Rng::new(20261231);
    let (mut positions, mut mates) = (0, 0);
    while positions < 2500 {
        let (setup, w, h) = crowded_board(&mut rng);
        let mut pos = Position::new(&setup).unwrap();
        if attacked(&pos, Color::Black) {
            continue; // White could take the king
        }
        positions += 1;
        let info = pos.check_info();
        let in_check = attacked(&pos, Color::White);
        assert_eq!(info.in_check(), in_check, "{setup}");
        assert_eq!(pos.in_check(Color::White), in_check, "{setup}");
        let careful = pos.rules.must_avoid_check(Color::White);

        // Every piece to every square.
        let mut legal = BTreeSet::new();
        let ids: Vec<_> = pos.pieces(Color::White).collect();
        for id in ids {
            for x in -w - 1..=w + 1 {
                for y in -h - 1..=h + 1 {
                    for promo in [None, Some(Kind::Queen), Some(Kind::Knight)] {
                        let Some(mv) = pos.complete(id, Square::new(x, y), promo) else {
                            continue;
                        };
                        let text = write_move(&pos, mv);
                        pos.make(mv);
                        let safe = !attacked(&pos, Color::White);
                        let check = attacked(&pos, Color::Black);
                        pos.unmake();
                        let flees = mv.kind == MoveKind::Castle && in_check;
                        let expected = !careful || safe && !flees;
                        assert_eq!(pos.is_legal(mv, &info), expected, "{setup} {text}");
                        if expected {
                            assert_eq!(pos.gives_check(mv, &info), check, "{setup} {text}");
                            legal.insert(text);
                        }
                    }
                }
            }
        }

        for breadth in [
            Breadth::Complete,
            Breadth::Root,
            Breadth::Wide,
            Breadth::Narrow,
        ] {
            let list = pos.legal_candidates(breadth);
            let set: BTreeSet<String> = list.iter().map(|&m| write_move(&pos, m)).collect();
            assert_eq!(list.len(), set.len(), "{breadth:?}, a move twice: {setup}");
            assert!(
                set.is_subset(&legal),
                "{breadth:?}, an illegal move: {setup}"
            );
            if breadth == Breadth::Complete {
                assert_eq!(set, legal, "{setup}");
            }
        }
        assert_eq!(pos.has_legal_move(), !legal.is_empty(), "{setup}");
        mates += legal.is_empty() as u32;
    }
    assert!(mates > 20, "only {mates} positions without a move");
}

/// A position of up to 26 pieces somewhere on the plane, sometimes with a border.
fn board_far_away(rng: &mut Rng) -> Setup {
    const FAR: Coord = 1 << 59;
    let (ox, oy) = match rng.below(4) {
        0 => (0, 0),
        1 => (FAR - 7, 7 - FAR),
        2 => (7 - FAR, FAR - 7),
        _ => (within(rng, FAR / 4), within(rng, FAR / 4)),
    };
    let mut rules = Rules::default();
    if rng.below(3) == 0 {
        rules.wins = [Wins::ROYAL_CAPTURE; 2];
    }
    // Riders need additional lines, which a promotion can call for.
    let mut kinds = vec![Kind::Queen, Kind::Knight];
    kinds.extend((rng.below(3) == 0).then_some(Kind::Knightrider));
    kinds.extend((rng.below(3) == 0).then_some(Kind::Huygen));
    for (c, rank) in [3, -3].into_iter().enumerate() {
        rules.promotion[c] = Promotion {
            ranks: vec![oy + rank],
            kinds: kinds.clone(),
        };
    }
    if rng.below(3) == 0 {
        rules.border = Border {
            left: ox - 7,
            right: ox + 7,
            bottom: oy - 7,
            top: oy + 7,
        };
    }
    let mut pieces: Vec<Placement> = Vec::new();
    for i in 0..6 + rng.below(20) {
        let color = Color::PLAYERS[(i % 2) as usize];
        let home = if color == Color::White { -4 } else { 4 };
        let (kind, rank) = match i {
            0 | 1 => (
                *rng.pick(&[Kind::King, Kind::King, Kind::RoyalCentaur]),
                home,
            ),
            2..=5 => (*rng.pick(&OFFICERS), home),
            _ if rng.below(2) == 0 => (Kind::Pawn, within(rng, 7)),
            _ if rng.below(8) == 0 => (Kind::Obstacle, within(rng, 7)),
            _ => (*rng.pick(&OFFICERS), within(rng, 7)),
        };
        for _ in 0..30 {
            let mut at = Square::new(ox + within(rng, 7), oy + rank);
            // Partners for castling and others can be very far away.
            if rng.below(6) == 0 && rules.border == Border::NONE {
                at.x = (at.x + 64 * within(rng, 1 << 29)).clamp(-FAR, FAR);
            }
            if pieces.iter().all(|p| p.at != at) {
                let color = if kind == Kind::Obstacle {
                    Color::Neutral
                } else {
                    color
                };
                pieces.push(Placement {
                    piece: Piece::new(kind, color),
                    at,
                    special: kind != Kind::Obstacle && rng.below(3) > 0,
                });
                break;
            }
        }
    }
    Setup {
        rules,
        turn: Color::White,
        pieces,
        en_passant: None,
        clock: 0,
        fullmove: 1,
    }
}

/// Everything that taking a move back has to restore.
#[derive(PartialEq, Debug)]
struct Snapshot {
    setup: Setup,
    keys: (u64, u64, [u64; 2]),
    /// The order in the lists matters for the order of moves.
    lists: [Vec<u16>; 2],
}

fn snapshot(pos: &Position) -> Snapshot {
    let s = pos.state();
    Snapshot {
        setup: pos.setup(),
        keys: (s.key, s.pawn_key, s.piece_key),
        lists: Color::PLAYERS.map(|c| pos.pieces(c).collect()),
    }
}

#[test]
fn long_lines_can_be_taken_back() {
    let mut rng = Rng::new(4711);
    let mut seen = BTreeMap::<&str, usize>::new();
    for _ in 0..500 {
        let setup = board_far_away(&mut rng);
        let mut pos = Position::new(&setup).unwrap();
        pos.validate().unwrap();
        let mut line = Vec::new();
        for _ in 0..40 {
            let before = snapshot(&pos);
            if rng.below(12) == 0 && !pos.in_check(pos.turn()) {
                pos.make_null();
                line.push((before, true));
                continue;
            }
            let moves = pos.legal_candidates(Breadth::Wide);
            let rare: Vec<_> = moves
                .iter()
                .filter(|m| m.kind != MoveKind::Normal || m.promo.is_some() || m.is_capture())
                .copied()
                .collect();
            let choice = if rng.below(3) > 0 && !rare.is_empty() {
                &rare
            } else {
                &moves
            };
            if choice.is_empty() {
                break;
            }
            let mv = *rng.pick(choice);
            let mut count = |what, yes: bool| *seen.entry(what).or_default() += yes as usize;
            count("castling", mv.kind == MoveKind::Castle);
            count("en passant", mv.kind == MoveKind::EnPassant);
            count("promotion", mv.promo.is_some());
            count("rider", mv.promo == Some(Kind::Knightrider));
            count("capture", mv.is_capture());
            pos.make(mv);
            pos.validate().unwrap_or_else(|e| panic!("{setup}: {e}"));
            line.push((before, false));
        }
        for (before, null) in line.into_iter().rev() {
            if null {
                pos.unmake_null();
            } else {
                pos.unmake();
            }
            assert_eq!(snapshot(&pos), before, "{setup}");
        }
        pos.validate().unwrap();
    }
    assert!(seen.values().all(|&n| n > 0), "{seen:?}");
}
