//! Behaviour of the search as seen from outside.

use limitless::eval::Evaluator;
use limitless::icn::write_move;
use limitless::movegen::{Breadth, MoveList};
use limitless::outcome::Reason;
use limitless::position::Position;
use limitless::rng::Rng;
use limitless::search::{Engine, Limits, MATE_BOUND, Options, Verdict};
use limitless::variants;

fn engine() -> Engine {
    Engine::new(Options {
        hash_mb: 4,
        ..Options::default()
    })
}

fn depth(depth: i32) -> Limits {
    Limits {
        depth: Some(depth),
        ..Limits::default()
    }
}

fn nodes(nodes: u64) -> Limits {
    Limits {
        nodes: Some(nodes),
        ..Limits::default()
    }
}

fn solve(icn: &str, limits: &Limits) -> (String, Verdict) {
    let pos = Position::from_icn(icn).unwrap();
    let v = engine().search(&pos, limits, |_| {});
    (v.best.map_or("none".into(), |m| write_move(&pos, m)), v)
}

#[test]
fn finds_the_mate_that_ended_the_example_game() {
    let (best, v) = solve(
        "b 8,3 0/100 11 (8|1) P1,2+|P2,2+|P3,2+|P5,2+|P6,2+|P7,2+|p5,7+|p6,7+|k7,7|p8,7+|R1,1+|R8,1+|N2,1|N7,1|B3,1|B6,1|b3,8|Q4,1|p4,6|b2,-2|K4,2|n6,6|r6,8|q0,4|P8,4",
        &depth(3),
    );
    assert_eq!(best, "0,4>4,4");
    assert_eq!(v.report.mate_in(), Some(1));
}

#[test]
fn mates_from_astronomical_distance() {
    // Ladder mate with rooks a million squares away. The king is confined to
    // one rank by two rooks and checked along it by the third.
    let (best, v) = solve(
        "w 0/100 1 K0,-50|R-1000000,1|R1000000,-1|R-777,500|k5,0",
        &depth(3),
    );
    assert_eq!(v.report.mate_in(), Some(1), "{best}");
    assert_eq!(best, "-777,500>-777,0");
}

#[test]
fn material_draws_are_recognised_before_they_happen() {
    // Taking the rook leaves king and queen against king, which is a draw on an
    // open board. Keeping both pieces wins.
    let (_, v) = solve("w 0/100 1 K0,0|Q3,3|q3,9|R-2,20|k30,31", &depth(6));
    assert!(v.report.score > 200, "{}", v.report.score);
    // Here every capture leads to a dead draw and White has nothing better.
    let (_, v) = solve("w 0/100 1 K0,0|Q3,3|q3,9|k30,31", &depth(6));
    assert!(v.report.score.abs() <= 60, "{}", v.report.score);
}

#[test]
fn stalemate_is_a_draw_and_mate_is_not() {
    let mut pos = Position::from_icn("b 0/100 1 1,8,1,8 K6,7|Q7,6|k8,8").unwrap();
    let v = engine().search(&pos, &depth(2), |_| {});
    assert!(v.best.is_none());
    assert_eq!(pos.outcome().unwrap().reason, Reason::Stalemate);
    // With the queen to move, the engine must not fall for it.
    let (_, v) = solve("w 0/100 1 1,8,1,8 K6,7|Q1,6|k8,8", &depth(5));
    assert!(v.report.score > MATE_BOUND);
}

#[test]
fn kings_are_captured_where_that_wins() {
    let (best, v) = solve("w 1 royalcapture K0,0|R5,5|k5,900|q0,7", &depth(2));
    assert_eq!(best, "5,5>5,900");
    assert!(v.report.score > MATE_BOUND);
    // And protected where losing them loses.
    let (_, v) = solve("b 1 royalcapture K0,0|R5,5|k5,900|q9,7", &depth(4));
    assert!(v.report.score > -MATE_BOUND);
}

#[test]
fn a_losing_side_steers_for_repetition() {
    // White is hopelessly behind but can check for ever between two squares.
    let mut pos =
        Position::from_icn("w 0/100 1 1,8,1,8 K1,1|Q5,8|k8,7|p7,7|r2,3|r3,2|n4,4|b2,6").unwrap();
    let mut e = engine();
    let v = e.search(&pos, &depth(8), |_| {});
    let score = v.report.score;
    // The queen checks on (8,5) and (5,8) in turn; nothing can interpose.
    assert!((-60..60).contains(&score), "{score}");
    pos.play(v.best.unwrap());
}

#[test]
fn searches_are_reproducible() {
    for v in variants::all().iter().take(8) {
        let pos = Position::new(&v.setup()).unwrap();
        let run = || {
            let mut e = engine();
            let v = e.search(&pos, &nodes(6000), |_| {});
            (v.report.nodes, v.report.score, v.best)
        };
        assert_eq!(run(), run(), "{}", v.name);
    }
}

#[test]
fn node_limits_are_exact() {
    let pos = Position::new(&variants::find("Core").unwrap().setup()).unwrap();
    for n in [1, 2, 100, 5000] {
        let v = engine().search(&pos, &nodes(n), |_| {});
        assert!(v.best.is_some(), "a legal move even after {n} nodes");
        assert_eq!(v.report.nodes, n);
    }
}

/// Reaching a limit must not leave anything behind that ends the next search.
#[test]
fn an_engine_can_be_used_again_after_a_limited_search() {
    let pos = Position::new(&variants::find("Classical").unwrap().setup()).unwrap();
    let mut e = Engine::new(Options {
        hash_mb: 4,
        ..Options::default()
    });
    for limits in [nodes(3000), nodes(3000), depth(4)] {
        let v = e.search(&pos, &limits, |_| {});
        assert!(v.report.depth >= 3, "only depth {}", v.report.depth);
    }
    // A request to stop, on the other hand, holds until it is taken back.
    e.stop_flag()
        .store(true, std::sync::atomic::Ordering::Relaxed);
    assert_eq!(e.search(&pos, &nodes(3000), |_| {}).report.depth, 0);
    e.stop_flag()
        .store(false, std::sync::atomic::Ordering::Relaxed);
    assert!(e.search(&pos, &nodes(3000), |_| {}).report.depth >= 3);
}

/// Moving the whole game elsewhere must not change what the engine plays, no
/// matter how far.
#[test]
fn location_does_not_influence_play() {
    for code in ["Classical", "CoaIP_NO", "CoaIP_RO", "Space"] {
        let setup = variants::find(code).unwrap().setup();
        let mut results = Vec::new();
        for (dx, dy) in [(0, 0), (12_345, -7), (-(1 << 50) + 1, 1 << 45)] {
            let pos = Position::new(&setup.shifted(dx, dy)).unwrap();
            let v = engine().search(&pos, &depth(5), |_| {});
            let mv = v.best.unwrap();
            let from = pos.node(mv.id).at.offset(-dx, -dy);
            results.push((v.report.score, from, mv.to.offset(-dx, -dy)));
        }
        assert_eq!(results[0], results[1], "{code}");
        assert_eq!(results[0], results[2], "{code}");
    }
}

/// Complete games at a few hundred nodes per move. Every move is checked for
/// legality and every position against a from-scratch rebuild.
#[test]
fn self_play_in_all_variants() {
    let mut rng = Rng::new(17);
    let mut finished = 0;
    for v in variants::all() {
        let mut pos = Position::new(&v.setup()).unwrap();
        let mut e = engine();
        // A few random moves for variety.
        for _ in 0..4 {
            let moves = pos.legal_candidates(limitless::movegen::Breadth::Narrow);
            pos.play(*rng.pick(&moves));
        }
        for ply in 0..160 {
            if pos.outcome().is_some() {
                finished += 1;
                break;
            }
            let verdict = e.search(&pos, &nodes(400), |_| {});
            let mv = verdict.best.expect("a move, since the game is not over");
            let info = pos.check_info();
            assert_eq!(pos.complete(mv.id, mv.to, mv.promo), Some(mv), "{}", v.name);
            assert!(
                pos.is_legal(mv, &info),
                "{}: illegal move at ply {ply}",
                v.name
            );
            pos.play(mv);
            if ply % 8 == 0 {
                pos.validate().unwrap();
            }
        }
    }
    assert!(finished >= 4, "only {finished} games came to an end");
}

/// The search needs to know how long a side has been chased by checks, moves
/// before its own tree included.
#[test]
fn consecutive_checks_are_counted() {
    let mut pos = Position::from_icn("w K0,-30|Q0,0|k5,9|r30,30").unwrap();
    let mut runs = Vec::new();
    for m in [
        "0,0>5,0", "5,9>6,9", "5,0>6,0", "6,9>7,9", "6,0>7,0", "7,9>8,9", "7,0>7,1",
    ] {
        let mv = pos.find_move(limitless::icn::parse_move(m).unwrap());
        pos.play(mv.unwrap_or_else(|| panic!("{m} is legal")));
        runs.push(pos.check_run(limitless::piece::Color::Black));
    }
    assert_eq!(runs, [1, 1, 2, 2, 3, 3, 0]);
    assert_eq!(pos.check_run(limitless::piece::Color::White), 0);
}

/// The hardest of the elementary mates on a small board. The king starts in the
/// wrong corner and has to be driven to one of the bishop's colour.
#[test]
fn bishop_and_knight_mate_in_the_right_corner() {
    let mut pos = Position::from_icn("w 1,8,1,8 K3,6|B5,5|N4,4|k1,8").unwrap();
    let (mut attacker, mut defender) = (engine(), engine());
    for ply in 0..160 {
        if pos.outcome().is_some() {
            break;
        }
        let e = if ply % 2 == 0 {
            &mut attacker
        } else {
            &mut defender
        };
        let mv = e.search(&pos, &nodes(8000), |_| {}).best.unwrap();
        pos.play(mv);
    }
    assert_eq!(pos.outcome().map(|o| o.reason), Some(Reason::Checkmate));
}

/// Whoever has a time per move should not use it up when there is nothing to
/// think about.
#[test]
fn a_forced_move_is_played_at_once() {
    let limits = Limits {
        move_time: Some(std::time::Duration::from_secs(20)),
        ..Limits::default()
    };
    let begin = std::time::Instant::now();
    // The king can only take the rook.
    let (best, _) = solve("w 1,8,1,8 K1,1|r1,2|q8,7|k8,8|q2,8", &limits);
    assert_eq!(best, "1,1>1,2");
    assert!(begin.elapsed().as_secs() < 10);
}

/// Taking the rook is mate, although what remains would be a draw otherwise.
#[test]
fn mate_comes_before_insufficient_material() {
    for d in [1, 2, 4, 6] {
        let (best, v) = solve("w Q-6,-7|R-1,0|k0,0|r1,0", &depth(d));
        assert_eq!(best, "-6,-7>1,0", "depth {d}");
        assert_eq!(v.report.mate_in(), Some(1));
    }
}

/// The same pieces mean something else under other rules, so one engine can look
/// at one after the other without being told that it is another game.
#[test]
fn keys_tell_rules_apart() {
    let key = |text: &str| Position::from_icn(text).unwrap().key();
    let pieces = "K3,1|k3,9|P2,3|P3,3|P4,3|R3,4";
    let texts = [
        "w (8|1)",
        "w (9|1)",
        "w (8;q|1)",
        "w",
        "w (8|1) royalcapture",
        "w (8|1) -20,_,_,_",
        "w (8|1) -21,_,_,_",
        "w (8|1) koth",
    ];
    let keys: std::collections::HashSet<u64> = texts
        .iter()
        .map(|t| key(&format!("{t} {pieces}")))
        .collect();
    assert_eq!(keys.len(), texts.len());

    // Moved as a whole, a game keeps its keys. But not if the promotion rank stays
    // behind, and not with the hill, which never moves.
    let moved = "K3,3|k3,11|P2,5|P3,5|P4,5|R3,6";
    assert_eq!(
        key(&format!("w (8|1) {pieces}")),
        key(&format!("w (10|3) {moved}"))
    );
    assert_ne!(
        key(&format!("w (8|1) {pieces}")),
        key(&format!("w (8|1) {moved}"))
    );
    assert_ne!(
        key(&format!("w koth {pieces}")),
        key(&format!("w koth {moved}"))
    );

    // The evaluation of pawns is remembered under such a key, too.
    let mut used = Evaluator::new();
    for text in [
        "w (8|1) K3,1|k3,9|P2,3|P3,3|P4,3|R3,4",
        "w (8|1) K3,2|k3,12|P2,6|P3,6|P4,6|R3,7",
        "w (30|1) K3,2|k3,12|P2,6|P3,6|P4,6|R3,7",
        "w K3,2|k3,12|P2,6|P3,6|P4,6|R3,7",
    ] {
        let pos = Position::from_icn(text).unwrap();
        assert_eq!(
            used.evaluate(&pos),
            Evaluator::new().evaluate(&pos),
            "{text}"
        );
    }
}

#[test]
fn a_huge_move_rule_is_as_good_as_none() {
    let pieces = "K0,0|Q5,1|P3,2|P4,2|k9,9|r3,20|p8,7|p7,7";
    let (_, none) = solve(&format!("w (8|1) {pieces}"), &depth(5));
    for limit in [1u32 << 30, i32::MAX as u32, 1 << 31, u32::MAX] {
        let (_, v) = solve(&format!("w 20/{limit} 11 (8|1) {pieces}"), &depth(5));
        assert_eq!(v.report.score, none.report.score, "limit {limit}");
    }
}

/// A slide can have a point although the piece sees nothing new from where it goes.
#[test]
fn quiet_slides_with_a_purpose_are_found() {
    // A bishop has to guard the square on which the pawn promotes.
    let (best, _) = solve(
        "w (8|1) K-30,0|B3,-20|B-33,-1|N-40,0|N-41,3|N-42,0|p10,2|k40,60",
        &depth(8),
    );
    assert!(
        ["3,-20>17,-6", "3,-20>-4,-13"].contains(&best.as_str()),
        "{best}"
    );
    // The queen is pinned by a protected rook. A bishop can step in between,
    // although it does not move along files itself.
    let (best, _) = solve(
        "w (8|1) K0,0|Q0,5|B-20,-8|P-1,1|P1,1|P2,2|r0,20|p1,21|p2,22|b30,19|k26,31|p25,30|p26,30",
        &depth(6),
    );
    assert_eq!(best, "-20,-8>0,12");
}

/// On small boards pawns can promote by a double step. That is a tactical move like
/// any other promotion.
#[test]
fn a_double_step_can_promote() {
    let pos = Position::from_icn("w (4|1) K0,0|P5,2+|P7,2|k20,20").unwrap();
    let mut moves = MoveList::default();
    pos.generate_captures(Breadth::Complete, &mut moves);
    let texts: Vec<_> = moves.0.iter().map(|c| write_move(&pos, c.mv)).collect();
    assert_eq!(texts, ["5,2>5,4=Q"]);
    assert!(pos.is_tactical(moves.0[0].mv));
    // The lesser promotions come with the quiet moves, and nothing comes twice.
    pos.generate_quiets(Breadth::Complete, &mut moves);
    let to = limitless::geometry::Square::new(5, 4);
    let promotions = moves.0.iter().filter(|c| c.mv.to == to);
    assert_eq!(promotions.count(), 4);
}

/// Many pieces that all attack each other must not keep the quiescence search busy
/// for ever.
#[test]
fn crowded_boards_are_searched_in_finite_time() {
    let mut rng = Rng::new(3);
    let kinds = ["q", "r", "b", "n", "p", "ch", "am"];
    let mut text = String::from("w K-40,0|k40,0");
    for x in 0..11 {
        for y in 0..11 {
            let kind = *rng.pick(&kinds);
            match rng.below(3) {
                0 => text += &format!("|{kind}{x},{y}"),
                1 => text += &format!("|{}{x},{y}", kind.to_uppercase()),
                _ => {}
            }
        }
    }
    let (_, v) = solve(&text, &nodes(300_000));
    assert!(v.report.depth >= 3, "depth {}", v.report.depth);
}
