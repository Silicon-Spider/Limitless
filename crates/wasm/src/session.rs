//! What the exported functions do, in safe Rust: text in, text out.

use limitless::bench;
use limitless::icn::write_move;
use limitless::movegen::Breadth;
use limitless::piece::Color;
use limitless::position::{Move, Position};
use limitless::protocol::{info_line, parse_limits};
use limitless::rng::Rng;
use limitless::search::{Engine, INFINITE, Limits, MATE, MATE_BOUND, Options, Report, Verdict};
use limitless::time::Instant;
use limitless::variants;
use std::time::Duration;

/// Level at which nothing holds the engine back.
const FULL_STRENGTH: u32 = 3;

/// How the levels below [`FULL_STRENGTH`] are held back.
///
/// A search with few nodes sees less, but it still sees every simple tactic, and
/// it answers the same moves in the same way, game after game. So the move it
/// finds competes with a few others drawn at random, and any of them that is
/// about as good may be played instead. The result has no plan and misses what
/// takes some thought, but it does not throw pieces away.
struct Handicap {
    /// Nodes for finding the best move.
    nodes: u64,
    /// Number of moves drawn at random.
    draws: usize,
    /// Depth at which the moves are compared, not counting the move itself.
    depth: i32,
    /// Centipawns by which the move played may be worse than the best one.
    tolerance: i32,
}

const HANDICAPS: [Handicap; FULL_STRENGTH as usize - 1] = [
    Handicap {
        nodes: 400,
        draws: 10,
        depth: 1,
        tolerance: 120,
    },
    Handicap {
        nodes: 6000,
        draws: 5,
        depth: 2,
        tolerance: 40,
    },
];

/// Nodes that comparing one move may take. In ordinary games it never takes more
/// than about two thousand. But where many pieces attack each other, there are so
/// many series of captures that even a search of depth 1 does not come to an end.
const COMPARISON_NODES: u64 = 10_000;

/// Memory for everything but the hash table, generously estimated.
const OTHER_MEMORY_MB: usize = 32;

/// An engine and the position it is looking at.
pub struct Session {
    engine: Engine,
    pos: Position,
    rng: Rng,
}

impl Session {
    /// Starts with the first variant on the board. Returns `None` if there is
    /// not enough memory. The seed decides how the lower levels draw lots.
    pub fn new(hash_mb: usize, seed: u64) -> Option<Session> {
        let hash_mb = hash_mb.clamp(1, 1024);
        // Running out of memory is fatal in the middle of things, so make sure
        // beforehand. The compiler must not notice that nobody uses the result.
        let mut probe = Vec::<u8>::new();
        probe
            .try_reserve_exact((hash_mb + OTHER_MEMORY_MB) << 20)
            .ok()?;
        drop(std::hint::black_box(probe));

        let start = variants::all()[0].setup();
        Some(Session {
            engine: Engine::new(Options {
                hash_mb,
                // The caller knows best how much time gets lost on the way.
                overhead: Duration::ZERO,
                ..Options::default()
            }),
            pos: Position::new(&start).expect("the first variant is valid"),
            rng: Rng::new(seed),
        })
    }

    /// Forgets everything learned in earlier games.
    pub fn new_game(&mut self) {
        self.engine.new_game();
    }

    /// Takes over a position or game in ICN. Returns how the game has ended, for
    /// example `1-0 Checkmate`, or nothing if it goes on. After an error the
    /// position is the same as before.
    pub fn position(&mut self, text: &str) -> Result<String, String> {
        let mut pos = Position::from_icn(text)?;
        let ending = pos.outcome().map(|o| {
            let reason = o.reason.termination(pos.rules.move_rule);
            format!("{} {reason}", o.result())
        });
        self.pos = pos;
        Ok(ending.unwrap_or_default())
    }

    /// The legal moves the engine takes into consideration, separated by spaces.
    /// There may be infinitely many others, but there is always one if any
    /// exist.
    pub fn moves(&mut self) -> String {
        let moves = self.pos.legal_candidates(Breadth::Root);
        let texts: Vec<String> = moves.iter().map(|&mv| write_move(&self.pos, mv)).collect();
        texts.join(" ")
    }

    /// Searches the position. The text consists of the words that follow `go` in
    /// the text protocol, and optionally `level` with a number from 1 to 3. The
    /// answer is what the text protocol prints at the end of a search: an `info`
    /// line and a `bestmove` line.
    pub fn search(&mut self, text: &str) -> Result<String, String> {
        let (limits, level) = parse_request(text, self.pos.turn())?;
        let verdict = match HANDICAPS.get(level as usize - 1) {
            Some(handicap) => self.search_with(handicap, &limits),
            None => self.engine.search(&self.pos, &limits, |_| {}),
        };
        let best = match verdict.best {
            Some(mv) => write_move(&self.pos, mv),
            None => "(none)".into(),
        };
        Ok(format!("{}\nbestmove {best}", info_line(&verdict.report)))
    }

    fn search_with(&mut self, handicap: &Handicap, limits: &Limits) -> Verdict {
        let start = Instant::now();
        let limits = Limits {
            nodes: Some(limits.nodes.unwrap_or(u64::MAX).min(handicap.nodes)),
            ..*limits
        };
        let verdict = self.engine.search(&self.pos, &limits, |_| {});
        let Some(best) = verdict.best else {
            return verdict; // there is no move
        };
        if verdict.report.mate_in().is_some() {
            return verdict;
        }
        // Comparing takes milliseconds, which only matters to those who have
        // hardly any left.
        let patience = match (limits.move_time, limits.clock) {
            (Some(time), _) => time,
            (None, Some(clock)) => clock.remaining / 50,
            _ => Duration::MAX,
        };
        let left = || patience.saturating_sub(start.elapsed());

        let mut moves = self.pos.legal_candidates(Breadth::Root);
        self.rng.shuffle(&mut moves);
        let first = self.outlook(best, handicap.depth, left());
        if first.score == -INFINITE {
            return verdict; // there is nothing to compare the others with
        }
        let enough = first.score - handicap.tolerance;
        let mut nodes = verdict.report.nodes + first.nodes;
        let mut choices = vec![(best, first)];
        for mv in moves.into_iter().take(handicap.draws) {
            if left().is_zero() {
                break;
            }
            let report = self.outlook(mv, handicap.depth, left());
            nodes += report.nodes;
            if mv != best && report.score >= enough {
                choices.push((mv, report));
            }
        }
        let i = self.rng.below(choices.len() as u64) as usize;
        let (mv, report) = choices.swap_remove(i);
        Verdict {
            best: Some(mv),
            report: Report {
                nodes,
                time: start.elapsed(),
                ..report
            },
        }
    }

    /// What a search of the position after `mv` has to say about that move. The
    /// score is `-INFINITE` if it could not find out anything within `time`.
    fn outlook(&mut self, mv: Move, depth: i32, time: Duration) -> Report {
        let mut next = self.pos.clone();
        next.play(mv);
        let limits = Limits {
            depth: Some(depth),
            nodes: Some(COMPARISON_NODES),
            move_time: Some(time),
            ..Limits::default()
        };
        let mut report = self.engine.search(&next, &limits, |_| {}).report;
        report.score = match next.outcome() {
            Some(o) if o.winner == Some(self.pos.turn()) => MATE - 1,
            Some(_) => 0,
            None if report.depth == 0 => -INFINITE,
            // One ply more to the mate, if there is one.
            None if report.score > MATE_BOUND => 1 - report.score,
            None if report.score < -MATE_BOUND => -1 - report.score,
            None => -report.score,
        };
        report.depth += 1;
        report.seldepth += 1;
        report.pv.insert(0, write_move(&self.pos, mv));
        report
    }
}

/// Splits a search request into limits and strength level.
fn parse_request(text: &str, turn: Color) -> Result<(Limits, u32), String> {
    let mut level = FULL_STRENGTH;
    let mut words: Vec<&str> = text.split_whitespace().collect();
    if let Some(i) = words.iter().position(|&w| w == "level") {
        level = words
            .get(i + 1)
            .and_then(|w| w.parse().ok())
            .filter(|l| (1..=FULL_STRENGTH).contains(l))
            .ok_or_else(|| format!("level must be a number from 1 to {FULL_STRENGTH}"))?;
        words.drain(i..i + 2);
    }
    let limits = parse_limits(&words.join(" "), turn)?;
    if limits.depth.is_none()
        && limits.nodes.is_none()
        && limits.move_time.is_none()
        && limits.clock.is_none()
    {
        return Err("a search needs a limit, because nothing else can end it".into());
    }
    Ok((limits, level))
}

/// Runs the benchmark of the engine and returns what the command line would
/// print.
pub fn benchmark(depth: i32) -> String {
    let mut out = String::new();
    let result = bench::run(depth.clamp(1, 30), |v| {
        out.push_str(&format!("{:<20} {:>10}\n", v.code, v.nodes));
    });
    out + &format!("{} nodes {} nps", result.nodes(), result.nps())
}

#[cfg(test)]
mod tests {
    use super::*;
    use limitless::geometry::COORD_LIMIT;
    use std::collections::HashSet;

    const CLASSICAL: &str = "[Variant \"Classical\"] ";

    fn session(seed: u64) -> Session {
        Session::new(1, seed).expect("enough memory")
    }

    /// Sets up a position and returns the move the engine plays.
    fn best(session: &mut Session, icn: &str, limits: &str) -> String {
        session.position(icn).unwrap();
        let answer = session.search(limits).unwrap();
        answer.rsplit_once(' ').unwrap().1.to_string()
    }

    #[test]
    fn positions_endings_and_moves() {
        let mut s = session(1);
        assert_eq!(s.position(CLASSICAL).unwrap(), "");
        assert_eq!(s.moves().split(' ').count(), s.moves().matches('>').count());
        assert!(s.moves().split(' ').any(|m| m == "5,2>5,4"));

        // A position that makes no sense changes nothing.
        let before = s.moves();
        for bad in ["", "K0,0|k9,9 0,0>0,5", "K0,0|zz9,9", "3Q1,1"] {
            assert!(s.position(bad).is_err(), "{bad:?}");
        }
        assert_eq!(s.moves(), before);

        let mate = "b 1,8,1,8 K5,6|Q5,7|k5,8";
        assert_eq!(s.position(mate).unwrap(), "1-0 Checkmate");
        assert_eq!(s.moves(), "");
        let answer = s.search("depth 3").unwrap();
        assert!(answer.ends_with("\nbestmove (none)"), "{answer}");
        let rule = "w 7/7 K0,0|R1,1|k9,9|p9,8";
        assert_eq!(s.position(rule).unwrap(), "1/2-1/2 3.5-move rule");
        assert_ne!(s.moves(), "");
    }

    #[test]
    fn answers_are_those_of_the_text_protocol() {
        let mut s = session(1);
        s.position(CLASSICAL).unwrap();
        for level in 1..=3 {
            let answer = s.search(&format!("depth 4 level {level}")).unwrap();
            let (info, best) = answer.split_once('\n').unwrap();
            let pv = info.split_once(" pv ").unwrap().1;
            let first = pv.split(' ').next().unwrap();
            assert!(info.starts_with("info depth "), "{answer}");
            assert_eq!(best, format!("bestmove {first}"));
        }
    }

    #[test]
    fn a_search_needs_limits_that_make_sense() {
        let mut s = session(1);
        for bad in [
            "",
            "infinite",
            "level 2",
            "depth",
            "depth x",
            "depth 3 level",
            "depth 3 level 0",
            "depth 3 level 4",
            "deep 3",
            // The clock of the side that is not to move says nothing.
            "btime 1000",
        ] {
            assert!(s.search(bad).is_err(), "{bad:?}");
        }
        for good in [
            "depth 1",
            "nodes 1",
            "movetime 1",
            "wtime 1",
            "level 1 wtime 1",
        ] {
            assert!(s.search(good).is_ok(), "{good:?}");
        }
    }

    #[test]
    fn lower_levels_vary_their_play_but_do_not_blunder() {
        let different = |level: u32| {
            let moves = |seed| {
                let limits = format!("nodes 10000 level {level}");
                best(&mut session(seed), CLASSICAL, &limits)
            };
            (0..12).map(moves).collect::<HashSet<_>>().len()
        };
        let counts = [different(1), different(2), different(3)];
        assert!(counts[0] >= 4 && counts[1] >= 2, "{counts:?}");
        assert_eq!(counts[2], 1);

        for seed in 0..12 {
            let mut s = session(seed);
            for level in 1..=2 {
                let limits = format!("nodes 10000 level {level}");
                // A queen for nothing.
                let gift = "w (8|1) K5,1|R1,1|P5,2|P6,2|k5,8|q1,6|p5,7|p6,7";
                assert_eq!(best(&mut s, gift, &limits), "1,1>1,6");
                // Black is about to deliver mate on the back rank.
                let danger = "w (8|1) 1,8,1,8 K7,1|P6,2|P7,2|P8,2|Q1,3|k7,8|r4,8|p7,7";
                let reply = best(&mut s, danger, &limits);
                s.position(&format!("{danger} {reply}")).unwrap();
                let threat = s.search("depth 3").unwrap();
                assert!(!threat.contains("score mate 1 "), "{reply}: {threat}");
            }
        }
    }

    /// Mates have to be counted from the move that is played.
    #[test]
    fn lower_levels_report_mates_correctly() {
        let mut s = session(1);
        s.position("w 1,8,1,8 K2,6|R8,1|k1,8").unwrap();
        for (mv, mate) in [("8,1>8,8", 1), ("8,1>8,2", 2)] {
            let mv = limitless::icn::parse_move(mv)
                .and_then(|m| s.pos.find_move(m))
                .unwrap();
            let report = s.outlook(mv, 4, Duration::MAX);
            assert_eq!(report.mate_in(), Some(mate));
        }
    }

    /// Sixteen queens that all attack each other. Even a search of depth 1 would
    /// try captures for ages.
    #[test]
    fn lower_levels_do_not_get_lost_in_a_thicket() {
        let queens = (0..16).map(|i| {
            let (x, y) = (i % 4, i / 4);
            let code = if (x + y) % 2 == 0 { 'Q' } else { 'q' };
            format!("|{code}{x},{y}")
        });
        let icn = format!("w K30,-20|k-37,20{}", queens.collect::<String>());
        let mut s = session(1);
        for limits in ["movetime 100", "depth 3"] {
            for level in 1..=2 {
                let start = Instant::now();
                let reply = best(&mut s, &icn, &format!("{limits} level {level}"));
                assert!(
                    start.elapsed() < Duration::from_secs(20),
                    "{limits} {level}"
                );
                s.position(&format!("{icn} {reply}")).unwrap();
            }
        }
    }

    /// In test builds, arithmetic that overflows is an error.
    #[test]
    fn nothing_overflows_at_the_ends_of_the_board() {
        let far = COORD_LIMIT;
        let mut s = session(1);
        for corner in [(1, 1), (1, -1), (-1, 1), (-1, -1)] {
            let (x, y) = (corner.0 * far, corner.1 * far);
            let icn = format!(
                "w (8|1) K0,0|N1,2|P2,1|k9,9|p8,8|Q{x},{y}|q{},{}|NR{x},{}|nr{},{y}|\
                 AM{},{}|r{x},1|HU{},{y}|b{},{}",
                -x,
                -y,
                -y,
                -x,
                x - corner.0,
                -y + corner.1,
                x - corner.0 * 101,
                -x + corner.0 * 7,
                y - corner.1 * 7,
            );
            assert_eq!(s.position(&icn).unwrap(), "", "{icn}");
            for level in 1..=3 {
                let reply = best(&mut s, &icn, &format!("nodes 20000 level {level}"));
                s.position(&format!("{icn} {reply}")).unwrap();
            }
        }
    }

    #[test]
    fn the_benchmark_is_that_of_the_engine() {
        let result = bench::run(2, |_| {});
        let text = benchmark(2);
        assert_eq!(text.lines().count(), variants::all().len() + 1);
        let total = text.lines().last().unwrap();
        assert!(total.starts_with(&format!("{} nodes ", result.nodes())));
    }

    /// Plays matches between the levels. This is no test but the measurement
    /// behind the numbers in [`HANDICAPS`]:
    ///
    /// ```text
    /// cargo test --release -p limitless-wasm -- --ignored --nocapture
    /// ```
    #[test]
    #[ignore = "takes minutes and proves nothing"]
    fn strength_of_the_levels() {
        /// Score of the first player in a pair of games from the start of a
        /// variant, out of 2.
        fn pair(icn: &str, limits: [&str; 2], seed: u64) -> f64 {
            let mut score = 0.0;
            for white in [0, 1] {
                let mut players = [session(seed), session(seed + 1000)];
                let mut game = format!("{icn} ");
                // Games that take too long are draws.
                let mut result = String::new();
                for ply in white..white + 300 {
                    result = players[ply % 2].position(&game).unwrap();
                    if !result.is_empty() {
                        break;
                    }
                    let mv = best(&mut players[ply % 2], &game, limits[ply % 2]);
                    game.push_str(&format!("{mv}|"));
                }
                score += match result.split(' ').next() {
                    Some("1-0") => [1.0, 0.0][white],
                    Some("0-1") => [0.0, 1.0][white],
                    _ => 0.5,
                };
            }
            score
        }
        let levels = [
            "nodes 100000 level 1",
            "nodes 100000 level 2",
            "nodes 50000",
        ];
        for (strong, weak) in [(1, 0), (2, 1)] {
            let codes = ["Classical", "Core", "CoaIP", "Space_Classic"];
            let games: Vec<f64> = std::thread::scope(|scope| {
                let threads: Vec<_> = codes
                    .iter()
                    .map(|code| {
                        let icn = variants::find(code).unwrap().icn;
                        let limits = [levels[strong], levels[weak]];
                        scope.spawn(move || (0..5).map(|i| pair(icn, limits, i)).sum::<f64>())
                    })
                    .collect();
                threads.into_iter().map(|t| t.join().unwrap()).collect()
            });
            println!(
                "level {} scores {} out of 40 against level {} ({codes:?}: {games:?})",
                strong + 1,
                games.iter().sum::<f64>(),
                weak + 1
            );
        }
    }
}
