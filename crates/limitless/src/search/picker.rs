//! Move ordering.
//!
//! Moves are produced in stages, so that a node which is cut off by its first
//! move never pays for generating the rest. On this board that matters more
//! than usual: a position can easily have two hundred candidate moves, nearly
//! all of them quiet slides.
//!
//! Quiet moves are ordered by what earlier searches learned about them and by
//! what can be seen directly: whether they attack something, whether they
//! rescue an attacked piece, and whether they walk into a pawn. The second kind
//! of knowledge works for squares that have never been visited before, which on
//! an unbounded board is most of them.

use super::history::{Context, Histories};
use super::params::sp;
use crate::attacks::CheckInfo;
use crate::graph::{Id, NONE};
use crate::movegen::{Breadth, Candidate, MoveList};
use crate::piece::{Color, Kind};
use crate::position::{Move, Position};
use crate::values::nominal;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Stage {
    Table,
    GenerateCaptures,
    Captures,
    FirstKiller,
    SecondKiller,
    GenerateQuiets,
    Quiets,
    BadCaptures,
    GenerateEvasions,
    Evasions,
    Done,
}

/// Which moves a node is interested in.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Purpose {
    /// Everything.
    Main,
    /// Replies to a check that must be answered.
    Evade,
    /// Captures and promotions only.
    Tactics,
}

pub struct Picker {
    purpose: Purpose,
    stage: Stage,
    table: Move,
    killers: [Move; 2],
    contexts: [Context; 3],
    breadth: Breadth,
    list: MoveList,
    next: usize,
    /// Captures that lose material, kept for the end.
    bad: MoveList,
    bad_next: usize,
    /// The list is in order already.
    sorted: bool,
    /// Set by the search when further quiet moves are hopeless.
    pub skip_quiets: bool,
}

/// A move with its ordering score. For quiet moves the score is in history
/// units and doubles as an estimate of how promising the move is.
#[derive(Clone, Copy, Debug)]
pub struct Pick {
    pub mv: Move,
    pub score: i32,
}

fn same(a: Move, b: Move) -> bool {
    a.id == b.id && a.to == b.to && a.promo == b.promo
}

impl Picker {
    /// `table` must be pseudo-legal or null. The buffers are only borrowed for
    /// their capacity; get them back with [`Picker::release`].
    pub fn new(
        purpose: Purpose,
        table: Move,
        killers: [Move; 2],
        contexts: [Context; 3],
        breadth: Breadth,
        mut buffers: (MoveList, MoveList),
    ) -> Picker {
        buffers.0.0.clear();
        buffers.1.0.clear();
        Picker {
            purpose,
            stage: Stage::Table,
            table,
            killers,
            contexts,
            breadth,
            list: buffers.0,
            next: 0,
            bad: buffers.1,
            bad_next: 0,
            sorted: false,
            skip_quiets: false,
        }
    }

    pub fn release(self) -> (MoveList, MoveList) {
        (self.list, self.bad)
    }

    /// Next pseudo-legal move, best first.
    pub fn next(&mut self, pos: &Position, history: &Histories, info: &CheckInfo) -> Option<Pick> {
        loop {
            match self.stage {
                Stage::Table => {
                    self.stage = match self.purpose {
                        Purpose::Evade => Stage::GenerateEvasions,
                        _ => Stage::GenerateCaptures,
                    };
                    if !self.table.is_null() {
                        return Some(Pick {
                            mv: self.table,
                            score: i32::MAX / 2,
                        });
                    }
                }
                Stage::GenerateCaptures => {
                    pos.generate_captures(self.breadth, &mut self.list);
                    for c in &mut self.list.0 {
                        c.merit = score_capture(pos, history, c.mv);
                    }
                    self.stage = Stage::Captures;
                }
                Stage::Captures => {
                    let Some(c) = self.take_best() else {
                        self.stage = if self.purpose == Purpose::Tactics {
                            Stage::Done
                        } else {
                            Stage::FirstKiller
                        };
                        continue;
                    };
                    if same(c.mv, self.table) {
                        continue;
                    }
                    if self.purpose == Purpose::Main && !pos.see_at_least(c.mv, -sp::good_capture())
                    {
                        self.bad.0.push(c);
                        continue;
                    }
                    return Some(Pick {
                        mv: c.mv,
                        score: c.merit,
                    });
                }
                Stage::FirstKiller | Stage::SecondKiller => {
                    let first = self.stage == Stage::FirstKiller;
                    self.stage = if first {
                        Stage::SecondKiller
                    } else {
                        Stage::GenerateQuiets
                    };
                    let killer = &mut self.killers[!first as usize];
                    let k = std::mem::replace(killer, Move::NULL);
                    if self.skip_quiets || k.is_null() || same(k, self.table) {
                        continue;
                    }
                    // It may come from a different position, so look again.
                    if let Some(mv) = pos.complete(k.id, k.to, k.promo)
                        && !pos.is_tactical(mv)
                    {
                        *killer = mv;
                        let piece = pos.node(mv.id).piece;
                        return Some(Pick {
                            mv,
                            score: history.quiet(pos, piece, mv.to, &self.contexts) + 4000,
                        });
                    }
                }
                Stage::GenerateQuiets => {
                    self.list.0.clear();
                    self.next = 0;
                    self.sorted = false;
                    if !self.skip_quiets {
                        pos.generate_quiets(self.breadth, &mut self.list);
                        self.score_quiets(pos, history);
                    }
                    self.stage = Stage::Quiets;
                }
                Stage::Quiets => {
                    if self.skip_quiets {
                        self.stage = Stage::BadCaptures;
                        continue;
                    }
                    let Some(c) = self.take_best() else {
                        self.stage = Stage::BadCaptures;
                        continue;
                    };
                    if same(c.mv, self.table) || self.killers.iter().any(|&k| same(k, c.mv)) {
                        continue;
                    }
                    return Some(Pick {
                        mv: c.mv,
                        score: c.merit,
                    });
                }
                Stage::BadCaptures => {
                    let Some(&c) = self.bad.0.get(self.bad_next) else {
                        self.stage = Stage::Done;
                        continue;
                    };
                    self.bad_next += 1;
                    return Some(Pick {
                        mv: c.mv,
                        score: c.merit,
                    });
                }
                Stage::GenerateEvasions => {
                    pos.generate_evasions(info, self.breadth, &mut self.list);
                    if info.several_royals || info.irregular {
                        remove_duplicates(&mut self.list);
                    }
                    for c in &mut self.list.0 {
                        c.merit = if pos.is_tactical(c.mv) {
                            1_000_000 + score_capture(pos, history, c.mv)
                        } else {
                            let piece = pos.node(c.mv.id).piece;
                            history.quiet(pos, piece, c.mv.to, &self.contexts)
                        };
                    }
                    self.stage = Stage::Evasions;
                }
                Stage::Evasions => {
                    let Some(c) = self.take_best() else {
                        self.stage = Stage::Done;
                        continue;
                    };
                    if same(c.mv, self.table) || self.skip_quiets && !pos.is_tactical(c.mv) {
                        continue;
                    }
                    return Some(Pick {
                        mv: c.mv,
                        score: c.merit,
                    });
                }
                Stage::Done => return None,
            }
        }
    }

    /// Selection sort, one step at a time. Few moves are usually needed. With a
    /// thousand pieces on the board, however, there are tens of thousands.
    #[inline]
    fn take_best(&mut self) -> Option<Candidate> {
        const LONG: usize = 1000;
        let list = &mut self.list.0;
        let mut best = self.next;
        if best >= list.len() {
            return None;
        }
        if best == 0 && list.len() > LONG {
            list.sort_by_key(|c| std::cmp::Reverse(c.merit));
            self.sorted = true;
        }
        if !self.sorted {
            for i in best + 1..list.len() {
                if list[i].merit > list[best].merit {
                    best = i;
                }
            }
        }
        list.swap(self.next, best);
        self.next += 1;
        Some(list[self.next - 1])
    }

    fn score_quiets(&mut self, pos: &Position, history: &Histories) {
        let us = pos.turn();
        let them = us.other();
        // Moves of one piece follow each other, so this is asked once per piece.
        let mut last: (Id, i32) = (NONE, 0);
        for c in &mut self.list.0 {
            let piece = pos.node(c.mv.id).piece;
            let value = nominal(piece.kind()).min(1500);
            if last.0 != c.mv.id {
                last = (c.mv.id, escape_value(pos, c.mv.id, us));
            }
            let mut score = history.quiet(pos, piece, c.mv.to, &self.contexts);
            score += c.merit * sp::merit_weight() + last.1 * sp::escape_weight();
            if piece.kind() != Kind::Pawn
                && !piece.kind().is_royal()
                && pos.is_pawn_attacked(c.mv.to, them)
            {
                score -= value * sp::pawn_reach_weight();
            }
            c.merit = score;
        }
    }
}

/// How much is saved by moving a piece away: something if it is attacked and
/// either unprotected or worth more than what attacks it.
fn escape_value(pos: &Position, id: Id, us: Color) -> i32 {
    let them = us.other();
    let node = pos.node(id);
    let kind = node.piece.kind();
    if kind.is_royal() || !pos.is_piece_attacked(id, them) {
        return 0;
    }
    if pos.is_pawn_attacked(node.at, them) || nominal(kind) >= 550 || !pos.is_piece_attacked(id, us)
    {
        nominal(kind).min(1500)
    } else {
        0
    }
}

#[inline]
fn score_capture(pos: &Position, history: &Histories, mv: Move) -> i32 {
    let piece = pos.node(mv.id).piece;
    let mut score = -nominal(piece.kind()).min(2000) / 4;
    if mv.other != NONE {
        let victim = pos.kind(mv.other);
        score += 16 * nominal(victim) + history.capture(pos, piece, mv.to, victim) / 8;
    }
    if let Some(kind) = mv.promo {
        score += 16 * (nominal(kind) - nominal(Kind::Pawn));
    }
    score
}

fn remove_duplicates(list: &mut MoveList) {
    let mut i = 0;
    while i < list.0.len() {
        if list.0[..i].iter().any(|c| same(c.mv, list.0[i].mv)) {
            list.0.swap_remove(i);
        } else {
            i += 1;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rng::Rng;

    /// Whatever table move and killers are supplied, the picker yields exactly
    /// the generated moves, each once.
    #[test]
    fn stages_neither_lose_nor_repeat_moves() {
        let mut rng = Rng::new(5);
        let data = include_str!("../../tests/data/site_moves.txt");
        let mut foreign: Vec<Move> = Vec::new();
        for line in data.lines().filter(|l| !l.starts_with('#')) {
            let mut pos = Position::from_icn(line.split('\t').next().unwrap()).unwrap();
            let mut history = Histories::new();
            history.prepare(&pos.setup());
            let info = pos.check_info();
            let forced = info.in_check() && pos.rules.must_avoid_check(pos.turn());
            for breadth in [Breadth::Narrow, Breadth::Wide] {
                let mut expected = pos.legal_candidates(breadth);
                // Table move and killers: from this list, from elsewhere, none.
                let any = |rng: &mut Rng| match rng.below(3) {
                    0 => Move::NULL,
                    1 if !expected.is_empty() => *rng.pick(&expected),
                    _ if !foreign.is_empty() => *rng.pick(&foreign),
                    _ => Move::NULL,
                };
                let (table, k1, k2) = (any(&mut rng), any(&mut rng), any(&mut rng));
                let table = if table.is_null() || table.id as usize >= pos.graph.id_bound() {
                    Move::NULL
                } else {
                    pos.complete(table.id, table.to, table.promo)
                        .unwrap_or(Move::NULL)
                };
                let fits = |m: Move| {
                    if (m.id as usize) < pos.graph.id_bound() {
                        m
                    } else {
                        Move::NULL
                    }
                };
                let killers = [fits(k1), if same(k1, k2) { Move::NULL } else { fits(k2) }];
                let purpose = if forced {
                    Purpose::Evade
                } else {
                    Purpose::Main
                };
                let mut picker = Picker::new(
                    purpose,
                    table,
                    killers,
                    Default::default(),
                    breadth,
                    Default::default(),
                );
                let mut got = Vec::new();
                while let Some(p) = picker.next(&pos, &history, &info) {
                    if pos.is_legal(p.mv, &info) {
                        got.push(p.mv);
                    }
                }
                for (i, m) in got.iter().enumerate() {
                    assert!(!got[..i].contains(m), "{line}: {} twice", m.to);
                }
                // Stored moves may add slides that were not generated here.
                for extra in [table, killers[0], killers[1]] {
                    if !extra.is_null()
                        && let Some(mv) = pos.complete(extra.id, extra.to, extra.promo)
                        && pos.is_legal(mv, &info)
                        && !expected.contains(&mv)
                        && got.contains(&mv)
                    {
                        expected.push(mv);
                    }
                }
                assert_eq!(got.len(), expected.len(), "{line}");
                assert!(expected.iter().all(|m| got.contains(m)), "{line}");
            }
            foreign.extend(pos.legal_candidates(Breadth::Narrow).into_iter().take(3));
        }
    }
}
