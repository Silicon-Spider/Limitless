//! A test suite for mating a lone king.
//!
//! On a board without edges this is a skill of its own, and matches say next to
//! nothing about it: few games get that far, and those are won anyway. So it is
//! measured separately. The engine plays a number of armies against a lone king
//! from random starting positions, both sides with a fixed number of nodes per
//! move, which makes the result reproducible to the last move.
//!
//! The armies are those of the practice mode of infinitechess.org, plus some
//! easier ones on bounded boards. Whether each of them can force mate is not
//! known; compare the numbers with those of an earlier version, not with 100%.

use crate::args::Args;
use crate::json::{Json, object};
use limitless::geometry::Square;
use limitless::outcome::Reason;
use limitless::piece::{Color, Kind, Piece};
use limitless::position::{Placement, Position, Setup};
use limitless::rng::Rng;
use limitless::rules::{Border, Rules};
use limitless::search::{Engine, Limits, Options};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

/// Name of a group, size of the board (none: unbounded), armies. Bishops of the
/// first group in a list stand on one square colour, of the second on the other.
const SUITE: &[(&str, Option<i64>, &[&str])] = &[
    (
        "easy",
        None,
        &[
            "2Q", "3R", "Q+R+B", "Q+R+N", "K+2R", "Q+CH", "2CH", "3B+3B", "K+2B+2B", "3AR", "K+AM",
        ],
    ),
    (
        "medium",
        None,
        &[
            "K+Q+B", "K+Q+N", "Q+B+B", "K+N+2B+B", "K+2N+B+B", "K+R+B+B", "K+R+N+B", "K+AR+R",
        ],
    ),
    (
        "hard",
        None,
        &[
            "Q+N+B", "Q+2N", "K+R+2N", "2K+R", "K+2N+6B", "K+2AR", "K+2HA+B", "K+CH+N", "5HU",
            "K+3HA", "K+3NR",
        ],
    ),
    ("board8", Some(8), &["K+Q", "K+R", "K+B+B", "K+B+N"]),
    ("board16", Some(16), &["K+Q", "K+R"]),
    ("board22", Some(22), &["K+Q", "K+R"]),
];

struct Job {
    group: &'static str,
    board: Option<i64>,
    army: &'static str,
    start: u64,
}

/// `K+2N+B+B` as a list of pieces with the square colour they need, if any.
fn army(text: &str) -> Result<Vec<(Kind, Option<usize>)>, String> {
    let mut out = Vec::new();
    let mut bishops = 0;
    for term in text.split('+') {
        let digits = term.bytes().take_while(u8::is_ascii_digit).count();
        let count: usize = term[..digits].parse().unwrap_or(1);
        let kind =
            Kind::from_code(&term[digits..]).ok_or_else(|| format!("unknown piece in {term:?}"))?;
        let shade = (kind == Kind::Bishop).then(|| {
            bishops += 1;
            (bishops - 1) % 2
        });
        out.extend(std::iter::repeat_n((kind, shade), count));
    }
    Ok(out)
}

/// A random start: White around the origin, the king some way off on the right,
/// neither in check nor on a line with any piece.
fn start(job: &Job, distance: i64, rng: &mut Rng) -> Result<Position, String> {
    let border = match job.board {
        None => Border::NONE,
        Some(n) => Border {
            left: 1,
            right: n,
            bottom: 1,
            top: n,
        },
    };
    let rules = Rules {
        border,
        ..Rules::default()
    };
    let anywhere = |rng: &mut Rng, center: Square, reach: (i64, i64)| match job.board {
        None => center.offset(
            rng.below(2 * reach.0 as u64 + 1) as i64 - reach.0,
            rng.below(2 * reach.1 as u64 + 1) as i64 - reach.1,
        ),
        Some(n) => Square::new(
            1 + rng.below(n as u64) as i64,
            1 + rng.below(n as u64) as i64,
        ),
    };
    let army = army(job.army)?;
    for _ in 0..10_000 {
        let mut pieces: Vec<Placement> = Vec::new();
        let king = anywhere(rng, Square::new(distance, 0), (1, distance));
        pieces.push(Placement {
            piece: Piece::new(Kind::King, Color::Black),
            at: king,
            special: false,
        });
        for &(kind, shade) in &army {
            let at = loop {
                let s = anywhere(rng, Square::new(0, 0), (5, 5));
                let free = pieces.iter().all(|p| p.at != s);
                if free && shade.is_none_or(|c| s.shade() == c) {
                    break s;
                }
            };
            pieces.push(Placement {
                piece: Piece::new(kind, Color::White),
                at,
                special: false,
            });
        }
        let aligned = pieces[1..].iter().any(|p| {
            limitless::geometry::orthodox_axis_between(p.at, king).is_some()
                || p.at.chebyshev(king) <= 1
        });
        let setup = Setup {
            rules: rules.clone(),
            turn: Color::White,
            pieces,
            en_passant: None,
            clock: 0,
            fullmove: 1,
        };
        let pos = Position::new(&setup)?;
        if !aligned && !pos.in_check(Color::Black) && !pos.in_check(Color::White) {
            return Ok(pos);
        }
    }
    Err(format!("no starting position found for {}", job.army))
}

/// Number of plies to mate, or how it failed.
fn play(mut pos: Position, nodes: [u64; 2], cap: usize) -> Result<usize, String> {
    let mut engines = [0, 1].map(|_| {
        Engine::new(Options {
            hash_mb: 8,
            ..Options::default()
        })
    });
    for ply in 0..cap {
        if let Some(o) = pos.outcome() {
            return if o.reason == Reason::Checkmate && o.winner == Some(Color::White) {
                Ok(ply)
            } else {
                Err(o.reason.termination(pos.rules.move_rule))
            };
        }
        let side = pos.turn().index();
        let limits = Limits {
            nodes: Some(nodes[side]),
            ..Limits::default()
        };
        let mv = engines[side]
            .search(&pos, &limits, |_| {})
            .best
            .ok_or("no move")?;
        pos.play(mv);
    }
    Err("too long".into())
}

/// `lab mates`
pub fn run(mut args: Args) -> Result<i32, String> {
    let nodes: u64 = args.or("nodes", 10_000)?;
    let defender: u64 = args.or("defender-nodes", nodes)?;
    let starts = args.or("starts", 4u64)?.max(1);
    let distance: i64 = args.or("distance", 13)?;
    let cap: usize = args.or("max-plies", 200)?;
    let seed: u64 = args.or("seed", 1)?;
    let groups = args.text("groups");
    let out = args.text("out");
    let cores = std::thread::available_parallelism().map_or(1, |n| n.get());
    let threads: usize = args.or("concurrency", cores)?.max(1);
    args.finish()?;
    let wanted: Option<Vec<&str>> = groups.as_deref().map(|g| g.split(',').collect());
    if let Some(unknown) = wanted
        .iter()
        .flatten()
        .find(|g| !SUITE.iter().any(|s| s.0 == **g))
    {
        return Err(format!("unknown group {unknown:?}"));
    }

    let mut jobs = Vec::new();
    for &(group, board, armies) in SUITE {
        if wanted.as_ref().is_some_and(|w| !w.contains(&group)) {
            continue;
        }
        for &army in armies {
            jobs.extend((0..starts).map(|start| Job {
                group,
                board,
                army,
                start,
            }));
        }
    }
    let next = AtomicUsize::new(0);
    let results: Vec<Mutex<Option<Result<usize, String>>>> =
        jobs.iter().map(|_| Mutex::new(None)).collect();
    std::thread::scope(|scope| {
        for _ in 0..threads {
            scope.spawn(|| {
                while let Some(job) = jobs.get(next.fetch_add(1, Ordering::Relaxed)) {
                    let stream = limitless::zobrist::text(&format!("{} {}", job.group, job.army));
                    let mut rng = Rng::for_index(seed ^ stream, job.start);
                    let result = start(job, distance, &mut rng)
                        .and_then(|pos| play(pos, [nodes, defender], cap));
                    let i = jobs.iter().position(|j| std::ptr::eq(j, job)).unwrap();
                    *results[i].lock().unwrap() = Some(result);
                }
            });
        }
    });

    println!(
        "{:<9} {:<12} {:>7} {:>7}  otherwise",
        "group", "army", "mated", "plies"
    );
    let results: Vec<Result<usize, String>> = results
        .into_iter()
        .map(|r| r.into_inner().unwrap().expect("every job was done"))
        .collect();
    let (mut total, mut mated) = (0, 0);
    let mut lines = Vec::new();
    for (jobs, results) in jobs
        .chunks(starts as usize)
        .zip(results.chunks(starts as usize))
    {
        let plies: Vec<usize> = results.iter().filter_map(|r| r.clone().ok()).collect();
        let mut others: Vec<&str> = results
            .iter()
            .filter_map(|r| r.as_ref().err().map(String::as_str))
            .collect();
        others.sort_unstable();
        others.dedup();
        let mean = plies.iter().sum::<usize>() as f64 / plies.len().max(1) as f64;
        println!(
            "{:<9} {:<12} {:>7} {:>7}  {}",
            jobs[0].group,
            jobs[0].army,
            format!("{}/{}", plies.len(), jobs.len()),
            if plies.is_empty() {
                "-".into()
            } else {
                format!("{mean:.0}")
            },
            others.join(", ")
        );
        total += jobs.len();
        mated += plies.len();
        lines.push(object([
            ("group", jobs[0].group.into()),
            ("army", jobs[0].army.into()),
            ("starts", (jobs.len() as u64).into()),
            (
                "plies",
                Json::Arr(plies.iter().map(|&p| (p as u64).into()).collect()),
            ),
        ]));
    }
    println!("total {mated}/{total} at {nodes} nodes per move");
    if let Some(path) = out {
        let report = object([
            ("engine", crate::builder::built_in_engine().into()),
            ("nodes", nodes.into()),
            ("defender_nodes", defender.into()),
            ("seed", seed.into()),
            ("distance", (distance as f64).into()),
            ("max_plies", (cap as u64).into()),
            ("mated", (mated as u64).into()),
            ("total", (total as u64).into()),
            ("armies", Json::Arr(lines)),
        ]);
        std::fs::write(&path, report.pretty()).map_err(|e| format!("cannot write {path}: {e}"))?;
    }
    Ok(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn starting_positions_are_as_described() {
        for &(group, board, armies) in SUITE {
            for &text in armies {
                let job = Job {
                    group,
                    board,
                    army: text,
                    start: 0,
                };
                for i in 0..5 {
                    let mut pos = start(&job, 13, &mut Rng::for_index(3, i)).unwrap();
                    assert_eq!(pos.royals(Color::Black).len(), 1, "{text}");
                    let wanted = army(text).unwrap();
                    assert_eq!(pos.pieces(Color::White).count(), wanted.len());
                    for shade in 0..2 {
                        let there = pos
                            .pieces(Color::White)
                            .filter(|&id| {
                                pos.kind(id) == Kind::Bishop && pos.node(id).at.shade() == shade
                            })
                            .count();
                        assert_eq!(
                            there,
                            wanted.iter().filter(|w| w.1 == Some(shade)).count(),
                            "{text}"
                        );
                    }
                    assert!(pos.outcome().is_none(), "{text}: {:?}", pos.outcome());
                }
            }
        }
    }

    #[test]
    fn a_quick_mate_is_found_and_counted() {
        let job = Job {
            group: "easy",
            board: None,
            army: "K+AM",
            start: 0,
        };
        let pos = start(&job, 6, &mut Rng::for_index(1, 0)).unwrap();
        let plies = play(pos, [4000, 1000], 120).unwrap();
        assert!(plies % 2 == 1, "mate comes after a move by White");
    }
}
