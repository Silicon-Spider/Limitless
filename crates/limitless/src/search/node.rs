//! The recursive part of the search: alpha-beta over moves and captures.
//!
//! The skeleton is principal variation search with a transposition table, as in
//! any modern engine. What differs is where the effort goes. A position on the
//! open board has five to ten times as many moves as one in orthodox chess, so
//! everything that avoids searching (or even generating) late quiet moves pays
//! off much more, and the tables that remember moves are kept coarse, because
//! exact squares rarely repeat.

use super::history::{self, Context};
use super::params::sp;
use super::picker::{Pick, Picker, Purpose};
use super::{DRAW, INFINITE, MATE, MATE_BOUND, MAX_PLY, Shared, Worker};
use crate::attacks::CheckInfo;
use crate::movegen::{Breadth, MoveList};
use crate::piece::Kind;
use crate::position::Move;
use crate::tt::{Bound, Hit, NO_EVAL};
use crate::values::nominal;

/// Captures per node of the quiescence search, recaptures not included.
const FRESH_CAPTURES: i32 = 2;
/// Entries in front of the stack, so that "four plies ago" always exists.
pub(super) const PAD: usize = 4;
/// Marks a node without a static evaluation (the side to move is in check).
const NONE: i32 = -INFINITE * 2;

/// What the search keeps per ply.
#[derive(Clone)]
pub(super) struct Frame {
    buffers: (MoveList, MoveList),
    quiets: Vec<Move>,
    captures: Vec<Move>,
    pub pv: Vec<Move>,
    /// Corrected static evaluation, or [`NONE`].
    eval: i32,
    /// The move made at this ply, as context for later moves.
    context: Context,
    /// Move left out while testing whether it is the only good one.
    excluded: Move,
    killers: [Move; 2],
    /// Cutoffs among the children of this node's siblings.
    cutoffs: i32,
    /// The path so far equals the best line of the previous iteration.
    pub on_main_line: bool,
    was_null: bool,
    /// How many times in a row the side to move here has been in check when it
    /// was to move, this node included.
    pub check_run: u16,
}

impl Default for Frame {
    fn default() -> Frame {
        Frame {
            buffers: Default::default(),
            quiets: Vec::new(),
            captures: Vec::new(),
            pv: Vec::new(),
            eval: NONE,
            context: Context::default(),
            excluded: Move::NULL,
            killers: [Move::NULL; 2],
            cutoffs: 0,
            on_main_line: false,
            was_null: false,
            check_run: 0,
        }
    }
}

/// Converts between "mate in n from here" and "mate in n from the root".
fn to_table(score: i32, ply: usize) -> i32 {
    match score {
        s if s > MATE_BOUND => s + ply as i32,
        s if s < -MATE_BOUND => s - ply as i32,
        s => s,
    }
}

fn from_table(score: i32, ply: usize) -> i32 {
    match score {
        s if s > MATE_BOUND => s - ply as i32,
        s if s < -MATE_BOUND => s + ply as i32,
        s => s,
    }
}

/// One thread's search, bundled with what it shares with the others.
pub(super) struct Search<'a> {
    pub w: &'a mut Worker,
    pub ctx: &'a Shared<'a>,
}

impl Search<'_> {
    #[inline(always)]
    fn frame(&mut self, ply: usize) -> &mut Frame {
        &mut self.w.frames[ply + PAD]
    }

    fn contexts(&self, ply: usize) -> [Context; 3] {
        let f = |back: usize| self.w.frames[ply + PAD - back].context;
        [f(1), f(2), f(4)]
    }

    /// Counts a node and decides whether the search has to stop.
    #[inline(always)]
    fn poll(&mut self) -> bool {
        if self.w.stopped {
            return true;
        }
        self.w.nodes += 1;
        if self.w.nodes >= self.w.next_poll {
            self.w.next_poll = self.ctx.poll(self.w);
        }
        self.w.stopped
    }

    /// Keeps track of how long the side to move has been chased.
    #[inline(always)]
    fn count_check(&mut self, in_check: bool, ply: usize) {
        let before = self.w.frames[ply + PAD - 2].check_run;
        self.frame(ply).check_run = if in_check { before + 1 } else { 0 };
    }

    fn draw_score(&self) -> i32 {
        // A tiny variation keeps the search from regarding all drawing lines as
        // the same, which would blind it to ways out of a repetition.
        DRAW + (self.w.nodes & 2) as i32 - 1
    }

    /// Raw static evaluation; what goes into the table.
    fn raw_eval(&mut self) -> i32 {
        self.w
            .eval
            .evaluate(&self.w.pos)
            .clamp(-MATE_BOUND + 1, MATE_BOUND - 1)
    }

    /// Static evaluation as the search uses it: corrected by experience, and
    /// fading as the game drifts towards a draw by the move rule or by perpetual
    /// check.
    fn adjusted_eval(&self, raw: i32, ply: usize) -> i32 {
        let pos = &self.w.pos;
        let mut v = raw;
        // On an open board a queen can give check for ever without repeating the
        // position, so nothing but the length of the chase tells that it is one.
        let run = self.w.frames[ply + PAD - 1].check_run as i32;
        if v < 0 && run >= 3 {
            v -= v * (run * sp::perpetual()).min(90) / 100;
        }
        if let Some(limit) = pos.rules.move_rule {
            let clock = pos.state().clock.min(limit) as i64;
            v -= (v as i64 * clock / (2 * limit.max(1) as i64)) as i32;
        }
        (v + self.w.history.correction(pos)).clamp(-MATE_BOUND + 1, MATE_BOUND - 1)
    }

    /// Game-theoretical results that need no search. `Some` ends the node.
    fn terminal(&mut self, ply: usize) -> Option<i32> {
        let pos = &mut self.w.pos;
        if pos.has_just_won().is_some() {
            return Some(ply as i32 - MATE);
        }
        if pos.is_repetition(ply) {
            return Some(self.draw_score());
        }
        if pos.is_dead_draw() || pos.is_move_rule_draw() {
            // Mate comes first, even if the mating move was a capture that leaves
            // too little material, or the last one that the move rule allows.
            let mated = pos.in_check(pos.turn())
                && pos.rules.must_avoid_check(pos.turn())
                && !pos.has_ordinary_move(&pos.check_info());
            return Some(if mated {
                ply as i32 - MATE
            } else {
                self.draw_score()
            });
        }
        None
    }

    /// The table's move, if it makes sense in this position.
    fn table_move(&self, hit: Option<Hit>) -> Move {
        hit.and_then(|h| self.w.pos.unpack(h.mv))
            .and_then(|(id, to, promo)| self.w.pos.complete(id, to, promo))
            .unwrap_or(Move::NULL)
    }

    fn make(&mut self, mv: Move, ply: usize) {
        let piece = self.w.pos.node(mv.id).piece;
        let context = self.w.history.context(&self.w.pos, piece, mv.to);
        let on_main = {
            let f = &self.w.frames[ply + PAD];
            f.on_main_line && self.w.main_line.get(ply) == Some(&mv)
        };
        self.w.pos.make(mv);
        self.ctx.table.prefetch(self.w.pos.key());
        let frame = self.frame(ply);
        frame.context = context;
        frame.was_null = false;
        self.frame(ply + 1).on_main_line = on_main;
    }

    fn update_pv(&mut self, mv: Move, ply: usize) {
        let (upper, lower) = self.w.frames.split_at_mut(ply + PAD + 1);
        let (own, child) = (&mut upper[ply + PAD].pv, &lower[0].pv);
        own.clear();
        own.push(mv);
        own.extend_from_slice(child);
    }

    // -- main search ------------------------------------------------------------

    /// Score of the current position within `(alpha, beta)`, searched `depth`
    /// plies deep. `cut_node` tells whether a fail-high is expected.
    pub fn search<const PV: bool, const ROOT: bool>(
        &mut self,
        mut alpha: i32,
        mut beta: i32,
        mut depth: i32,
        ply: usize,
        cut_node: bool,
    ) -> i32 {
        debug_assert!(alpha < beta && (PV || beta - alpha == 1));
        if depth <= 0 {
            return self.quiesce::<PV>(alpha, beta, ply, 0);
        }
        self.frame(ply).pv.clear();
        if self.poll() {
            return 0;
        }
        self.w.seldepth = self.w.seldepth.max(ply);
        if !ROOT {
            if let Some(score) = self.terminal(ply) {
                return score;
            }
            if ply >= MAX_PLY {
                let raw = self.raw_eval();
                return self.adjusted_eval(raw, ply);
            }
            // Even mate on the next move cannot improve on a shorter mate that
            // has already been found.
            alpha = alpha.max(ply as i32 - MATE);
            beta = beta.min(MATE - ply as i32 - 1);
            if alpha >= beta {
                return alpha;
            }
        }

        let us = self.w.pos.turn();
        let info = self.w.pos.check_info();
        let in_check = info.in_check();
        let forced = in_check && self.w.pos.rules.must_avoid_check(us);
        self.count_check(in_check, ply);
        let excluded = self.frame(ply).excluded;
        let testing = !excluded.is_null();
        self.frame(ply + 1).killers = [Move::NULL; 2];
        self.frame(ply + 2).cutoffs = 0;

        // What is already known about this position?
        let key = self.w.pos.key();
        let hit = if testing {
            None
        } else {
            self.ctx.table.probe(key)
        };
        let table_score = hit.map_or(0, |h| from_table(h.score, ply));
        let table_move = if ROOT {
            self.w.root_moves.first().map_or(Move::NULL, |r| r.mv)
        } else {
            self.table_move(hit)
        };
        let known_pv = PV || hit.is_some_and(|h| h.pv);
        if let Some(h) = hit
            && !PV
            && h.depth >= depth
            && h.bound.cuts(table_score, beta)
            && self.w.pos.state().clock
                < self
                    .w
                    .pos
                    .rules
                    .move_rule
                    .unwrap_or(u32::MAX)
                    .saturating_sub(12)
        {
            if table_score >= beta {
                if !table_move.is_null() && !self.w.pos.is_tactical(table_move) {
                    self.reward_quiet(table_move, ply, history::bonus(depth) / 2);
                }
                if sp::table_malus() > 0 && ply > 0 {
                    self.blame_last_move(ply, depth);
                }
            }
            return table_score;
        }

        // Static evaluation.
        let mut raw = NO_EVAL;
        let mut eval = NONE;
        let mut estimate = NONE;
        if !in_check {
            raw = match hit {
                Some(h) if h.eval != NO_EVAL => h.eval,
                _ if testing => self.raw_eval(),
                _ => {
                    let raw = self.raw_eval();
                    // Remember it even if this node is cut off right away.
                    self.ctx.table.store(
                        key,
                        Hit {
                            mv: 0,
                            score: 0,
                            eval: raw,
                            depth: 0,
                            bound: Bound::None,
                            pv: known_pv,
                        },
                    );
                    raw
                }
            };
            eval = self.adjusted_eval(raw, ply);
            estimate = eval;
            // A search result is better than a guess, if it points the right way.
            if let Some(h) = hit
                && h.bound != Bound::None
                && (h.bound == Bound::Exact || (h.bound == Bound::Lower) == (table_score > eval))
            {
                estimate = table_score;
            }
        }
        self.frame(ply).eval = eval;
        let before = |f: &Frame| f.eval;
        let two_ago = before(&self.w.frames[ply + PAD - 2]);
        let earlier = if two_ago != NONE {
            two_ago
        } else {
            before(&self.w.frames[ply + PAD - 4])
        };
        let improving = !in_check && (earlier == NONE || eval > earlier);
        let decisive = |v: i32| v.abs() > MATE_BOUND;
        let has_officers = self.w.pos.has_officers(us);

        if !PV && !in_check && !testing {
            // Far enough ahead that the opponent would have avoided this.
            let margin = depth * sp::rfp_margin() - improving as i32 * sp::rfp_improving();
            if depth <= sp::rfp_depth()
                && estimate - margin >= beta
                && !decisive(beta)
                && !decisive(estimate)
                && (table_move.is_null() || self.w.pos.is_tactical(table_move))
            {
                return beta + (estimate - beta) / 3;
            }

            // So far behind that only tactics can help.
            if depth <= sp::razor_depth()
                && estimate + sp::razor_base() + sp::razor_slope() * depth < alpha
            {
                let score = self.quiesce::<false>(alpha, alpha + 1, ply, 0);
                if score <= alpha || self.w.stopped {
                    return score;
                }
            }

            // If even passing is good enough, a real move will be, too. Only in
            // endings with nothing but pawns can having to move be a burden.
            if depth >= 2
                && estimate + improving as i32 * sp::nmp_improving()
                    >= beta + sp::nmp_margin() * (depth - 2).min(10)
                && eval >= beta
                && has_officers
                && !decisive(beta)
                && !self.w.frames[ply + PAD - 1].was_null
                && ply >= self.w.null_allowed_from
            {
                let reduction = sp::nmp_base()
                    + depth / sp::nmp_divisor()
                    + ((estimate - beta) / sp::nmp_surplus()).min(3);
                let frame = self.frame(ply);
                frame.context = Context::default();
                frame.was_null = true;
                self.frame(ply + 1).on_main_line = false;
                self.w.pos.make_null();
                let score = -self.search::<false, false>(
                    -beta,
                    -beta + 1,
                    depth - reduction,
                    ply + 1,
                    !cut_node,
                );
                self.w.pos.unmake_null();
                self.frame(ply).was_null = false;
                if self.w.stopped {
                    return 0;
                }
                if score >= beta {
                    let score = if decisive(score) { beta } else { score };
                    if depth < 12 || self.w.null_allowed_from > 0 {
                        return score;
                    }
                    // Deep down, make sure with a search that must move.
                    self.w.null_allowed_from =
                        ply + 1 + 3 * (depth - reduction).max(0) as usize / 4;
                    let check =
                        self.search::<false, false>(beta - 1, beta, depth - reduction, ply, false);
                    self.w.null_allowed_from = 0;
                    if check >= beta || self.w.stopped {
                        return score;
                    }
                }
            }
        }

        // Without a move to start with, ordering is poor and a full-depth
        // search is a waste. The next visit will have one.
        if !testing && table_move.is_null() && !in_check {
            let from = if PV || cut_node {
                sp::iir_depth()
            } else {
                sp::iir_depth_all()
            };
            if depth >= from {
                depth -= 1;
            }
        }

        // A capture that wins far more than needed at reduced depth will win
        // enough at full depth.
        let probe_beta = beta + sp::probcut_margin();
        if !PV
            && !in_check
            && !testing
            && depth >= sp::probcut_depth()
            && !decisive(beta)
            && !hit.is_some_and(|h| {
                h.depth >= depth - 3 && h.bound != Bound::None && table_score < probe_beta
            })
            && let Some(score) = self.probcut(
                probe_beta, depth, ply, &info, table_move, cut_node, raw, key,
            )
        {
            return score;
        }

        let purpose = if forced {
            Purpose::Evade
        } else {
            Purpose::Main
        };
        let breadth = if PV || depth >= sp::wide_depth() {
            Breadth::Wide
        } else {
            Breadth::Narrow
        };
        let contexts = self.contexts(ply);
        let killers = self.frame(ply).killers;
        let buffers = std::mem::take(&mut self.frame(ply).buffers);
        let mut picker = Picker::new(purpose, table_move, killers, contexts, breadth, buffers);
        self.frame(ply).quiets.clear();
        self.frame(ply).captures.clear();

        let original_alpha = alpha;
        let mut best = -INFINITE;
        let mut best_move = Move::NULL;
        let mut count = 0;
        let mut root_index = 0;
        let mut quiets_tried = 0;
        let on_main_line = self.frame(ply).on_main_line;
        let table_tactical = !table_move.is_null() && self.w.pos.is_tactical(table_move);

        loop {
            let pick = if ROOT {
                let Some(r) = self.w.root_moves.get(root_index) else {
                    break;
                };
                root_index += 1;
                Pick { mv: r.mv, score: 0 }
            } else {
                match picker.next(&self.w.pos, &self.w.history, &info) {
                    Some(p) => p,
                    None => break,
                }
            };
            let mv = pick.mv;
            if mv == excluded || !ROOT && !self.w.pos.is_legal(mv, &info) {
                continue;
            }
            count += 1;
            let tactical = self.w.pos.is_tactical(mv);
            let gives_check = self.w.pos.gives_check(mv, &info);
            let piece = self.w.pos.node(mv.id).piece;
            let killer = killers.contains(&mv);
            let learned = if tactical || count == 1 || ROOT {
                self.w.history.quiet(&self.w.pos, piece, mv.to, &contexts)
            } else {
                pick.score
            };

            // Reduction for late moves, in 1/1024 ply.
            let mut reduction = self.w.reduction(depth, count);
            reduction += cut_node as i32 * sp::lmr_cut_node();
            reduction += !improving as i32 * sp::lmr_not_improving();
            reduction += table_tactical as i32 * sp::lmr_tt_capture();
            reduction -= PV as i32 * sp::lmr_pv();
            reduction -= gives_check as i32 * sp::lmr_check();
            reduction -= killer as i32 * sp::lmr_killer();
            reduction -= (known_pv && !PV) as i32 * sp::lmr_was_pv();
            reduction -= learned.clamp(-40_000, 40_000) * 1024 / sp::lmr_history();
            if self.frame(ply + 1).cutoffs > 2 {
                reduction += sp::lmr_cutoffs();
            }
            if ROOT {
                reduction -= sp::lmr_root();
            }

            // Skip moves that cannot be expected to matter, as long as there is
            // something to fall back on. The best line of the previous iteration
            // is left alone.
            if !ROOT && best > -MATE_BOUND && has_officers && !on_main_line && !forced {
                let effective = (depth - 1 - reduction / 1024).max(0);
                if !tactical {
                    let limit = self.w.quiet_limit(depth, improving);
                    if quiets_tried >= limit {
                        picker.skip_quiets = true;
                    }
                    if !gives_check {
                        if !in_check
                            && effective <= 8
                            && eval + sp::futility_base() + sp::futility_slope() * effective
                                <= alpha
                            && !decisive(alpha)
                        {
                            picker.skip_quiets = true;
                            continue;
                        }
                        if effective <= 4 && learned < -sp::history_prune() * (effective + 1) {
                            continue;
                        }
                    }
                    if !self
                        .w
                        .pos
                        .see_at_least(mv, -sp::see_quiet() * effective * effective)
                    {
                        continue;
                    }
                } else {
                    if sp::capture_futility() > 0
                        && !gives_check
                        && !in_check
                        && mv.is_capture()
                        && mv.promo.is_none()
                        && effective <= 6
                        && !decisive(alpha)
                        && eval
                            + sp::capture_futility()
                            + sp::capture_futility_slope() * effective
                            + nominal(self.w.pos.kind(mv.other))
                            <= alpha
                    {
                        continue;
                    }
                    if depth <= 7 && !self.w.pos.see_at_least(mv, -sp::see_capture() * depth) {
                        continue;
                    }
                }
            }

            // Is the table's move the only one that holds the position together?
            let mut extension = 0;
            if !ROOT
                && depth >= sp::singular_depth()
                && !testing
                && mv == table_move
                && ply < 2 * self.w.root_depth as usize
                && let Some(h) = hit
                && h.depth >= depth - 3
                && (h.bound == Bound::Lower || h.bound == Bound::Exact)
                && !decisive(table_score)
            {
                let target = table_score - sp::singular_margin() * depth / 16;
                self.frame(ply).excluded = mv;
                let outer = std::mem::take(&mut self.w.frames[ply + PAD].quiets);
                let outer_captures = std::mem::take(&mut self.w.frames[ply + PAD].captures);
                let score =
                    self.search::<false, false>(target - 1, target, (depth - 1) / 2, ply, cut_node);
                let frame = self.frame(ply);
                frame.excluded = Move::NULL;
                frame.quiets = outer;
                frame.captures = outer_captures;
                frame.eval = eval;
                if self.w.stopped {
                    break;
                }
                if score < target {
                    extension = 1;
                    if !PV && score < target - sp::double_margin() {
                        extension = 2;
                    }
                } else if target >= beta {
                    // Several moves beat beta; one of them surely holds.
                    self.frame(ply).buffers = picker.release();
                    return target;
                } else if table_score >= beta {
                    extension = -2;
                } else if cut_node {
                    extension = -1;
                }
            } else if gives_check
                && depth <= sp::check_depth()
                && !in_check
                && ply < 2 * self.w.root_depth as usize
            {
                // Do not let the horizon hide what a check leads to.
                extension = 1;
            }

            let nodes_before = self.w.nodes;
            self.make(mv, ply);
            let new_depth = depth - 1 + extension;
            let mut score = 0;
            let late = count > 1 + ROOT as i32 + PV as i32 && depth >= 2;
            if late && !(ROOT && (tactical || gives_check)) {
                let mut r = reduction / 1024;
                if tactical {
                    r = r.min(1) - (count < 6) as i32;
                }
                let reduced = (new_depth - r).clamp(1, new_depth.max(1));
                score = -self.search::<false, false>(-alpha - 1, -alpha, reduced, ply + 1, true);
                if score > alpha && reduced < new_depth {
                    let margin = sp::deeper_margin();
                    let deeper = margin > 0 && !ROOT && score > alpha + margin;
                    score = -self.search::<false, false>(
                        -alpha - 1,
                        -alpha,
                        new_depth + deeper as i32,
                        ply + 1,
                        !cut_node,
                    );
                }
            } else if !PV || count > 1 {
                score =
                    -self.search::<false, false>(-alpha - 1, -alpha, new_depth, ply + 1, !cut_node);
            }
            if PV && (count == 1 || score > alpha) {
                score = -self.search::<true, false>(-beta, -alpha, new_depth, ply + 1, false);
            }
            self.w.pos.unmake();
            if self.w.stopped {
                break;
            }

            if ROOT {
                let nodes = self.w.nodes - nodes_before;
                let pv = if count == 1 || score > alpha {
                    let mut line = vec![mv];
                    line.extend_from_slice(&self.w.frames[PAD + 1].pv);
                    Some(line)
                } else {
                    None
                };
                let r = &mut self.w.root_moves[root_index - 1];
                r.nodes += nodes;
                r.done = true;
                if let Some(line) = pv {
                    r.score = score;
                    r.pv = line;
                } else {
                    r.score = -INFINITE;
                }
            }

            if score > best {
                best = score;
                if score > alpha {
                    best_move = mv;
                    if PV {
                        self.update_pv(mv, ply);
                    }
                    if score >= beta {
                        self.frame(ply).cutoffs += 1;
                        break;
                    }
                    alpha = score;
                }
            }
            if mv != best_move {
                let frame = self.frame(ply);
                if tactical {
                    if frame.captures.len() < 32 {
                        frame.captures.push(mv);
                    }
                } else {
                    quiets_tried += 1;
                    if frame.quiets.len() < 64 {
                        frame.quiets.push(mv);
                    }
                }
            }
        }
        self.frame(ply).buffers = picker.release();
        if self.w.stopped {
            return 0;
        }

        if count == 0 {
            if testing {
                return alpha;
            }
            // With irregular pieces around, make sure that there is really no
            // move before calling it mate or stalemate.
            if !info.irregular || !self.w.pos.has_ordinary_move(&info) {
                return if forced {
                    ply as i32 - MATE
                } else {
                    self.draw_score()
                };
            }
            return alpha;
        }
        if best == -INFINITE {
            // Everything was pruned.
            best = alpha;
        }

        if best >= beta {
            if !decisive(best) && !decisive(beta) {
                best -= (best - beta) * sp::soften() / 100;
            }
            self.learn(best_move, depth + (best > beta + 90) as i32, ply);
        } else if PV && !best_move.is_null() && !self.w.pos.is_tactical(best_move) {
            self.reward_quiet(best_move, ply, history::bonus(depth) / 2);
        }

        if !testing {
            let bound = if best >= beta {
                Bound::Lower
            } else if PV && best > original_alpha {
                Bound::Exact
            } else {
                Bound::Upper
            };
            // After a fail-low no move has proven anything, so none is stored.
            let mv = if bound == Bound::Upper {
                0
            } else {
                self.w.pos.pack(best_move)
            };
            self.ctx.table.store(
                key,
                Hit {
                    mv,
                    score: to_table(best, ply),
                    eval: raw,
                    depth: depth.clamp(0, 255),
                    bound,
                    pv: known_pv,
                },
            );
            // Learn how far off the static evaluation was, unless tactics or
            // mates explain the difference.
            if !in_check
                && !decisive(best)
                && (best_move.is_null() || !self.w.pos.is_tactical(best_move))
                && !(bound == Bound::Lower && best <= eval)
                && !(bound == Bound::Upper && best >= eval)
            {
                self.w
                    .history
                    .update_correction(&self.w.pos, best - eval, depth);
            }
        }
        best
    }

    #[allow(clippy::too_many_arguments)]
    fn probcut(
        &mut self,
        target: i32,
        depth: i32,
        ply: usize,
        info: &CheckInfo,
        table_move: Move,
        cut_node: bool,
        raw: i32,
        key: u64,
    ) -> Option<i32> {
        let eval = self.frame(ply).eval;
        let table_move = if !table_move.is_null() && self.w.pos.is_tactical(table_move) {
            table_move
        } else {
            Move::NULL
        };
        let buffers = std::mem::take(&mut self.frame(ply).buffers);
        let mut picker = Picker::new(
            Purpose::Tactics,
            table_move,
            [Move::NULL; 2],
            Default::default(),
            Breadth::Narrow,
            buffers,
        );
        let mut result = None;
        while let Some(p) = picker.next(&self.w.pos, &self.w.history, info) {
            if !self.w.pos.see_at_least(p.mv, target - eval) || !self.w.pos.is_legal(p.mv, info) {
                continue;
            }
            self.make(p.mv, ply);
            let mut score = -self.quiesce::<false>(-target, -target + 1, ply + 1, 0);
            if score >= target && depth > 4 {
                score = -self.search::<false, false>(
                    -target,
                    -target + 1,
                    depth - 4,
                    ply + 1,
                    !cut_node,
                );
            }
            self.w.pos.unmake();
            if self.w.stopped {
                break;
            }
            if score >= target {
                self.ctx.table.store(
                    key,
                    Hit {
                        mv: self.w.pos.pack(p.mv),
                        score: to_table(score, ply),
                        eval: raw,
                        depth: depth - 3,
                        bound: Bound::Lower,
                        pv: false,
                    },
                );
                result = Some(score);
                break;
            }
        }
        self.frame(ply).buffers = picker.release();
        if self.w.stopped { Some(0) } else { result }
    }

    // -- learning ------------------------------------------------------------------

    fn reward_quiet(&mut self, mv: Move, ply: usize, bonus: i32) {
        let contexts = self.contexts(ply);
        let w = &mut *self.w;
        let piece = w.pos.node(mv.id).piece;
        w.history
            .update_quiet(&w.pos, piece, mv.to, &contexts, bonus);
    }

    /// Lowers the standing of the move that led here, if it was a quiet one: the
    /// table already knows how to refute it.
    fn blame_last_move(&mut self, ply: usize, depth: i32) {
        let Some(mv) = self.w.pos.last_move() else {
            return;
        };
        if mv.is_null() || mv.is_capture() || mv.promo.is_some() {
            return;
        }
        let contexts = self.contexts(ply - 1);
        let w = &mut *self.w;
        let piece = w.pos.node(mv.id).piece;
        let amount = history::malus(depth) * sp::table_malus() / 100;
        w.history
            .update_quiet(&w.pos, piece, mv.to, &contexts, -amount);
    }

    /// Remembers which move caused a cutoff and which ones did not.
    fn learn(&mut self, best: Move, depth: i32, ply: usize) {
        let (bonus, malus) = (history::bonus(depth), history::malus(depth));
        let tactical = self.w.pos.is_tactical(best);
        if !tactical {
            let killers = &mut self.frame(ply).killers;
            if killers[0] != best {
                killers[1] = killers[0];
                killers[0] = best;
            }
            self.reward_quiet(best, ply, bonus);
            let quiets = std::mem::take(&mut self.frame(ply).quiets);
            for &mv in &quiets {
                self.reward_quiet(mv, ply, -malus);
            }
            self.frame(ply).quiets = quiets;
        }
        let w = &mut *self.w;
        let mut capture = |mv: Move, amount: i32| {
            if mv.is_capture() {
                let piece = w.pos.node(mv.id).piece;
                w.history
                    .update_capture(&w.pos, piece, mv.to, w.pos.kind(mv.other), amount);
            }
        };
        if tactical {
            capture(best, bonus);
        }
        for &mv in &w.frames[ply + PAD].captures {
            capture(mv, -malus);
        }
    }

    // -- quiescence ------------------------------------------------------------------

    /// Resolves captures until the position is quiet enough to be evaluated.
    fn quiesce<const PV: bool>(&mut self, mut alpha: i32, beta: i32, ply: usize, qply: i32) -> i32 {
        self.frame(ply).pv.clear();
        if self.poll() {
            return 0;
        }
        self.w.seldepth = self.w.seldepth.max(ply);
        if let Some(score) = self.terminal(ply) {
            return score;
        }
        let us = self.w.pos.turn();
        let info = self.w.pos.check_info();
        let in_check = info.in_check();
        let forced = in_check && self.w.pos.rules.must_avoid_check(us);
        self.count_check(in_check, ply);
        if ply >= MAX_PLY {
            let raw = self.raw_eval();
            return self.adjusted_eval(raw, ply);
        }

        let key = self.w.pos.key();
        let hit = self.ctx.table.probe(key);
        let table_score = hit.map_or(0, |h| from_table(h.score, ply));
        if let Some(h) = hit
            && !PV
            && h.bound.cuts(table_score, beta)
        {
            return table_score;
        }

        let mut raw = NO_EVAL;
        let mut best = -INFINITE;
        let mut futility = -INFINITE;
        if !in_check {
            raw = match hit {
                Some(h) if h.eval != NO_EVAL => h.eval,
                _ => self.raw_eval(),
            };
            let eval = self.adjusted_eval(raw, ply);
            best = eval;
            if let Some(h) = hit
                && h.bound != Bound::None
                && (h.bound == Bound::Exact || (h.bound == Bound::Lower) == (table_score > eval))
                && table_score.abs() < MATE_BOUND
            {
                best = table_score;
            }
            if best >= beta {
                if hit.is_none() {
                    self.ctx.table.store(
                        key,
                        Hit {
                            mv: 0,
                            score: 0,
                            eval: raw,
                            depth: 0,
                            bound: Bound::None,
                            pv: false,
                        },
                    );
                }
                return best;
            }
            alpha = alpha.max(best);
            futility = eval + sp::delta_margin();
        }

        let table_move = self.table_move(hit);
        let table_move = if forced || !table_move.is_null() && self.w.pos.is_tactical(table_move) {
            table_move
        } else {
            Move::NULL
        };
        let purpose = match (forced, in_check) {
            (true, _) => Purpose::Evade,
            // Attacked royals must not be ignored even where the rules allow it.
            (false, true) if qply == 0 => Purpose::Main,
            _ => Purpose::Tactics,
        };
        let contexts = self.contexts(ply);
        let buffers = std::mem::take(&mut self.frame(ply).buffers);
        let mut picker = Picker::new(
            purpose,
            table_move,
            [Move::NULL; 2],
            contexts,
            Breadth::Narrow,
            buffers,
        );
        let mut best_move = Move::NULL;
        let mut count = 0;
        let last_square = self.w.pos.last_move().map(|m| m.to);

        while let Some(p) = picker.next(&self.w.pos, &self.w.history, &info) {
            let mv = p.mv;
            let tactical = self.w.pos.is_tactical(mv);
            if best > -MATE_BOUND {
                let victim = if mv.is_capture() {
                    self.w.pos.kind(mv.other)
                } else {
                    Kind::Void
                };
                let recapture = Some(mv.to) == last_square;
                if !victim.is_royal() {
                    if in_check {
                        // One way out is enough; do not explore every king move.
                        picker.skip_quiets = true;
                        if !tactical {
                            continue;
                        }
                    } else {
                        let mut gain = futility + nominal(victim);
                        if let Some(kind) = mv.promo {
                            gain += nominal(kind);
                        }
                        if gain <= alpha && !recapture {
                            best = best.max(gain.min(alpha));
                            continue;
                        }
                    }
                    // Where many pieces stand close together, there is no end to
                    // captures. If the best ones do not help, others will not.
                    if !in_check && !recapture && mv.promo.is_none() && count >= FRESH_CAPTURES {
                        continue;
                    }
                    // Far down, only recaptures and clear gains keep going.
                    let need = if qply > sp::qs_far() && !recapture {
                        sp::qs_gain()
                    } else {
                        -sp::qs_loss()
                    };
                    if !self.w.pos.see_at_least(mv, need) {
                        continue;
                    }
                }
            }
            if !self.w.pos.is_legal(mv, &info) {
                continue;
            }
            count += 1;
            self.make(mv, ply);
            let score = -self.quiesce::<PV>(-beta, -alpha, ply + 1, qply + 1);
            self.w.pos.unmake();
            if self.w.stopped {
                break;
            }
            if score > best {
                best = score;
                if score > alpha {
                    best_move = mv;
                    if PV {
                        self.update_pv(mv, ply);
                    }
                    if score >= beta {
                        break;
                    }
                    alpha = score;
                }
            }
        }
        self.frame(ply).buffers = picker.release();
        if self.w.stopped {
            return 0;
        }
        if forced && count == 0 && best == -INFINITE {
            if !info.irregular || !self.w.pos.has_ordinary_move(&info) {
                return ply as i32 - MATE;
            }
            return alpha;
        }
        if best == -INFINITE {
            // In check where it does not matter, and nothing to capture.
            raw = NO_EVAL;
            let v = self.raw_eval();
            best = self.adjusted_eval(v, ply);
        }
        self.ctx.table.store(
            key,
            Hit {
                mv: if best_move.is_null() {
                    0
                } else {
                    self.w.pos.pack(best_move)
                },
                score: to_table(best, ply),
                eval: raw,
                depth: 0,
                bound: if best >= beta {
                    Bound::Lower
                } else {
                    Bound::Upper
                },
                pv: false,
            },
        );
        best
    }
}
