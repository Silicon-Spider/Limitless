//! A deterministic benchmark.
//!
//! Searches a fixed set of positions from every variant to a fixed depth with a
//! single thread and counts nodes. The total is a *signature* of the engine's
//! behaviour: two builds with the same signature search the same trees, so a pure
//! speedup or refactoring must not change it. Comparing signatures per variant
//! also shows which variants a change touches at all.
//!
//! The reverse does not hold entirely. What only happens at greater depths, or
//! only with a clock, leaves the signature as it is.
//!
//! Every variant contributes its start and, from the same game, several later
//! positions searched one after the other with warm tables, because some
//! changes (the ageing of histories, for example) only show there.

use crate::movegen::Breadth;
use crate::position::Position;
use crate::rng::Rng;
use crate::search::{Engine, Limits, Options};
use crate::time::Instant;
use crate::variants::{self, Variant};
use std::time::Duration;

pub const DEFAULT_DEPTH: i32 = 8;
const POSITIONS: usize = 5;

#[derive(Clone, Debug)]
pub struct VariantResult {
    pub code: &'static str,
    pub nodes: u64,
    pub time: Duration,
}

#[derive(Clone, Debug)]
pub struct Result {
    pub variants: Vec<VariantResult>,
}

impl Result {
    pub fn nodes(&self) -> u64 {
        self.variants.iter().map(|v| v.nodes).sum()
    }

    pub fn nps(&self) -> u64 {
        let time: f64 = self.variants.iter().map(|v| v.time.as_secs_f64()).sum();
        (self.nodes() as f64 / time.max(1e-9)) as u64
    }
}

/// Positions of a short pseudo-random game. The moves depend on nothing but the
/// variant and the rules, so they stay the same when the engine changes.
fn positions(variant: &Variant, seed: u64) -> Vec<Position> {
    let mut rng = Rng::for_index(seed, 0);
    let mut pos = Position::new(&variant.setup()).expect("built-in variants are valid");
    let mut out = vec![pos.clone()];
    'game: while out.len() < POSITIONS {
        for _ in 0..9 {
            // Wide lists in a canonical order do not depend on move ordering.
            let mut moves = pos.legal_candidates(Breadth::Wide);
            moves.sort_by_key(|m| (m.id, m.to, m.promo.map(|k| k as u8)));
            // Mostly small moves, so that the armies stay in contact.
            let near: Vec<_> = moves
                .iter()
                .filter(|m| pos.node(m.id).at.chebyshev(m.to) <= 3)
                .copied()
                .collect();
            let list = if near.is_empty() || rng.below(8) == 0 {
                &moves
            } else {
                &near
            };
            pos.play(*rng.pick(list));
            if pos.outcome().is_some() {
                break 'game;
            }
        }
        out.push(pos.clone());
    }
    out
}

/// Runs the benchmark. `on_variant` is called as results come in.
pub fn run(depth: i32, mut on_variant: impl FnMut(&VariantResult)) -> Result {
    let mut engine = Engine::new(Options {
        hash_mb: 16,
        threads: 1,
        ..Options::default()
    });
    let mut out = Vec::new();
    for v in variants::all() {
        engine.new_game();
        let mut nodes = 0;
        let mut time = Duration::ZERO;
        for pos in positions(v, 1) {
            let start = Instant::now();
            let limits = Limits {
                depth: Some(depth),
                ..Limits::default()
            };
            nodes += engine.search(&pos, &limits, |_| {}).report.nodes;
            time += start.elapsed();
        }
        let r = VariantResult {
            code: v.code,
            nodes,
            time,
        };
        on_variant(&r);
        out.push(r);
    }
    Result { variants: out }
}
