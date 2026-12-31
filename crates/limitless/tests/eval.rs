//! Invariances of the evaluation. None of these need to know what a good score
//! is, only what must not change it.

use limitless::eval::{Evaluator, weights};
use limitless::geometry::{Coord, Square};
use limitless::movegen::Breadth;
use limitless::outcome::Reason;
use limitless::piece::{Color, Kind, Piece};
use limitless::position::{Placement, Position, Setup};
use limitless::rng::Rng;
use limitless::variants;

/// Positions from random play in all variants, and the random collection used
/// for move generation.
fn positions() -> Vec<Setup> {
    let mut out = Vec::new();
    let mut rng = Rng::new(99);
    for v in variants::all() {
        for _ in 0..4 {
            let mut pos = Position::new(&v.setup()).unwrap();
            for ply in 0..60 {
                if pos.outcome().is_some() {
                    break;
                }
                let moves = pos.legal_candidates(Breadth::Narrow);
                // Prefer captures, so that games thin out and open up.
                let captures: Vec<_> = moves.iter().copied().filter(|m| m.is_capture()).collect();
                let mv = if !captures.is_empty() && rng.below(3) == 0 {
                    *rng.pick(&captures)
                } else {
                    *rng.pick(&moves)
                };
                pos.play(mv);
                if ply % 9 == 8 {
                    out.push(pos.setup());
                }
            }
        }
    }
    for line in include_str!("data/site_moves.txt")
        .lines()
        .filter(|l| !l.starts_with('#'))
        .step_by(3)
    {
        out.push(
            limitless::icn::parse(line.split('\t').next().unwrap())
                .unwrap()
                .setup
                .unwrap(),
        );
    }
    out
}

fn eval(setup: &Setup) -> i32 {
    let pos = Position::new(setup).unwrap_or_else(|e| panic!("{setup}: {e}"));
    Evaluator::new().evaluate(&pos)
}

#[test]
fn exchanging_the_players_changes_nothing_for_the_side_to_move() {
    for s in positions() {
        assert_eq!(eval(&s), eval(&s.exchanged()), "{s}");
    }
}

#[test]
fn mirroring_changes_nothing() {
    for s in positions() {
        assert_eq!(eval(&s), eval(&s.mirrored()), "{s}");
    }
}

#[test]
fn location_does_not_matter() {
    for s in positions() {
        // Even shifts keep the colour of all squares; the last is as far out as
        // the engine goes.
        for (dx, dy) in [
            (2, 0),
            (-1000, 5000),
            (1 << 40, -(1 << 41)),
            (1 << 58, 1 << 58),
        ] {
            if s.rules.border != limitless::rules::Border::NONE {
                continue;
            }
            assert_eq!(eval(&s), eval(&s.shifted(dx, dy)), "shift {dx},{dy} of {s}");
        }
    }
}

#[test]
fn caches_and_traces_agree_with_a_fresh_evaluation() {
    let mut warm = Evaluator::new();
    for s in positions() {
        let pos = Position::new(&s).unwrap();
        let fresh = eval(&s);
        assert_eq!(warm.evaluate(&pos), fresh, "{s}");
        assert_eq!(warm.evaluate(&pos), fresh, "second look at {s}");
        let trace = warm.trace(&pos);
        let white = trace.score(&weights::DEFAULT);
        let from_trace = if pos.turn() == Color::White {
            white
        } else {
            -white
        };
        assert_eq!(from_trace, fresh, "{s}");
    }
}

#[test]
fn symmetric_starts_are_level() {
    for v in variants::all() {
        let s = v.setup();
        let (white, black) = (
            eval(&s),
            eval(&Setup {
                turn: Color::Black,
                ..s.clone()
            }),
        );
        if v.code.starts_with("Omega") || v.code == "Pawn_Horde" {
            continue;
        }
        // Only the right to move may favour anybody. Two starts are not
        // perfectly symmetric.
        let slack = if ["Space_Classic", "Pawndard"].contains(&v.code) {
            60
        } else {
            0
        };
        assert!(
            (white - black).abs() <= slack,
            "{}: {white} {black}",
            v.name
        );
        assert!((0..60).contains(&white) || slack > 0, "{}: {white}", v.name);
    }
}

#[test]
fn every_feature_occurs() {
    let mut seen = vec![0u64; weights::COUNT];
    let mut e = Evaluator::new();
    for s in positions() {
        let t = e.trace(&Position::new(&s).unwrap());
        for (i, n) in seen.iter_mut().enumerate() {
            *n += (t.counts[0][i] != 0 || t.counts[1][i] != 0) as u64;
        }
    }
    for (i, &n) in seen.iter().enumerate() {
        let name = weights::name(i);
        // Royals and neutral pieces have no material value to count.
        let never = [
            "material[5]",
            "material[18]",
            "material[19]",
            "material[20]",
            "material[21]",
        ];
        if n == 0 && !never.contains(&name.as_str()) {
            panic!(
                "weight {name} never fires in {} positions",
                positions().len()
            );
        }
    }
}

/// On a board without edges a lead is worth something only if it can become a
/// mating force.
#[test]
fn leads_that_cannot_win_are_worth_little() {
    let score = |icn: &str| Evaluator::new().evaluate(&Position::from_icn(icn).unwrap());
    // A queen against a knight, without pawns: nothing to be had.
    let queen = score("w (8|1) K0,0|Q5,5|k20,20|n22,23");
    assert!((0..200).contains(&queen), "{queen}");
    // A pawn that will become a second queen changes that, two change it more.
    let pawn = score("w (8|1) K0,0|Q5,5|P1,2|k20,20|n22,23");
    let pawns = score("w (8|1) K0,0|Q5,5|P1,2|P2,2|k20,20|n22,23");
    assert!(
        pawn > 2 * queen && pawns > pawn + 200,
        "{queen} {pawn} {pawns}"
    );
    // Neither does a pawn that has nothing to promote to.
    let useless = score("w (8|1) K0,0|Q5,5|P1,9|k20,20|n22,23");
    assert!(useless < 200, "{useless}");
    // The edges of a small board make up for the missing material.
    let edges = score("w (8|1) 1,8,1,8 K1,1|Q5,5|k8,8|n6,7");
    assert!(edges > 600, "{edges}");
    // Plenty of material does not need any help.
    let army = score("w (8|1) K0,0|Q5,5|Q6,6|R7,7|k20,25|n22,23");
    assert!(army > 2000, "{army}");
}

/// Hunting a lone king is always better than a draw, however far away the
/// hunters are, and gets better as they approach.
#[test]
fn a_hunt_is_never_worse_than_a_draw() {
    let score = |icn: &str| Evaluator::new().evaluate(&Position::from_icn(icn).unwrap());
    for army in [
        "K{x},0|K{x},2|R{x},7",
        "K{x},0|NR{x},2|NR{x},7|NR{x},4",
        "K{x},0|B{x},2|B{x},7|N{x},4|N{x},5",
        "Q{x},0|Q{x},7",
    ] {
        let at = |x: i64| {
            score(&format!(
                "w {}|k3,{}",
                army.replace("{x}", &x.to_string()),
                -5
            ))
        };
        let (near, middle, far) = (at(12), at(25), at(2000));
        assert!(far > 0, "{army}: {far}");
        assert!(
            near > middle && middle > far,
            "{army}: {near} {middle} {far}"
        );
    }
}

/// King and one or two pieces against a lone king on an open board: the engine must
/// believe in a win if, and only if, there is an arrangement that is mate.
#[test]
fn armies_that_can_mate_are_known() {
    use Kind::*;
    const REACH: Coord = 8;
    const KINDS: [Kind; 16] = [
        Knight,
        Bishop,
        Rook,
        Queen,
        Guard,
        Hawk,
        Chancellor,
        Archbishop,
        Amazon,
        Camel,
        Giraffe,
        Zebra,
        Knightrider,
        Huygen,
        Rose,
        Centaur,
    ];
    const PREY: Square = Square { x: 0, y: 0 };
    let position = |army: &[(Kind, Square)]| {
        let place = |piece, at| Placement {
            piece,
            at,
            special: false,
        };
        let mut pieces = vec![place(Piece::new(King, Color::Black), PREY)];
        pieces.extend(
            army.iter()
                .map(|&(k, at)| place(Piece::new(k, Color::White), at)),
        );
        let setup = Setup {
            rules: Default::default(),
            turn: Color::Black,
            pieces,
            en_passant: None,
            clock: 0,
            fullmove: 1,
        };
        Position::new(&setup).unwrap()
    };
    let around = |r: Coord| (-r..=r).flat_map(move |x| (-r..=r).map(move |y| Square::new(x, y)));
    // Which of the nine squares a piece takes away from the king if nothing is in
    // the way, for all places where it does.
    let views = |kind: Kind| -> Vec<(Square, u16)> {
        let from = around(REACH).filter(|&at| at != PREY);
        from.map(|at| {
            let pos = position(&[(kind, at)]);
            let (prey, id) = (pos.graph.at(PREY), pos.graph.at(at));
            let taken = around(1).enumerate();
            let mask = taken.fold(0, |m, (i, s)| m | (pos.attacks(id, s, prey) as u16) << i);
            (at, mask)
        })
        .filter(|v| v.1 != 0)
        .collect()
    };
    let kings: Vec<_> = views(King)
        .into_iter()
        .filter(|(at, _)| at.chebyshev(PREY) > 1)
        .collect();
    let views: Vec<_> = KINDS.iter().map(|&k| (k, views(k))).collect();

    let is_mate = |army: &[(Kind, Square)]| {
        let outcome = position(army).outcome();
        outcome.is_some_and(|o| o.reason == Reason::Checkmate)
    };
    let mate_with_one = |(a, places): &(Kind, Vec<(Square, u16)>)| {
        kings.iter().any(|&(k, seen)| {
            let full = places.iter().filter(|p| p.1 | seen == 0x1ff && p.0 != k);
            full.into_iter().any(|p| is_mate(&[(King, k), (*a, p.0)]))
        })
    };
    let mate_with_two = |(a, places): &(Kind, Vec<(Square, u16)>), (b, others): &(Kind, _)| {
        let others: &Vec<(Square, u16)> = others;
        kings.iter().any(|&(k, seen)| {
            places.iter().any(|&(p, mask)| {
                let missing = 0x1ff & !(seen | mask);
                let mut full = others.iter().filter(|q| q.1 & missing == missing);
                p != k
                    && full
                        .any(|&(q, _)| q != p && q != k && is_mate(&[(King, k), (*a, p), (*b, q)]))
            })
        })
    };
    let far = [
        Square::new(20, 21),
        Square::new(31, 42),
        Square::new(42, 50),
    ];
    for (i, a) in views.iter().enumerate() {
        let believed = position(&[(King, far[0]), (a.0, far[1])]);
        let needed = believed.promotions_needed_to_mate(Color::White);
        assert_eq!(needed == Some(0), mate_with_one(a), "{:?}", a.0);
        for b in &views[i..] {
            let army = [(King, far[0]), (a.0, far[1]), (b.0, far[2])];
            let needed = position(&army).promotions_needed_to_mate(Color::White);
            assert_eq!(
                needed == Some(0),
                mate_with_two(a, b),
                "{:?} {:?}",
                a.0,
                b.0
            );
        }
    }
}
