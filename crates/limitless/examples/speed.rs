//! Times the building blocks of the engine on positions from all variants.
//! Reports the fastest of many repetitions, which is insensitive to other load
//! on the machine.
//!
//! `cargo run --release -p limitless --example speed`

use limitless::eval::Evaluator;
use limitless::movegen::{Breadth, MoveList};
use limitless::position::Position;
use limitless::rng::Rng;
use limitless::variants;
use std::hint::black_box;
use std::time::Instant;

fn best(mut f: impl FnMut()) -> f64 {
    let mut best = f64::MAX;
    for _ in 0..60 {
        let t = Instant::now();
        f();
        best = best.min(t.elapsed().as_secs_f64());
    }
    best * 1e9
}

fn main() {
    println!(
        "{:<20} {:>6} {:>8} {:>8} {:>8} {:>8} {:>8} {:>8}",
        "ns per call", "pieces", "eval", "checks", "captures", "narrow", "wide", "make"
    );
    for v in variants::all() {
        let mut rng = Rng::new(4);
        let mut list: Vec<Position> = Vec::new();
        let mut pos = Position::new(&v.setup()).unwrap();
        for ply in 0..40 {
            if pos.outcome().is_some() {
                break;
            }
            let moves = pos.legal_candidates(Breadth::Narrow);
            pos.play(*rng.pick(&moves));
            if ply % 4 == 3 {
                list.push(pos.clone());
            }
        }
        let n = list.len() as f64;
        let pieces: usize = list.iter().map(|p| p.on_board().count()).sum();
        let mut e = Evaluator::new();
        let eval = best(|| {
            list.iter().for_each(|p| {
                black_box(e.evaluate(p));
            })
        });
        let checks = best(|| {
            list.iter().for_each(|p| {
                black_box(p.check_info());
            })
        });
        let mut out = MoveList::with_capacity(1000);
        let mut generate = |quiet: Option<Breadth>| {
            best(|| {
                for p in &list {
                    out.0.clear();
                    match quiet {
                        None => p.generate_captures(Breadth::Narrow, &mut out),
                        Some(b) => p.generate_quiets(b, &mut out),
                    }
                    black_box(out.len());
                }
            })
        };
        let (captures, narrow, wide) = (
            generate(None),
            generate(Some(Breadth::Narrow)),
            generate(Some(Breadth::Wide)),
        );
        let mut pairs: Vec<(Position, Vec<_>)> = list
            .iter()
            .map(|p| {
                let mut p = p.clone();
                let m = p.legal_candidates(Breadth::Narrow);
                (p, m)
            })
            .collect();
        let moves: usize = pairs.iter().map(|p| p.1.len()).sum();
        let make = best(|| {
            for (p, moves) in &mut pairs {
                for &m in moves.iter() {
                    p.make(m);
                    p.unmake();
                }
            }
        });
        println!(
            "{:<20} {:>6.0} {:>8.0} {:>8.0} {:>8.0} {:>8.0} {:>8.0} {:>8.0}",
            v.code,
            pieces as f64 / n,
            eval / n,
            checks / n,
            captures / n,
            narrow / n,
            wide / n,
            make / moves as f64
        );
    }
}
