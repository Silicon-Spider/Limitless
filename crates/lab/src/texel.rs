//! Fitting the evaluation weights to game results.
//!
//! The evaluation is linear in its weights, so a position is fully described by
//! how often each weight occurs in it. The tuner extracts these counts once and
//! then adjusts all weights together by gradient descent, so that the logistic
//! function of the evaluation predicts the outcome of the games as well as
//! possible.
//!
//! Three precautions matter more than the optimiser:
//!
//! * Games are held out as a whole. Positions of one game share its result, so
//!   splitting by position would let the fit memorise games unnoticed.
//! * Weights are pulled towards their current values, as strongly as a Bayesian
//!   would who expects each term to be off by a few tens of centipawns. Those
//!   that the data says little about stay where they are.
//! * A lower error is not a stronger engine. The result is a candidate for an
//!   SPRT, nothing more.

use crate::args::Args;
use crate::game::{CUT_OFF, Ply};
use crate::run::read_pairs;
use limitless::eval::weights::{self, COUNT, S, Weights};
use limitless::eval::{Evaluator, FULL_SCALE};
use limitless::icn;
use limitless::piece::Color;
use limitless::position::Position;
use limitless::rng::Rng;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

/// One training position.
struct Sample {
    /// (weight, White's count minus Black's), only where not zero.
    counts: Vec<(u16, i16)>,
    /// Share of the middlegame, 0 to 1.
    phase: f32,
    /// Share of a lead that counts, for whoever is ahead.
    scale: f32,
    /// Score that does not depend on the weights.
    fixed: f32,
    /// What the evaluation should predict: 1 for a White win.
    target: f32,
    weight: f32,
    /// The game it is from: number, result, and whether a border is near.
    game: u32,
    result: f32,
    border: bool,
}

/// Result expected from a score, if `scale` centipawns are worth 10:1.
fn sigmoid(cp: f64, scale: f64) -> f64 {
    1.0 / (1.0 + (-cp * std::f64::consts::LN_10 / scale).exp())
}

type Vector = Vec<[f64; 2]>;

fn predict(s: &Sample, w: &[[f64; 2]]) -> f64 {
    let (mut mg, mut eg) = (0.0, 0.0);
    for &(i, n) in &s.counts {
        mg += w[i as usize][0] * n as f64;
        eg += w[i as usize][1] * n as f64;
    }
    let p = s.phase as f64;
    (mg * p + eg * (1.0 - p)) * s.scale as f64 + s.fixed as f64
}

/// Weighted mean squared error, and its gradient if wanted.
fn loss(samples: &[Sample], w: &[[f64; 2]], scale: f64, gradient: Option<&mut Vector>) -> f64 {
    let threads = std::thread::available_parallelism().map_or(1, |n| n.get());
    let chunk = samples.len().div_ceil(threads).max(1);
    let want = gradient.is_some();
    let parts: Vec<(f64, f64, Vector)> = std::thread::scope(|scope| {
        let handles: Vec<_> = samples
            .chunks(chunk)
            .map(|part| {
                scope.spawn(move || {
                    let (mut sum, mut total) = (0.0, 0.0);
                    let mut g = vec![[0.0; 2]; if want { COUNT } else { 0 }];
                    for s in part {
                        let p = sigmoid(predict(s, w), scale);
                        let error = p - s.target as f64;
                        let weight = s.weight as f64;
                        sum += weight * error * error;
                        total += weight;
                        if want {
                            let slope =
                                weight * 2.0 * error * p * (1.0 - p) * std::f64::consts::LN_10
                                    / scale
                                    * s.scale as f64;
                            let phase = s.phase as f64;
                            for &(i, n) in &s.counts {
                                let d = slope * n as f64;
                                g[i as usize][0] += d * phase;
                                g[i as usize][1] += d * (1.0 - phase);
                            }
                        }
                    }
                    (sum, total, g)
                })
            })
            .collect();
        handles
            .into_iter()
            .map(|h| h.join().expect("worker thread"))
            .collect()
    });
    let total: f64 = parts.iter().map(|p| p.1).sum::<f64>().max(1e-9);
    if let Some(g) = gradient {
        g.iter_mut().for_each(|v| *v = [0.0; 2]);
        for (_, _, part) in &parts {
            for (a, b) in g.iter_mut().zip(part) {
                a[0] += b[0] / total;
                a[1] += b[1] / total;
            }
        }
    }
    parts.iter().map(|p| p.0).sum::<f64>() / total
}

/// What a game that was stopped for its length would probably have ended in,
/// judged by the last scores. Counting such games as draws would teach that
/// winning positions that take long to win are worth nothing.
fn likely_result(plies: &[Ply], scale: f64) -> f64 {
    let last: Vec<f64> = plies
        .iter()
        .rev()
        .take(8)
        .filter_map(|p| p.cp)
        .map(|cp| sigmoid(cp as f64, scale))
        .collect();
    if last.is_empty() {
        0.5
    } else {
        last.iter().sum::<f64>() / last.len() as f64
    }
}

/// How strongly each weight is pulled towards its starting value: the factor of
/// the squared change in the loss.
///
/// The prior is about the *effect* of a term, that is weight times typical
/// count, since weights of terms that occur ten times in a position and of
/// terms that occur once are not comparable. Large weights may change more.
/// Positions of one game share one result, so a game counts as two independent
/// observations, not as one per position.
fn pulls(samples: &[Sample], games: usize, start: &Vector, prior: f64, error: f64) -> Vector {
    let mut squares = vec![(0.0, 0u64); COUNT];
    for s in samples {
        for &(i, n) in &s.counts {
            let q = &mut squares[i as usize];
            q.0 += (n as f64).powi(2);
            q.1 += 1;
        }
    }
    let observations = 2.0 * games as f64;
    squares
        .iter()
        .zip(start)
        .map(|(&(sum, n), w)| {
            let typical = (sum / n.max(1) as f64).sqrt().max(1.0);
            w.map(|v| {
                let expected = prior / typical + 0.1 * v.abs();
                error / (observations * expected * expected)
            })
        })
        .collect()
}

struct Data {
    training: Vec<Sample>,
    validation: Vec<Sample>,
    games: usize,
}

/// Extracts quiet positions from recorded games.
fn load(
    dirs: &[String],
    blend: f64,
    scale: f64,
    per_game: usize,
    seed: u64,
) -> Result<Data, String> {
    let mut data = Data {
        training: Vec::new(),
        validation: Vec::new(),
        games: 0,
    };
    let mut per_variant: BTreeMap<&str, usize> = BTreeMap::new();
    let mut evaluator = Evaluator::new();
    let mut tagged: Vec<(&'static str, bool, Sample)> = Vec::new();
    for dir in dirs {
        for pair in read_pairs(Path::new(dir))? {
            for game in &pair.games {
                if game.fault.is_some() {
                    continue;
                }
                data.games += 1;
                let mut rng = Rng::for_index(seed, data.games as u64);
                let held_out = rng.below(8) == 0;
                let result = match game.winner {
                    Some(Color::White) => 1.0,
                    Some(_) => 0.0,
                    None if game.reason == CUT_OFF => likely_result(&game.plies, scale),
                    None => 0.5,
                };
                let mut pos: Position = pair.opening.position()?;
                let mut candidates: Vec<Sample> = Vec::new();
                for ply in &game.plies {
                    let mv = icn::parse_move(&ply.text)
                        .and_then(|m| pos.find_move(m))
                        .ok_or_else(|| {
                            format!("{dir}: illegal move {} in pair {}", ply.text, pair.index)
                        })?;
                    let cp = ply.cp.unwrap_or(0);
                    if ply.cp.is_some()
                        && cp.abs() < 2500
                        && !pos.is_tactical(mv)
                        && !pos.in_check(pos.turn())
                    {
                        let t = evaluator.trace(&pos);
                        // Positions whose static score is far off are tactical
                        // even if the best move is quiet.
                        let still = t.score(&weights::DEFAULT);
                        if (still - cp).abs() < 400 {
                            let counts = (0..COUNT)
                                .filter_map(|i| {
                                    let n = t.counts[0][i] - t.counts[1][i];
                                    (n != 0).then_some((i as u16, n as i16))
                                })
                                .collect();
                            candidates.push(Sample {
                                counts,
                                phase: t.phase as f32 / 256.0,
                                // Who is ahead hardly ever depends on the weights.
                                scale: t.scale[(still < t.fixed) as usize] as f32
                                    / FULL_SCALE as f32,
                                fixed: t.fixed as f32,
                                target: (blend * result + (1.0 - blend) * sigmoid(cp as f64, scale))
                                    as f32,
                                weight: 1.0,
                                game: data.games as u32,
                                result: result as f32,
                                border: pos.rules.border.is_near(),
                            });
                        }
                    }
                    pos.play(mv);
                }
                // A handful of positions per game: neighbours are nearly equal.
                rng.shuffle(&mut candidates);
                candidates.truncate(per_game);
                *per_variant.entry(pair.opening.variant).or_default() += candidates.len();
                tagged.extend(
                    candidates
                        .into_iter()
                        .map(|s| (pair.opening.variant, held_out, s)),
                );
            }
        }
    }
    // Every variant counts the same, however many positions it contributed.
    let mean = tagged.len() as f64 / per_variant.len().max(1) as f64;
    for (variant, held_out, mut sample) in tagged {
        sample.weight = (mean / per_variant[variant] as f64) as f32;
        if held_out {
            &mut data.validation
        } else {
            &mut data.training
        }
        .push(sample);
    }
    println!(
        "{} games, {} training and {} validation positions",
        data.games,
        data.training.len(),
        data.validation.len()
    );
    for (v, n) in &per_variant {
        println!("  {v:<20} {n}");
    }
    if data.training.len() < 1000 || data.validation.is_empty() {
        return Err("not enough positions".into());
    }
    Ok(data)
}

/// Compares prediction and outcome where the evaluation takes only a part of a
/// lead for real, or adds something for hunting a lone king. These rules have no
/// weights and are not fitted, but here one can see whether they are right.
fn endings(samples: &[Sample], w: &[[f64; 2]], scale: f64) -> Vec<String> {
    #[derive(Default)]
    struct Group {
        games: BTreeSet<u32>,
        positions: usize,
        predicted: f64,
        actual: f64,
    }
    let mut groups: BTreeMap<(bool, bool, u8), Group> = BTreeMap::new();
    for s in samples {
        let share = (s.scale * FULL_SCALE as f32).round() as u8;
        if share as i32 == FULL_SCALE && s.fixed == 0.0 {
            continue;
        }
        let p = sigmoid(predict(s, w), scale);
        // From the point of view of the side that is ahead.
        let (p, t) = if p < 0.5 {
            (1.0 - p, 1.0 - s.result as f64)
        } else {
            (p, s.result as f64)
        };
        let kind = (s.border, s.fixed != 0.0, share);
        let g = groups.entry(kind).or_default();
        g.games.insert(s.game);
        g.positions += 1;
        g.predicted += p;
        g.actual += t;
    }
    let line = |(&(border, hunt, share), g): (&(bool, bool, u8), &Group)| {
        let n = g.positions as f64;
        format!(
            "{share:>5}/{FULL_SCALE} {:>7} {:>5} {:>7} {:>10} {:>10.2} {:>8.2}",
            if border { "yes" } else { "" },
            if hunt { "yes" } else { "" },
            g.games.len(),
            g.positions,
            g.predicted / n,
            g.actual / n
        )
    };
    groups.iter().map(line).collect()
}

/// Finds the scale at which scores best predict results.
fn best_scale(samples: &[Sample], w: &[[f64; 2]]) -> f64 {
    let (mut lo, mut hi) = (100.0f64, 2500.0f64);
    // Golden section search on a unimodal function.
    let g = 0.618_033_988_75;
    for _ in 0..24 {
        let (a, b) = (hi - g * (hi - lo), lo + g * (hi - lo));
        if loss(samples, w, a, None) < loss(samples, w, b, None) {
            hi = b;
        } else {
            lo = a;
        }
    }
    0.5 * (lo + hi)
}

fn rounded(w: &Vector) -> Weights {
    let mut out = weights::DEFAULT;
    for (o, v) in out.as_mut_slice().iter_mut().zip(w) {
        *o = S {
            mg: v[0].round() as i32,
            eg: v[1].round() as i32,
        };
    }
    out
}

fn to_vector(w: &Weights) -> Vector {
    w.as_slice()
        .iter()
        .map(|s| [s.mg as f64, s.eg as f64])
        .collect()
}

/// `lab texel`
pub fn tune(mut args: Args) -> Result<i32, String> {
    let blend: f64 = args.or("result-weight", 0.6)?;
    let epochs: usize = args.or("epochs", 400)?;
    let prior: f64 = args.or("prior", 12.0)?;
    let rate: f64 = args.or("rate", 0.8)?;
    let per_game: usize = args.or("per-game", 16)?;
    let seed: u64 = args.or("seed", 1)?;
    let apply = args.text("apply");
    let dirs = args.positional();
    args.finish()?;
    if dirs.is_empty() {
        return Err("name the runs to learn from".into());
    }

    let start = to_vector(&weights::DEFAULT);
    // The search scores in the target need a scale before one can be fitted;
    // the game results then determine the final one.
    let data = load(&dirs, blend, 600.0, per_game, seed)?;
    let scale = best_scale(&data.training, &start);
    let before = (
        loss(&data.training, &start, scale, None),
        loss(&data.validation, &start, scale, None),
    );
    println!(
        "scale {scale:.0} cp for 10:1; error {:.6} training, {:.6} validation",
        before.0, before.1
    );

    let pull = pulls(&data.training, data.games * 7 / 8, &start, prior, before.0);

    // Adam. Step sizes are in centipawns.
    let mut w = start.clone();
    let mut gradient = vec![[0.0; 2]; COUNT];
    let (mut m, mut v) = (vec![[0.0; 2]; COUNT], vec![[0.0; 2]; COUNT]);
    let mut best = (before.1, start.clone(), 0);
    for epoch in 1..=epochs {
        loss(&data.training, &w, scale, Some(&mut gradient));
        let step = rate * (1.0 - 0.7 * epoch as f64 / epochs as f64);
        for i in 0..COUNT {
            for k in 0..2 {
                let g = gradient[i][k] + 2.0 * pull[i][k] * (w[i][k] - start[i][k]);
                m[i][k] = 0.9 * m[i][k] + 0.1 * g;
                v[i][k] = 0.999 * v[i][k] + 0.001 * g * g;
                let mh = m[i][k] / (1.0 - 0.9f64.powi(epoch as i32));
                let vh = v[i][k] / (1.0 - 0.999f64.powi(epoch as i32));
                w[i][k] -= step * mh / (vh.sqrt() + 1e-12);
            }
        }
        if epoch % 20 == 0 || epoch == epochs {
            // Judge what would actually be used: whole numbers.
            let r = to_vector(&rounded(&w));
            let check = loss(&data.validation, &r, scale, None);
            println!(
                "epoch {epoch:>4}  training {:.6}  validation {check:.6}",
                loss(&data.training, &w, scale, None)
            );
            if check < best.0 {
                best = (check, r, epoch);
            } else if epoch > best.2 + 120 {
                println!("no more progress on held-out games");
                break;
            }
        }
    }
    let gain = 100.0 * (before.1 - best.0) / before.1;
    println!(
        "\nbest at epoch {}: validation error {:.6}, {gain:.2}% lower",
        best.2, best.0
    );
    if best.2 == 0 {
        println!("The current weights could not be improved.");
        return Ok(1);
    }

    let mut occurrences = vec![0u64; COUNT];
    for s in &data.training {
        for &(i, _) in &s.counts {
            occurrences[i as usize] += 1;
        }
    }
    let tuned = rounded(&best.1);
    println!(
        "\n{:<20} {:>14} {:>14} {:>10}",
        "weight", "before", "after", "positions"
    );
    for i in 0..COUNT {
        let (a, b) = (weights::DEFAULT.as_slice()[i], tuned.as_slice()[i]);
        if a != b {
            let show = |s: S| format!("{}, {}", s.mg, s.eg);
            println!(
                "{:<20} {:>14} {:>14} {:>10}",
                weights::name(i),
                show(a),
                show(b),
                occurrences[i]
            );
        }
    }
    let never: Vec<String> = (0..COUNT)
        .filter(|&i| occurrences[i] == 0 && weights::DEFAULT.as_slice()[i] != S::default())
        .map(weights::name)
        .collect();
    if !never.is_empty() {
        println!("\nnot covered by the data, unchanged: {}", never.join(", "));
    }
    println!("\nEndings in which not the whole lead counts, or a lone king is hunted:");
    println!("   share  border  hunt   games  positions  predicted   actual");
    let after = to_vector(&tuned);
    endings(&data.training, &after, scale)
        .iter()
        .for_each(|l| println!("{l}"));

    if let Some(path) = apply {
        let source =
            std::fs::read_to_string(&path).map_err(|e| format!("cannot read {path}: {e}"))?;
        if rewrite(&source, &weights::DEFAULT)? != source {
            return Err(format!(
                "{path} has other weights than the engine that this lab was built with; \
                 build the lab again, or else the changes would be lost"
            ));
        }
        std::fs::write(&path, rewrite(&source, &tuned)?)
            .map_err(|e| format!("cannot write {path}: {e}"))?;
        println!("\nNew weights written to {path}. Now test them: lab sprt --base HEAD");
    } else {
        println!("\nUse --apply crates/limitless/src/eval/weights.rs to put them into the source.");
    }
    Ok(0)
}

/// Replaces the numbers in the weights table and nothing else.
fn rewrite(source: &str, w: &Weights) -> Result<String, String> {
    let mut out = String::with_capacity(source.len());
    let start = source
        .find("\nweights! {")
        .ok_or("cannot find the weights table")?;
    let (head, mut rest) = source.split_at(start);
    out.push_str(head);
    let mut values = w.as_slice().iter();
    for &(field, len) in weights::FIELDS {
        let marker = format!("{field}[{len}]");
        let at = rest
            .find(&marker)
            .ok_or_else(|| format!("cannot find {marker}"))?
            + marker.len();
        out.push_str(&rest[..at]);
        rest = &rest[at..];
        for _ in 0..len {
            let open = rest
                .find("s(")
                .ok_or_else(|| format!("too few values for {field}"))?;
            let close = open + rest[open..].find(')').ok_or("unbalanced parenthesis")?;
            let v = values.next().expect("as many values as fields demand");
            out.push_str(&rest[..open]);
            out.push_str(&format!("s({}, {})", v.mg, v.eg));
            rest = &rest[close + 1..];
        }
    }
    out.push_str(rest);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_source_can_be_rewritten() {
        let source = include_str!("../../limitless/src/eval/weights.rs");
        // Writing the same numbers changes nothing.
        assert_eq!(rewrite(source, &weights::DEFAULT).unwrap(), source);
        let mut w = weights::DEFAULT;
        w.tempo[0] = S { mg: 123, eg: -45 };
        w.passed[7] = S { mg: -7, eg: 99 };
        let changed = rewrite(source, &w).unwrap();
        assert!(changed.contains("tempo[1] = [s(123, -45)]"));
        assert_eq!(changed.lines().count(), source.lines().count());
        let different = changed
            .lines()
            .zip(source.lines())
            .filter(|(a, b)| a != b)
            .count();
        assert_eq!(different, 2);
    }

    /// The gradient must be the derivative of the loss.
    #[test]
    fn gradient_matches_finite_differences() {
        let mut rng = Rng::new(8);
        let samples: Vec<Sample> = (0..200)
            .map(|_| Sample {
                scale: 1.0,
                counts: (0..12)
                    .map(|_| (rng.below(COUNT as u64) as u16, rng.below(7) as i16 - 3))
                    .collect(),
                phase: rng.unit() as f32,
                fixed: rng.below(100) as f32 - 50.0,
                target: rng.unit() as f32,
                weight: 0.5 + rng.unit() as f32,
                game: 0,
                result: 0.5,
                border: false,
            })
            .collect();
        let w = to_vector(&weights::DEFAULT);
        let mut g = vec![[0.0; 2]; COUNT];
        loss(&samples, &w, 500.0, Some(&mut g));
        for i in (0..COUNT).step_by(5) {
            for k in 0..2 {
                let at = |d: f64| {
                    let mut x = w.clone();
                    x[i][k] += d;
                    loss(&samples, &x, 500.0, None)
                };
                let numeric = (at(0.01) - at(-0.01)) / 0.02;
                assert!(
                    (numeric - g[i][k]).abs() < 1e-9,
                    "{i} {k}: {numeric} {}",
                    g[i][k]
                );
            }
        }
    }
}
