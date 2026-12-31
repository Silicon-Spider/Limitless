//! Search: finding the best move.
//!
//! [`Engine`] is what the outside world uses. It owns the transposition table
//! and one [`Worker`] per thread, and runs iterative deepening on all of them at
//! once. The threads cooperate only through the shared table.

pub mod clock;
pub mod history;
mod node;
pub mod params;
mod picker;

use crate::eval::Evaluator;
use crate::icn::write_move;
use crate::movegen::Breadth;
use crate::position::{Move, Position};
use crate::time::Instant;
use crate::tt::Table;
use clock::{Budget, Clock, Progress};
use history::Histories;
use node::{Frame, PAD, Search};
use params::sp;
use picker::{Picker, Purpose};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::time::Duration;

/// Longest line the search looks at.
pub const MAX_PLY: usize = 120;
/// Score of having won. A mate in n plies scores `MATE - n`.
pub const MATE: i32 = 32_000;
/// Larger than any score.
pub const INFINITE: i32 = 32_001;
/// Scores beyond this are mates.
pub const MATE_BOUND: i32 = MATE - 1000;
pub const DRAW: i32 = 0;

/// When to stop.
#[derive(Clone, Copy, Debug, Default)]
pub struct Limits {
    pub depth: Option<i32>,
    pub nodes: Option<u64>,
    pub move_time: Option<Duration>,
    pub clock: Option<Clock>,
}

impl Limits {
    /// Whether nothing but a request from outside ends the search.
    pub fn is_endless(&self) -> bool {
        self.depth.is_none()
            && self.nodes.is_none()
            && self.move_time.is_none()
            && self.clock.is_none()
    }
}

/// State of the search after an iteration.
#[derive(Clone, Debug)]
pub struct Report {
    pub depth: i32,
    pub seldepth: usize,
    /// Centipawns, or a mate score, for the side to move.
    pub score: i32,
    pub nodes: u64,
    pub time: Duration,
    /// Fill of the transposition table in permille.
    pub fill: usize,
    /// Best line, as move texts.
    pub pv: Vec<String>,
}

impl Report {
    /// Moves (not plies) until mate, negative if being mated.
    pub fn mate_in(&self) -> Option<i32> {
        mate_in(self.score)
    }
}

/// Converts a mate score to moves until mate, negative if being mated.
pub fn mate_in(score: i32) -> Option<i32> {
    match score {
        s if s > MATE_BOUND => Some((MATE - s + 1) / 2),
        s if s < -MATE_BOUND => Some(-(MATE + s) / 2),
        _ => None,
    }
}

/// Final result of a search. `best` is `None` if there is no legal move.
#[derive(Clone, Debug)]
pub struct Verdict {
    pub best: Option<Move>,
    pub report: Report,
}

#[derive(Clone, Debug)]
struct RootMove {
    mv: Move,
    score: i32,
    nodes: u64,
    /// Searched in the current window.
    done: bool,
    pv: Vec<Move>,
}

/// Best result of a finished iteration.
#[derive(Clone, Debug, Default)]
struct Finished {
    depth: i32,
    score: i32,
    pv: Vec<Move>,
}

/// Everything that belongs to one thread.
struct Worker {
    id: usize,
    pos: Position,
    eval: Evaluator,
    history: Histories,
    frames: Vec<Frame>,
    root_moves: Vec<RootMove>,
    root_depth: i32,
    seldepth: usize,
    nodes: u64,
    /// Node count at which to look at the clock again.
    next_poll: u64,
    /// Nodes between two looks at the clock. A node takes longer the more pieces
    /// there are.
    poll_interval: u64,
    published: u64,
    /// Time of the last look.
    looked: Duration,
    stopped: bool,
    /// Null moves are off above this ply, during verification searches.
    null_allowed_from: usize,
    /// Best line of the previous iteration.
    main_line: Vec<Move>,
    /// Products of logarithms for late move reductions.
    log: [i32; 256],
    /// The board is small, so that all moves are worth a look but there are
    /// few of them.
    small_board: bool,
    finished: Finished,
}

impl Worker {
    fn new(id: usize) -> Worker {
        let start = crate::variants::all()[0].setup();
        Worker {
            id,
            pos: Position::new(&start).expect("the first variant is valid"),
            eval: Evaluator::new(),
            history: Histories::new(),
            frames: vec![Frame::default(); MAX_PLY + PAD + 4],
            root_moves: Vec::new(),
            root_depth: 0,
            seldepth: 0,
            nodes: 0,
            next_poll: 0,
            poll_interval: 1024,
            published: 0,
            looked: Duration::ZERO,
            stopped: false,
            null_allowed_from: 0,
            main_line: Vec::new(),
            log: std::array::from_fn(|i| ((i.max(1) as f64).ln() * 256.0) as i32),
            small_board: false,
            finished: Finished::default(),
        }
    }

    /// Reduction in 1/1024 ply for the n-th move at some depth.
    #[inline(always)]
    fn reduction(&self, depth: i32, count: i32) -> i32 {
        let product =
            self.log[depth.clamp(1, 255) as usize] * self.log[count.clamp(1, 255) as usize] / 256;
        sp::lmr_base() + product * sp::lmr_slope() / 256
    }

    /// Number of quiet moves to try before giving up on the rest.
    #[inline(always)]
    fn quiet_limit(&self, depth: i32, improving: bool) -> i32 {
        let mut n = sp::lmp_base() * 100 + depth * depth * sp::lmp_scale();
        if !improving {
            n /= 2;
        }
        if self.small_board {
            n = n * 6 / 10;
        }
        n / 100 + 1
    }

    /// Prepares for a search from `pos`.
    fn start(&mut self, pos: &Position) {
        self.pos.clone_from(pos);
        self.history.prepare(&pos.setup());
        self.history.age();
        for f in &mut self.frames {
            *f = Frame::default();
        }
        // The moves of the game count, too. The root adds its own check, so take
        // that one off.
        let (us, them) = (pos.turn(), pos.turn().other());
        self.frames[PAD - 2].check_run = pos.check_run(us).saturating_sub(1);
        self.frames[PAD - 1].check_run = pos.check_run(them);
        self.nodes = 0;
        self.next_poll = 0;
        self.poll_interval = (1024 / (1 + pos.on_board().count() as u64 / 100)).max(16);
        self.looked = Duration::ZERO;
        self.published = 0;
        self.stopped = false;
        self.null_allowed_from = 0;
        self.main_line.clear();
        self.finished = Finished::default();
        let b = &pos.rules.border;
        self.small_board = b.right - b.left <= 32 && b.top - b.bottom <= 32;

        // Root moves in the order the picker would try them.
        let info = self.pos.check_info();
        let forced = info.in_check() && self.pos.rules.must_avoid_check(self.pos.turn());
        let purpose = if forced {
            Purpose::Evade
        } else {
            Purpose::Main
        };
        let mut picker = Picker::new(
            purpose,
            Move::NULL,
            [Move::NULL; 2],
            Default::default(),
            Breadth::Root,
            Default::default(),
        );
        self.root_moves.clear();
        while let Some(p) = picker.next(&self.pos, &self.history, &info) {
            if self.pos.is_legal(p.mv, &info) {
                self.root_moves.push(RootMove {
                    mv: p.mv,
                    score: -INFINITE,
                    nodes: 0,
                    done: false,
                    pv: vec![p.mv],
                });
            }
        }
        if self.root_moves.is_empty() {
            // Perhaps there is a move so far-fetched that it was not generated.
            let last_resort = self.pos.legal_candidates(Breadth::Root);
            self.root_moves
                .extend(last_resort.into_iter().map(|mv| RootMove {
                    mv,
                    score: -INFINITE,
                    nodes: 0,
                    done: false,
                    pv: vec![mv],
                }));
        }
    }

    /// One iteration with a window around the expected score.
    fn aspire(&mut self, ctx: &Shared, depth: i32) {
        let guess = self.finished.score;
        let mut delta = sp::window() + guess.abs().min(3000) / 24;
        let (mut alpha, mut beta) = (-INFINITE, INFINITE);
        if depth >= 4 && guess.abs() < MATE_BOUND {
            alpha = (guess - delta).max(-INFINITE);
            beta = (guess + delta).min(INFINITE);
        }
        let mut lowered = 0;
        loop {
            self.frames[PAD].on_main_line = !self.main_line.is_empty();
            self.root_moves.iter_mut().for_each(|r| r.done = false);
            let mut search = Search { w: self, ctx };
            let score =
                search.search::<true, true>(alpha, beta, (depth - lowered).max(1), 0, false);
            if self.stopped {
                return;
            }
            self.promote_best();
            if score <= alpha {
                beta = (alpha + beta) / 2;
                alpha = (score - delta).max(-INFINITE);
                lowered = 0;
            } else if score >= beta {
                beta = (score + delta).min(INFINITE);
                lowered = (lowered + 1).min(3);
            } else {
                return;
            }
            delta += delta * sp::window_growth() / 100;
            if delta > 1500 {
                (alpha, beta) = (-INFINITE, INFINITE);
            }
        }
    }

    /// Moves the best root move to the front. The others keep their order,
    /// because all that is known about them is that they are not better.
    fn promote_best(&mut self) {
        let best = (0..self.root_moves.len())
            .rev()
            .max_by_key(|&i| self.root_moves[i].score);
        if let Some(i) = best {
            self.root_moves[..=i].rotate_right(1);
        }
    }

    /// Makes the best of an iteration that was cut short. It counts if it has found
    /// something better than its first move, or at least something new about it. If
    /// it was the very first one, there is nothing else to go by.
    fn salvage(&mut self) {
        self.promote_best();
        let first = &self.root_moves[0];
        if first.score == -INFINITE {
            return; // not even one move was finished
        }
        if first.score < -MATE_BOUND && self.finished.score >= -MATE_BOUND {
            // What has been the best move until now loses by force, and there was no
            // time to look at the others. None of them can be worse.
            let others = &self.root_moves[1..];
            let other = others.iter().find(|r| !r.done).or(others.first());
            if let Some(r) = other {
                self.finished.pv = vec![r.mv];
                return;
            }
        }
        self.finished.score = first.score;
        self.finished.pv = first.pv.clone();
    }

    fn iterate(&mut self, ctx: &Shared, limits: &Limits, mut on_report: impl FnMut(&Worker)) {
        let max_depth = limits
            .depth
            .unwrap_or(MAX_PLY as i32 - 8)
            .clamp(1, MAX_PLY as i32 - 8);
        let mut stability = 0;
        let mut best = Move::NULL;
        for depth in 1..=max_depth {
            self.root_depth = depth;
            self.seldepth = 0;
            for r in &mut self.root_moves {
                r.score = -INFINITE;
            }
            let previous = self.finished.clone();
            // Helpers look at slightly different depths to spread out.
            self.aspire(ctx, depth + (self.id % 2) as i32);
            if self.stopped {
                self.salvage();
                break;
            }
            let r = &self.root_moves[0];
            self.finished = Finished {
                depth,
                score: r.score,
                pv: r.pv.clone(),
            };
            // Never trade a proven mate for something vaguer.
            if previous.score > MATE_BOUND && self.finished.score < previous.score {
                self.finished = Finished {
                    depth,
                    ..previous.clone()
                };
            }
            self.main_line = self.finished.pv.clone();
            on_report(self);

            if self.id != 0 {
                continue;
            }
            stability = if self.finished.pv[0] == best {
                stability + 1
            } else {
                0
            };
            best = self.finished.pv[0];
            let score = self.finished.score;
            // A short mate will not get any shorter by thinking about it, and a
            // forced move no better.
            if ctx.budget.hard.is_some()
                && (mate_in(score).is_some_and(|m| m.abs() * 2 < depth / 2)
                    || self.root_moves.len() == 1 && depth >= 6)
            {
                break;
            }
            if ctx.budget.planned.is_some() {
                let reference = ctx.expected.unwrap_or(score);
                let progress = Progress {
                    stability,
                    drop: reference.clamp(-2000, 2000) - score.clamp(-2000, 2000),
                    effort: self.root_moves[0].nodes as f64 / self.nodes.max(1) as f64,
                };
                let nodes = ctx.nodes.load(Relaxed) + self.nodes - self.published;
                if ctx.budget.is_enough(&progress, nodes) {
                    break;
                }
            }
        }
        ctx.nodes.fetch_add(self.nodes - self.published, Relaxed);
        self.published = self.nodes;
    }

    /// Move texts of the best line.
    fn line_text(&self, root: &Position) -> Vec<String> {
        let mut pos = root.clone();
        let mut out = Vec::new();
        for &mv in &self.finished.pv {
            // The end of the line may stem from the table and be damaged.
            let Some(mv) = pos.complete(mv.id, mv.to, mv.promo) else {
                break;
            };
            let info = pos.check_info();
            if !pos.is_legal(mv, &info) {
                break;
            }
            out.push(write_move(&pos, mv));
            pos.make(mv);
        }
        out
    }
}

/// What the threads of one search have in common.
struct Shared<'a> {
    table: &'a Table,
    /// Set from outside to end the search.
    interrupt: &'a AtomicBool,
    /// Set by the search itself when a limit is reached. Kept apart from the
    /// flag above, so that one search leaves nothing behind for the next.
    over: AtomicBool,
    budget: Budget,
    node_limit: Option<u64>,
    /// Nodes of all threads, updated now and then.
    nodes: AtomicU64,
    /// Score of the previous search from the same point of view.
    expected: Option<i32>,
}

impl Shared<'_> {
    /// Looks at clock and flags; returns the node count for the next look.
    fn poll(&self, w: &mut Worker) -> u64 {
        let total = self.nodes.fetch_add(w.nodes - w.published, Relaxed) + w.nodes - w.published;
        w.published = w.nodes;
        if self.node_limit.is_some_and(|n| total >= n) || w.id == 0 && self.time_is_up(w, total) {
            self.over.store(true, Relaxed);
        }
        w.stopped = self.over.load(Relaxed) || self.interrupt.load(Relaxed);
        let left = self
            .node_limit
            .map_or(w.poll_interval, |n| n.saturating_sub(total).max(1));
        w.nodes + left.min(w.poll_interval)
    }

    /// Looks at the clock, more often if nodes turn out to take long.
    fn time_is_up(&self, w: &mut Worker, nodes: u64) -> bool {
        let Some(limit) = self.budget.hard else {
            return false;
        };
        let now = self.budget.elapsed(nodes);
        if now.saturating_sub(w.looked) > Duration::from_millis(3) {
            w.poll_interval = (w.poll_interval / 2).max(1);
        }
        w.looked = now;
        now >= limit
    }
}

#[derive(Clone, Debug)]
pub struct Options {
    pub hash_mb: usize,
    pub threads: usize,
    /// Time lost per move outside the engine's control.
    pub overhead: Duration,
    /// If not zero, all times are measured by counting nodes, so many per
    /// millisecond. This makes games with a clock repeatable and independent of how
    /// busy the machine is.
    pub nodes_per_ms: u64,
}

impl Default for Options {
    fn default() -> Options {
        Options {
            hash_mb: 32,
            threads: 1,
            overhead: Duration::from_millis(10),
            nodes_per_ms: 0,
        }
    }
}

pub struct Engine {
    options: Options,
    table: Table,
    workers: Vec<Worker>,
    interrupt: Arc<AtomicBool>,
    /// Score of the last search, to notice when things go wrong.
    last_score: Option<i32>,
}

impl Engine {
    pub fn new(options: Options) -> Engine {
        let threads = options.threads.max(1);
        Engine {
            table: Table::new(options.hash_mb),
            workers: (0..threads).map(Worker::new).collect(),
            interrupt: Arc::new(AtomicBool::new(false)),
            last_score: None,
            options,
        }
    }

    pub fn options(&self) -> &Options {
        &self.options
    }

    /// Fails, and changes nothing, if there is not enough memory.
    pub fn set_options(&mut self, options: Options) -> Result<(), String> {
        if options.hash_mb != self.options.hash_mb {
            // Give back the old table before asking for the new one.
            self.table = Table::new(1);
            match Table::try_new(options.hash_mb) {
                Ok(table) => self.table = table,
                Err(e) => {
                    self.table = Table::new(self.options.hash_mb);
                    return Err(e);
                }
            }
        }
        if options.threads != self.options.threads {
            self.workers = (0..options.threads.max(1)).map(Worker::new).collect();
        }
        self.options = options;
        Ok(())
    }

    /// Setting this flag ends the current search as soon as possible. Whoever
    /// sets it has to clear it before the next search; the engine does not touch
    /// it, because it cannot know whether a request to stop is old or new.
    pub fn stop_flag(&self) -> Arc<AtomicBool> {
        self.interrupt.clone()
    }

    /// Forgets everything learned in earlier games.
    pub fn new_game(&mut self) {
        self.table.clear();
        for w in &mut self.workers {
            w.history.clear();
            w.eval = Evaluator::new();
        }
        self.last_score = None;
    }

    /// Searches a position. `on_report` is called after every iteration.
    pub fn search(
        &mut self,
        pos: &Position,
        limits: &Limits,
        mut on_report: impl FnMut(&Report),
    ) -> Verdict {
        let start = Instant::now();
        let overhead = self.options.overhead;
        let budget = match (limits.move_time, limits.clock) {
            (Some(t), _) => Budget::fixed(start, t, overhead),
            (None, Some(c)) => Budget::from_clock(start, c, overhead),
            _ => Budget::unlimited(start),
        };
        let budget = Budget {
            nodes_per_ms: self.options.nodes_per_ms,
            ..budget
        };
        self.table.new_search();
        for w in &mut self.workers {
            w.start(pos);
        }
        let ctx = Shared {
            table: &self.table,
            interrupt: &self.interrupt,
            over: AtomicBool::new(false),
            budget,
            node_limit: limits.nodes,
            nodes: AtomicU64::new(0),
            expected: self.last_score,
        };
        let report = |w: &Worker| {
            let nodes = ctx.nodes.load(Relaxed) + w.nodes - w.published;
            Report {
                depth: w.finished.depth,
                seldepth: w.seldepth,
                score: w.finished.score,
                nodes,
                time: ctx.budget.elapsed(nodes),
                fill: ctx.table.fill_permille(),
                pv: w.line_text(pos),
            }
        };
        let (main, helpers) = self.workers.split_first_mut().expect("at least one worker");
        if main.root_moves.is_empty() {
            return Verdict {
                best: None,
                report: report(main),
            };
        }
        if helpers.is_empty() {
            main.iterate(&ctx, limits, |w| on_report(&report(w)));
        } else {
            std::thread::scope(|scope| {
                for h in helpers.iter_mut() {
                    let ctx = &ctx;
                    // Helpers never decide when to stop.
                    let limits = Limits {
                        depth: limits.depth,
                        ..Limits::default()
                    };
                    scope.spawn(move || h.iterate(ctx, &limits, |_| {}));
                }
                main.iterate(&ctx, limits, |w| on_report(&report(w)));
                ctx.over.store(true, Relaxed);
            });
        }

        // Trust the main thread, unless a helper got further and liked what it
        // saw, or found a mate.
        let mut chosen = &*main;
        for h in helpers.iter() {
            let (a, b) = (&chosen.finished, &h.finished);
            let deeper = b.depth > a.depth && b.score > a.score;
            let mates = b.depth > 0 && b.score > MATE_BOUND && b.score > a.score;
            if (deeper || mates) && !b.pv.is_empty() {
                chosen = h;
            }
        }
        let best = chosen
            .finished
            .pv
            .first()
            .copied()
            .unwrap_or(chosen.root_moves[0].mv);
        let report = report(chosen);
        self.last_score = (chosen.finished.depth > 0).then_some(chosen.finished.score);
        Verdict {
            best: Some(best),
            report,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// If the best move so far turns out to lose by force just before time runs
    /// out, any other move is better.
    #[test]
    fn a_move_that_loses_by_force_is_not_played() {
        let mut w = Worker::new(0);
        w.start(&Position::new(&crate::variants::all()[0].setup()).unwrap());
        let moves: Vec<Move> = w.root_moves.iter().map(|r| r.mv).collect();
        w.finished = Finished {
            depth: 5,
            score: 50,
            pv: vec![moves[0]],
        };
        w.root_moves[0].score = 6 - MATE;
        w.root_moves[0].done = true;
        w.root_moves[1].done = true;
        w.salvage();
        assert_eq!(w.finished.pv, [moves[2]], "the first one not looked at");
        assert_eq!(w.finished.score, 50, "nothing is known to the contrary");

        // If it is merely worse than expected, there is no reason to panic.
        w.root_moves[0].score = -120;
        w.root_moves[0].pv = vec![moves[0], moves[3]];
        w.salvage();
        assert_eq!((w.finished.score, w.finished.pv[0]), (-120, moves[0]));

        // In the very first iteration, the best of the moves examined so far counts.
        w.finished = Finished::default();
        w.root_moves[1].score = 30;
        w.root_moves[1].pv = vec![moves[1]];
        w.salvage();
        assert_eq!((w.finished.score, w.finished.pv[0]), (30, moves[1]));
        w.root_moves[..2].rotate_right(1);

        // And if the previous iteration has seen the mate already, there is no news.
        w.finished.score = 8 - MATE;
        w.root_moves[0].score = 6 - MATE;
        w.root_moves[1].score = -INFINITE;
        w.salvage();
        assert_eq!((w.finished.score, w.finished.pv[0]), (6 - MATE, moves[0]));
    }
}
