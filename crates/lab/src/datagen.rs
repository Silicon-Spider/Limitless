//! Self-play for training data.
//!
//! Matches between processes are the right tool for measuring strength but slow
//! for producing data. This plays games inside one process at a small, fixed
//! number of nodes per move, from fresh random openings, and writes them in the
//! same format as matches do. Games of ordinary test runs can be mixed in at
//! will: they come from the current engine and are free.

use crate::args::Args;
use crate::clock;
use crate::game::{CUT_OFF, Game, Pair, Ply};
use crate::json::object;
use crate::openings::{Opening, variant_set};
use crate::pool::{catch_interrupts, was_interrupted};
use limitless::icn::write_move;
use limitless::movegen::Breadth;
use limitless::piece::Color;
use limitless::position::Position;
use limitless::rng::Rng;
use limitless::search::{Engine, Limits, MATE, MATE_BOUND, Options};
use std::io::Write;
use std::path::PathBuf;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

const MAX_PLIES: usize = 400;

/// `lab datagen`
pub fn generate(mut args: Args) -> Result<i32, String> {
    let games: u64 = args.or("games", 2000)?;
    let nodes: u64 = args.or("nodes", 1500)?;
    let seed: u64 = args.or("seed", clock::now())?;
    let variants = variant_set(&args.text("variants").unwrap_or_else(|| "wide".into()))?;
    let cores = std::thread::available_parallelism().map_or(1, |n| n.get());
    let threads: usize = args.or("concurrency", cores)?.max(1);
    let out = PathBuf::from(
        args.text("out")
            .unwrap_or_else(|| format!("runs/data-{}", clock::stamp(clock::now()))),
    );
    args.finish()?;
    if out.join("pairs.jsonl").exists() {
        return Err(format!(
            "{} contains games already; choose another folder",
            out.display()
        ));
    }
    std::fs::create_dir_all(&out).map_err(|e| format!("cannot create {}: {e}", out.display()))?;
    let manifest = object([
        ("format", 1u64.into()),
        ("name", "datagen".into()),
        ("created", clock::iso(clock::now()).into()),
        ("engine", crate::builder::built_in_engine().into()),
        ("nodes", nodes.into()),
        ("seed", seed.into()),
        (
            "variants",
            variants.iter().map(|v| v.code).collect::<Vec<_>>().into(),
        ),
    ]);
    let path = out.join("pairs.jsonl");
    std::fs::write(out.join("manifest.json"), manifest.pretty())
        .map_err(|e| format!("cannot write manifest: {e}"))?;
    let file = std::fs::File::create(&path)
        .map_err(|e| format!("cannot create {}: {e}", path.display()))?;
    let log = Mutex::new(std::io::BufWriter::new(file));
    let next = AtomicU64::new(0);
    let plies = AtomicU64::new(0);
    catch_interrupts();
    let begin = Instant::now();
    std::thread::scope(|scope| {
        for _ in 0..threads {
            scope.spawn(|| {
                let mut engine = Engine::new(Options {
                    hash_mb: 8,
                    ..Options::default()
                });
                loop {
                    let index = next.fetch_add(1, Ordering::Relaxed);
                    if index >= games || was_interrupted() {
                        return;
                    }
                    let mut rng = Rng::for_index(seed, index);
                    let variant = variants[(index % variants.len() as u64) as usize];
                    engine.new_game();
                    let Some((opening, game)) = play(&mut engine, variant.code, nodes, &mut rng)
                    else {
                        continue;
                    };
                    plies.fetch_add(game.plies.len() as u64, Ordering::Relaxed);
                    let pair = Pair {
                        index,
                        opening,
                        games: vec![game],
                    };
                    let _ = writeln!(log.lock().unwrap(), "{}", pair.to_json().compact());
                    if index % 200 == 199 {
                        let t = begin.elapsed().as_secs_f64();
                        eprintln!(
                            "{} games, {:.0} positions/s",
                            index + 1,
                            plies.load(Ordering::Relaxed) as f64 / t
                        );
                    }
                }
            });
        }
    });
    log.into_inner()
        .unwrap()
        .flush()
        .map_err(|e| format!("cannot write {}: {e}", path.display()))?;
    println!(
        "{} positions in {:.0} s, written to {}",
        plies.load(Ordering::Relaxed),
        begin.elapsed().as_secs_f64(),
        out.display()
    );
    Ok(0)
}

fn play(
    engine: &mut Engine,
    variant: &'static str,
    nodes: u64,
    rng: &mut Rng,
) -> Option<(Opening, Game)> {
    let mut pos = Position::new(&limitless::variants::find(variant)?.setup()).ok()?;
    // Random moves, but no pointless wandering into the distance.
    let mut moves = Vec::new();
    for _ in 0..4 + rng.below(6) {
        let mut list = pos.legal_candidates(Breadth::Wide);
        rng.shuffle(&mut list);
        let quick = Limits {
            nodes: Some(60),
            ..Limits::default()
        };
        // The best of a few random ones, so that openings are odd, not absurd.
        let mv = list
            .into_iter()
            .take(4)
            .filter_map(|mv| {
                let mut p = pos.clone();
                p.play(mv);
                p.outcome()
                    .is_none()
                    .then(|| (engine.search(&p, &quick, |_| {}).report.score, mv))
            })
            .min_by_key(|(score, _)| *score)?
            .1;
        moves.push(write_move(&pos, mv));
        pos.play(mv);
    }
    let mut game = Game {
        white: 0,
        winner: None,
        reason: CUT_OFF.into(),
        plies: Vec::new(),
        fault: None,
    };
    let limits = Limits {
        nodes: Some(nodes),
        ..Limits::default()
    };
    let (mut winning, mut level) = (0i32, 0);
    while game.plies.len() < MAX_PLIES {
        if let Some(o) = pos.outcome() {
            game.winner = o.winner;
            game.reason = o.reason.termination(pos.rules.move_rule);
            break;
        }
        let start = Instant::now();
        let v = engine.search(&pos, &limits, |_| {});
        let mv = v.best?;
        let score = match v.report.score {
            s if s > MATE_BOUND => 30_000 - (MATE - s),
            s if s < -MATE_BOUND => -30_000 + (MATE + s),
            s => s,
        };
        let white = if pos.turn() == Color::White {
            score
        } else {
            -score
        };
        // Openings that are already decided teach nothing.
        if game.plies.is_empty() && white.abs() > 400 {
            return None;
        }
        winning = match white {
            w if w >= 1500 => winning.max(0) + 1,
            w if w <= -1500 => winning.min(0) - 1,
            _ => 0,
        };
        level = if white.abs() <= 6 { level + 1 } else { 0 };
        game.plies.push(Ply {
            text: write_move(&pos, mv),
            cp: Some(white),
            depth: v.report.depth.max(0) as u32,
            nodes: v.report.nodes,
            ms: start.elapsed().min(Duration::from_secs(60)).as_millis() as u32,
        });
        pos.play(mv);
        if winning.abs() >= 10 {
            game.winner = Some(if winning > 0 {
                Color::White
            } else {
                Color::Black
            });
            game.reason = "Material adjudication".into();
            break;
        }
        if level >= 24 && game.plies.len() > 120 {
            game.reason = "Material adjudication (draw)".into();
            break;
        }
    }
    // A game that is stopped while one side is clearly winning is not a draw.
    if game.plies.len() >= MAX_PLIES && winning.abs() >= 2 {
        game.winner = Some(if winning > 0 {
            Color::White
        } else {
            Color::Black
        });
        game.reason = "Max-ply adjudication".into();
    }
    Some((Opening { variant, moves }, game))
}
