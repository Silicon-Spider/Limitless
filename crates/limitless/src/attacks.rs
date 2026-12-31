//! Who attacks what.
//!
//! Two kinds of query come up again and again.
//!
//! *Is this piece attacked?* Its node links to the nearest piece in every line
//! direction, so all sliding attacks on it are found by looking at its
//! neighbours. That is how checks are detected.
//!
//! *Is this empty square attacked?* There is no node to start from, so the
//! question is turned around: each enemy slider either shares a line with the
//! square or it does not, and if it does, its own link in that direction tells
//! whether anything stands in between.

use crate::geometry::{
    Coord, Square, along, axis_between, intersection, is_prime, line_key, orthodox_axis_between,
};
use crate::graph::{Dir, Id, NONE, opposite};
use crate::piece::{Color, Kind, Piece, leapers_by_offset};
use crate::position::{Class, Position};

/// Knight steps in circular order; a rose turns by one entry per step.
const CIRCLE: [(Coord, Coord); 8] = [
    (1, 2),
    (2, 1),
    (2, -1),
    (1, -2),
    (-1, -2),
    (-2, -1),
    (-2, 1),
    (-1, 2),
];

/// Squares a rose passes on one of its sixteen circular paths.
#[inline]
pub fn rose_path(from: Square, start: usize, clockwise: bool) -> impl Iterator<Item = Square> {
    let turn = if clockwise { 1 } else { 7 };
    let mut at = from;
    let mut heading = start;
    (0..7).map(move |_| {
        let (dx, dy) = CIRCLE[heading];
        at = at.offset(dx, dy);
        heading = (heading + turn) & 7;
        at
    })
}

/// All sixteen rose paths as (start, sense) pairs.
pub fn rose_paths() -> impl Iterator<Item = (usize, bool)> {
    (0..8).flat_map(|s| [(s, true), (s, false)])
}

/// The pieces that take part in an attack query. More than a handful of
/// simultaneous attackers on one square is possible but rare, so this spills to
/// the heap only in absurd positions.
#[derive(Clone, Debug, Default)]
pub struct Attackers {
    pub ids: Vec<Id>,
}

impl Position {
    /// Direction from one square to another on a shared line.
    #[inline(always)]
    fn direction(axis: usize, from: Square, to: Square) -> Dir {
        2 * axis + (along(axis, to) < along(axis, from)) as usize
    }

    /// Whether a slider on `from` (piece `id`) has a clear path along `axis` to
    /// `to`, looking through piece `ghost`.
    #[inline(always)]
    fn clear_path(&self, id: Id, axis: usize, to: Square, ghost: Id) -> bool {
        let from = self.node(id).at;
        let dir = Self::direction(axis, from, to);
        let mut blocker = self.graph.next(id, dir);
        if blocker == ghost && ghost != NONE {
            blocker = self.graph.next(blocker, dir);
        }
        if blocker == NONE {
            return true;
        }
        let reach = (along(axis, self.node(blocker).at) - along(axis, from)).abs();
        reach >= (along(axis, to) - along(axis, from)).abs()
    }

    /// Whether a huygen reaches `to`: only prime distances count, both for
    /// arriving and for being blocked.
    fn huygen_reaches(&self, id: Id, to: Square, ghost: Id) -> bool {
        let from = self.node(id).at;
        let axis = match orthodox_axis_between(from, to) {
            Some(axis @ (0 | 1)) => axis,
            _ => return false,
        };
        let distance = (along(axis, to) - along(axis, from)).abs();
        if !is_prime(distance) {
            return false;
        }
        let dir = Self::direction(axis, from, to);
        let mut n = self.graph.next(id, dir);
        while n != NONE {
            let d = (along(axis, self.node(n).at) - along(axis, from)).abs();
            if d >= distance {
                return true;
            }
            if n != ghost && is_prime(d) {
                return false;
            }
            n = self.graph.next(n, dir);
        }
        true
    }

    fn rose_reaches(&self, id: Id, to: Square, ghost: Id) -> bool {
        let from = self.node(id).at;
        // The circles through a square all fit into a 13x13 box around it.
        if from.chebyshev(to) > 6 {
            return false;
        }
        rose_paths().any(|(start, sense)| {
            for s in rose_path(from, start, sense) {
                if s == to {
                    return true;
                }
                let blocker = self.graph.at(s);
                if blocker != NONE && blocker != ghost {
                    return false;
                }
            }
            false
        })
    }

    /// Whether piece `id` attacks square `to` in the current position. `ghost`
    /// is treated as if it were not on the board. Pawns attack diagonally.
    pub fn attacks(&self, id: Id, to: Square, ghost: Id) -> bool {
        let node = self.node(id);
        if node.at == to {
            return false;
        }
        let (kind, from) = (node.piece.kind(), node.at);
        match kind {
            Kind::Pawn => {
                to.y - from.y == node.piece.color().forward() && (to.x - from.x).abs() == 1
            }
            Kind::Huygen => self.huygen_reaches(id, to, ghost),
            Kind::Rose => self.rose_reaches(id, to, ghost),
            _ => {
                if leapers_by_offset(to.x - from.x, to.y - from.y) >> kind.index() & 1 == 1 {
                    return true;
                }
                let slides = kind.slides();
                if slides == 0 {
                    return false;
                }
                match axis_between(from, to) {
                    Some(axis) if slides >> axis & 1 == 1 => self.clear_path(id, axis, to, ghost),
                    _ => false,
                }
            }
        }
    }

    /// Whether the piece `target` is attacked by any piece of `by`.
    pub fn is_piece_attacked(&self, target: Id, by: Color) -> bool {
        let node = self.node(target);
        let at = node.at;
        for dir in 0..2 * self.graph.axes() {
            let n = node.link[dir];
            if n != NONE {
                let p = self.node(n).piece;
                if p.is(by) && p.kind().slides() >> (dir / 2) & 1 == 1 {
                    return true;
                }
            }
        }
        self.leaper_attack(at, by) || self.pawn_attacker(at, by, NONE) != NONE
    }

    /// Whether any leaping (or otherwise non-linear) attack of `by` hits `at`.
    #[inline(always)]
    fn leaper_attack(&self, at: Square, by: Color) -> bool {
        for class in [Class::Leaper, Class::Royal] {
            for &id in self.list(by, class) {
                let n = self.node(id);
                let kind = n.piece.kind();
                if leapers_by_offset(at.x - n.at.x, at.y - n.at.y) >> kind.index() & 1 == 1 {
                    return true;
                }
                if matches!(kind, Kind::Huygen | Kind::Rose) && self.attacks(id, at, NONE) {
                    return true;
                }
            }
        }
        false
    }

    /// A pawn of `by` that attacks the square, other than `except`.
    #[inline(always)]
    fn pawn_attacker(&self, at: Square, by: Color, except: Id) -> Id {
        if self.list(by, Class::Pawn).is_empty() {
            return NONE;
        }
        let pawn = Piece::new(Kind::Pawn, by);
        for dx in [-1, 1] {
            let id = self.graph.at(at.offset(dx, -by.forward()));
            if id != NONE && id != except && self.node(id).piece == pawn {
                return id;
            }
        }
        NONE
    }

    /// Whether `by` attacks an arbitrary square, looking through `ghost`.
    pub fn is_square_attacked(&self, at: Square, by: Color, ghost: Id) -> bool {
        for &id in self.list(by, Class::Slider) {
            if self.attacks(id, at, ghost) {
                return true;
            }
        }
        for class in [Class::Leaper, Class::Royal] {
            for &id in self.list(by, class) {
                if self.attacks(id, at, ghost) {
                    return true;
                }
            }
        }
        self.pawn_attacker(at, by, NONE) != NONE
    }

    /// Collects every piece of `by` that attacks the square.
    pub fn attackers_of(&self, at: Square, by: Color, ghost: Id, out: &mut Vec<Id>) {
        for class in [Class::Slider, Class::Leaper, Class::Royal] {
            for &id in self.list(by, class) {
                if self.attacks(id, at, ghost) {
                    out.push(id);
                }
            }
        }
        let first = self.pawn_attacker(at, by, NONE);
        if first != NONE {
            out.push(first);
            let second = self.pawn_attacker(at, by, first);
            if second != NONE {
                out.push(second);
            }
        }
    }

    /// Whether any royal of `side` is attacked.
    #[inline]
    pub fn in_check(&self, side: Color) -> bool {
        let by = side.other();
        self.royals(side)
            .iter()
            .any(|&r| self.is_piece_attacked(r, by))
    }
}

/// A piece that may only move along one line, or a royal would be exposed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Pin {
    pub id: Id,
    pub axis: u8,
}

/// Everything about checks and pins in a position, computed once per node.
#[derive(Clone, Debug)]
pub struct CheckInfo {
    /// Enemy pieces giving check.
    pub checkers: Vec<Id>,
    pub pins: Vec<Pin>,
    /// The checked royal (the only royal, or the first of several in check).
    pub royal: Id,
    /// More than one royal is in check at once.
    pub several_royals: bool,
    /// Pins and blocks by roses or huygens do not follow the simple pattern, so
    /// legality must be verified by playing the move.
    pub irregular: bool,
}

impl CheckInfo {
    #[inline(always)]
    pub fn in_check(&self) -> bool {
        !self.checkers.is_empty()
    }
}

impl Position {
    /// Checks and pins against the side to move.
    pub fn check_info(&self) -> CheckInfo {
        let us = self.turn();
        let them = us.other();
        let mut info = CheckInfo {
            checkers: Vec::new(),
            pins: Vec::new(),
            royal: NONE,
            several_royals: false,
            irregular: self.count(them, Kind::Huygen) + self.count(them, Kind::Rose) > 0,
        };
        for &royal in self.royals(us) {
            let node = self.node(royal);
            let before = info.checkers.len();
            for dir in 0..2 * self.graph.axes() {
                let axis = dir / 2;
                let first = node.link[dir];
                if first == NONE {
                    continue;
                }
                let p = self.node(first).piece;
                if p.is(them) {
                    if p.kind().slides() >> axis & 1 == 1 {
                        info.checkers.push(first);
                    }
                } else if p.is(us) || p.kind() == Kind::Obstacle {
                    let second = self.graph.next(first, dir);
                    if p.is(us) && second != NONE {
                        let q = self.node(second).piece;
                        if q.is(them) && q.kind().slides() >> axis & 1 == 1 {
                            info.pins.push(Pin {
                                id: first,
                                axis: axis as u8,
                            });
                        }
                    }
                }
            }
            let at = node.at;
            for class in [Class::Leaper, Class::Royal] {
                for &id in self.list(them, class) {
                    let n = self.node(id);
                    let kind = n.piece.kind();
                    let leaps =
                        leapers_by_offset(at.x - n.at.x, at.y - n.at.y) >> kind.index() & 1 == 1;
                    if leaps
                        || matches!(kind, Kind::Huygen | Kind::Rose) && self.attacks(id, at, NONE)
                    {
                        info.checkers.push(id);
                    }
                }
            }
            let pawn = self.pawn_attacker(at, them, NONE);
            if pawn != NONE {
                info.checkers.push(pawn);
                let second = self.pawn_attacker(at, them, pawn);
                if second != NONE {
                    info.checkers.push(second);
                }
            }
            if info.checkers.len() > before {
                if info.royal != NONE {
                    info.several_royals = true;
                } else {
                    info.royal = royal;
                }
            }
        }
        info
    }

    /// Whether `s` lies strictly between two squares that share a line of
    /// family `axis`.
    #[inline(always)]
    pub fn is_between(axis: usize, a: Square, b: Square, s: Square) -> bool {
        if line_key(axis, s) != line_key(axis, a) {
            return false;
        }
        let (ta, tb, t) = (along(axis, a), along(axis, b), along(axis, s));
        (ta < t && t < tb) || (tb < t && t < ta)
    }

    /// Where a slider travelling along `axis` from `from` crosses the line
    /// (`other_axis`, `key`).
    #[inline(always)]
    pub fn crossing(from: Square, axis: usize, other_axis: usize, key: Coord) -> Option<Square> {
        intersection(axis, line_key(axis, from), other_axis, key)
    }

    /// First blocker of `id` seen in the direction opposite to `dir`.
    #[inline(always)]
    pub fn behind(&self, id: Id, dir: Dir) -> Id {
        self.graph.next(id, opposite(dir))
    }
}
