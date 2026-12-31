//! Making opening books.
//!
//! Openings should be varied, plausible, and neither decided nor in the middle
//! of an exchange. From the start of a variant, each move is drawn at random
//! from a sample of candidates, with better moves (by a very quick search) more
//! likely. The resulting position is then checked with a deeper search and
//! kept only if it is quiet and about as level as the start of the variant. (Not
//! every variant is balanced; in those that are not, each side gets to play the
//! better one anyway.)

use crate::args::Args;
use crate::openings::variant_set;
use limitless::eval::Evaluator;
use limitless::icn::write_move;
use limitless::movegen::Breadth;
use limitless::piece::Color;
use limitless::position::Position;
use limitless::rng::Rng;
use limitless::search::{Engine, Limits, MATE_BOUND, Options};
use limitless::variants::Variant;
use std::collections::HashSet;
use std::fmt::Write;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

struct Recipe {
    plies: (u64, u64),
    /// Largest acceptable shift of the balance in centipawns.
    band: i32,
    /// Nodes per candidate move, and for the final check.
    nodes: u64,
    verify: u64,
    /// Candidates sampled per move, and how strongly better ones are preferred:
    /// a move that is worse by `temperature` centipawns is e times less likely.
    sample: usize,
    temperature: f64,
}

fn score(engine: &mut Engine, pos: &Position, nodes: u64) -> i32 {
    let limits = Limits {
        nodes: Some(nodes),
        ..Limits::default()
    };
    engine.search(pos, &limits, |_| {}).report.score
}

/// The same from White's point of view.
fn balance(engine: &mut Engine, pos: &Position, nodes: u64) -> i32 {
    match pos.turn() {
        Color::White => score(engine, pos, nodes),
        _ => -score(engine, pos, nodes),
    }
}

/// Tries to make one opening. `None` if the result is not usable. `level` is the
/// balance of the start of the variant.
fn attempt(
    engine: &mut Engine,
    variant: &Variant,
    level: i32,
    recipe: &Recipe,
    rng: &mut Rng,
) -> Option<(Vec<String>, u64)> {
    let mut pos = Position::new(&variant.setup()).ok()?;
    let mut moves = Vec::new();
    let plies = recipe.plies.0 + rng.below(recipe.plies.1 - recipe.plies.0 + 1);
    for _ in 0..plies {
        let mut candidates = pos.legal_candidates(Breadth::Wide);
        rng.shuffle(&mut candidates);
        candidates.truncate(recipe.sample);
        let mut scored = Vec::new();
        for mv in candidates {
            let mut next = pos.clone();
            next.play(mv);
            if next.outcome().is_some() {
                continue;
            }
            scored.push((mv, -score(engine, &next, recipe.nodes)));
        }
        let best = scored.iter().map(|s| s.1).max()?;
        let weights: Vec<f64> = scored
            .iter()
            .map(|s| ((s.1 - best) as f64 / recipe.temperature).exp())
            .collect();
        let mut pick = rng.unit() * weights.iter().sum::<f64>();
        let mut chosen = scored.len() - 1;
        for (i, w) in weights.iter().enumerate() {
            if pick < *w {
                chosen = i;
                break;
            }
            pick -= w;
        }
        let mv = scored[chosen].0;
        moves.push(write_move(&pos, mv));
        pos.play(mv);
    }
    if pos.in_check(pos.turn()) {
        return None;
    }
    let deep = balance(engine, &pos, recipe.verify);
    let still = match pos.turn() {
        Color::White => Evaluator::new().evaluate(&pos),
        _ => -Evaluator::new().evaluate(&pos),
    };
    // A large gap between static evaluation and search means that something is
    // hanging.
    let quiet = (deep - still).abs() <= 130;
    let fair = (deep - level).abs() <= recipe.band;
    (fair && deep.abs() < MATE_BOUND && quiet).then(|| (moves, pos.key()))
}

/// `lab book`
pub fn make(mut args: Args) -> Result<i32, String> {
    let out = args.required("out")?;
    let set = args.text("variants").unwrap_or_else(|| "wide".into());
    let variants = variant_set(&set)?;
    let per_variant: usize = args.or("per-variant", 250)?;
    let seed: u64 = args.or("seed", 1)?;
    let recipe = Recipe {
        plies: (args.or("min-plies", 4)?, args.or("max-plies", 9)?),
        band: args.or("band", 110)?,
        nodes: args.or("nodes", 250)?,
        verify: args.or("verify", 12_000)?,
        sample: args.or("sample", 10)?,
        temperature: args.or("temperature", 45.0)?,
    };
    let cores = std::thread::available_parallelism().map_or(1, |n| n.get());
    let threads = args.or("concurrency", cores)?.clamp(1, variants.len());
    args.finish()?;
    if recipe.plies.0 > recipe.plies.1 || recipe.sample == 0 {
        return Err("impossible recipe".into());
    }
    if std::path::Path::new(&out).exists() {
        return Err(format!(
            "{out} exists. A book that has been used must not change; choose another name"
        ));
    }

    let results: Vec<Mutex<Vec<Vec<String>>>> =
        variants.iter().map(|_| Mutex::new(Vec::new())).collect();
    let job = AtomicUsize::new(0);
    std::thread::scope(|scope| {
        for _ in 0..threads {
            scope.spawn(|| {
                let mut engine = Engine::new(Options {
                    hash_mb: 4,
                    ..Options::default()
                });
                loop {
                    let i = job.fetch_add(1, Ordering::Relaxed);
                    let Some(v) = variants.get(i) else { return };
                    let start = Position::new(&v.setup()).expect("built-in variants are valid");
                    engine.new_game();
                    let level = balance(&mut engine, &start, 4 * recipe.verify);
                    let mut seen = HashSet::new();
                    let mut list = Vec::new();
                    let limit = 40 * per_variant as u64;
                    for n in 0..limit {
                        // Each attempt has its own generator and fresh tables,
                        // so the book does not depend on scheduling.
                        let mut rng = Rng::for_index(seed ^ limitless::zobrist::text(v.code), n);
                        engine.new_game();
                        if let Some((moves, key)) = attempt(&mut engine, v, level, &recipe, &mut rng)
                            && seen.insert(key)
                        {
                            list.push(moves);
                            if list.len() == per_variant {
                                eprintln!(
                                    "{:<20} {per_variant} openings after {} attempts, level {level:+}",
                                    v.code,
                                    n + 1
                                );
                                break;
                            }
                        }
                    }
                    if list.len() < per_variant {
                        eprintln!(
                            "{:<20} only {} openings after {limit} attempts, level {level:+}",
                            v.code,
                            list.len()
                        );
                    }
                    *results[i].lock().unwrap() = list;
                }
            });
        }
    });

    let mut text = String::new();
    let _ = writeln!(
        text,
        "# Opening book for Limitless tests: variant, tab, moves from its start."
    );
    let _ = writeln!(
        text,
        "# Made by `lab book --variants {set} --per-variant {per_variant} --seed {seed} --min-plies {} --max-plies {} --band {} --nodes {} --verify {} --sample {} --temperature {}`",
        recipe.plies.0,
        recipe.plies.1,
        recipe.band,
        recipe.nodes,
        recipe.verify,
        recipe.sample,
        recipe.temperature
    );
    let _ = writeln!(
        text,
        "# with engine {}. Never edit or regenerate a book in use; make a new one.",
        crate::builder::built_in_engine()
    );
    let mut total = 0;
    for (v, list) in variants.iter().zip(results) {
        for moves in list.into_inner().unwrap() {
            let _ = writeln!(text, "{}\t{}", v.code, moves.join(" "));
            total += 1;
        }
    }
    if let Some(dir) = std::path::Path::new(&out).parent() {
        std::fs::create_dir_all(dir)
            .map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
    }
    std::fs::write(&out, text).map_err(|e| format!("cannot write {out}: {e}"))?;
    println!("{total} openings written to {out}");
    Ok(0)
}
