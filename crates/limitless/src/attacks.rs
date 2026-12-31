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

use crate::few::Few;
use crate::geometry::{
    Coord, Square, along, axis_between, intersection, is_prime, line_key, orthodox_axis_between,
};
use crate::graph::{Dir, Id, NONE};
use crate::piece::{Color, Kind, Piece, leapers_by_offset};
use crate::position::{Class, Move, MoveKind, Position};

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

/// Number of circular paths of a rose: eight first steps, two senses of rotation.
pub const ROSE_PATHS: usize = 16;
/// Steps before a path would return to its start.
const ROSE_STEPS: usize = 7;
/// The circles through a square all fit into a box of this radius around it.
const ROSE_RADIUS: Coord = 6;

/// Offsets of the squares on each path, in order.
static ROSE_OFFSETS: [[(i8, i8); ROSE_STEPS]; ROSE_PATHS] = {
    let mut t = [[(0, 0); ROSE_STEPS]; ROSE_PATHS];
    let mut p = 0;
    while p < ROSE_PATHS {
        let turn = if p % 2 == 0 { 1 } else { 7 };
        let mut heading = p / 2;
        let (mut x, mut y) = (0, 0);
        let mut i = 0;
        while i < ROSE_STEPS {
            x += CIRCLE[heading].0;
            y += CIRCLE[heading].1;
            t[p][i] = (x as i8, y as i8);
            heading = (heading + turn) % 8;
            i += 1;
        }
        p += 1;
    }
    t
};

const ROSE_SIDE: usize = 2 * ROSE_RADIUS as usize + 1;

/// For every offset, the set of paths that lead there. A rose reaches only 32
/// different squares, so most questions are answered by a zero in this table.
static ROSE_THROUGH: [[u16; ROSE_SIDE]; ROSE_SIDE] = {
    let mut t = [[0; ROSE_SIDE]; ROSE_SIDE];
    let mut p = 0;
    while p < ROSE_PATHS {
        let mut i = 0;
        while i < ROSE_STEPS {
            let (x, y) = ROSE_OFFSETS[p][i];
            t[(y + ROSE_RADIUS as i8) as usize][(x + ROSE_RADIUS as i8) as usize] |= 1 << p;
            i += 1;
        }
        p += 1;
    }
    t
};

/// Squares a rose passes on one of its paths.
#[inline]
pub fn rose_path(from: Square, path: usize) -> impl Iterator<Item = Square> {
    ROSE_OFFSETS[path]
        .iter()
        .map(move |&(dx, dy)| from.offset(dx as Coord, dy as Coord))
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
        let (dx, dy) = (to.x - from.x, to.y - from.y);
        if dx.abs() > ROSE_RADIUS || dy.abs() > ROSE_RADIUS {
            return false;
        }
        let mut paths = ROSE_THROUGH[(dy + ROSE_RADIUS) as usize][(dx + ROSE_RADIUS) as usize];
        while paths != 0 {
            let path = paths.trailing_zeros() as usize;
            paths &= paths - 1;
            for s in rose_path(from, path) {
                if s == to {
                    return true;
                }
                let blocker = self.graph.at(s);
                if blocker != NONE && blocker != ghost || !self.rules.border.contains(s) {
                    break;
                }
            }
        }
        false
    }

    /// Calls `f` for every piece a rose attacks or protects, once each.
    pub fn rose_contacts(&self, id: Id, mut f: impl FnMut(Id)) {
        let from = self.node(id).at;
        let mut seen: Few<Id, ROSE_PATHS> = Few::default();
        for path in 0..ROSE_PATHS {
            for s in rose_path(from, path) {
                let n = self.graph.at(s);
                if n != NONE {
                    if !seen.contains(&n) && seen.push(n) {
                        f(n);
                    }
                    break;
                }
                if !self.rules.border.contains(s) {
                    break;
                }
            }
        }
    }

    /// Nearest piece at a prime distance from a huygen, with the distance.
    pub fn huygen_blocker(&self, id: Id, dir: Dir) -> Option<(Id, Coord)> {
        let mut n = self.graph.next(id, dir);
        while n != NONE {
            let d = self.graph.steps(dir / 2, id, n);
            if is_prime(d) {
                return Some((n, d));
            }
            n = self.graph.next(n, dir);
        }
        None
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

/// A piece that is the only thing between a royal and a slider on one line.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct Shield {
    pub id: Id,
    pub royal: Id,
    pub slider: Id,
    pub axis: u8,
}

/// Everything about checks, pins and discovered checks in a position, computed
/// once per node.
#[derive(Clone, Copy, Debug)]
pub struct CheckInfo {
    /// Enemy pieces giving check.
    pub checkers: Few<Id, 8>,
    /// Own pieces that must stay between a royal and a slider.
    pub pins: Few<Shield, 16>,
    /// Own pieces that give a discovered check unless they stay between a royal
    /// and a slider.
    pub discoverers: Few<Shield, 16>,
    /// The checked royal (the only royal, or the first of several in check).
    pub royal: Id,
    /// More than one royal is in check at once.
    pub several_royals: bool,
    /// Pins and blocks by enemy roses or huygens do not follow the simple
    /// pattern, so legality must be verified by playing the move.
    pub irregular: bool,
    /// The same for checks given by own roses and huygens.
    pub irregular_checks: bool,
}

impl CheckInfo {
    #[inline(always)]
    pub fn in_check(&self) -> bool {
        !self.checkers.is_empty()
    }
}

impl Position {
    #[inline(always)]
    fn has_irregular_pieces(&self, color: Color) -> bool {
        self.count(color, Kind::Huygen) + self.count(color, Kind::Rose) > 0
    }

    /// Checks, pins and discovered checks from the point of view of the side to
    /// move.
    pub fn check_info(&self) -> CheckInfo {
        let us = self.turn();
        let them = us.other();
        let mut info = CheckInfo {
            checkers: Few::default(),
            pins: Few::default(),
            discoverers: Few::default(),
            royal: NONE,
            several_royals: false,
            irregular: self.has_irregular_pieces(them),
            irregular_checks: self.has_irregular_pieces(us),
        };
        // Should a list ever overflow, fall back to verifying moves by playing
        // them, which needs no lists.
        let mut complete = true;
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
                        complete &= info.checkers.push(first);
                    }
                } else if p.is(us) && self.slider_behind(first, dir, them) {
                    complete &= info.pins.push(Shield {
                        id: first,
                        royal,
                        slider: self.graph.next(first, dir),
                        axis: axis as u8,
                    });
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
                        complete &= info.checkers.push(id);
                    }
                }
            }
            let pawn = self.pawn_attacker(at, them, NONE);
            if pawn != NONE {
                complete &= info.checkers.push(pawn);
                let second = self.pawn_attacker(at, them, pawn);
                if second != NONE {
                    complete &= info.checkers.push(second);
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
        for &royal in self.royals(them) {
            let node = self.node(royal);
            for dir in 0..2 * self.graph.axes() {
                let first = node.link[dir];
                if first != NONE
                    && self.node(first).piece.is(us)
                    && self.slider_behind(first, dir, us)
                {
                    let shield = Shield {
                        id: first,
                        royal,
                        slider: self.graph.next(first, dir),
                        axis: (dir / 2) as u8,
                    };
                    info.irregular_checks |= !info.discoverers.push(shield);
                }
            }
        }
        info.irregular |= !complete;
        info
    }

    /// Whether the next piece beyond `id` in a direction is a slider of `color`
    /// that attacks back along that line.
    #[inline(always)]
    fn slider_behind(&self, id: Id, dir: Dir, color: Color) -> bool {
        let second = self.graph.next(id, dir);
        second != NONE && {
            let q = self.node(second).piece;
            q.is(color) && q.kind().slides() >> (dir / 2) & 1 == 1
        }
    }

    /// Whether a legal move attacks an enemy royal, directly or by discovery.
    pub fn gives_check(&mut self, mv: Move, info: &CheckInfo) -> bool {
        let us = self.turn();
        if info.irregular_checks
            || matches!(mv.kind, MoveKind::EnPassant | MoveKind::Castle)
            || matches!(mv.promo, Some(Kind::Huygen | Kind::Rose))
        {
            self.make(mv);
            let check = self.in_check(us.other());
            self.unmake();
            return check;
        }
        for shield in &info.discoverers[..] {
            if shield.id == mv.id && !self.still_shields(shield, mv.to) {
                return true;
            }
        }
        let kind = mv.promo.unwrap_or(self.kind(mv.id));
        self.royals(us.other()).iter().any(|&royal| {
            let at = self.node(royal).at;
            let (dx, dy) = (at.x - mv.to.x, at.y - mv.to.y);
            if kind == Kind::Pawn {
                return dy == us.forward() && dx.abs() == 1;
            }
            if leapers_by_offset(dx, dy) >> kind.index() & 1 == 1 {
                return true;
            }
            let slides = kind.slides();
            if slides == 0 || at == mv.to {
                return false;
            }
            let Some(axis) = axis_between(mv.to, at) else {
                return false;
            };
            if slides >> axis & 1 == 0 {
                return false;
            }
            // Seen from the royal: is anything nearer than the destination?
            let dir = Self::direction(axis, at, mv.to);
            let mut nearest = self.graph.next(royal, dir);
            if nearest == mv.id {
                nearest = self.graph.next(nearest, dir);
            }
            nearest == NONE || {
                let t = along(axis, at);
                (along(axis, self.node(nearest).at) - t).abs() >= (along(axis, mv.to) - t).abs()
            }
        })
    }

    /// Whether a shielding piece still does its job after moving to `to`. Staying
    /// on the line is not enough: a hawk or a huygen can jump along it over the
    /// royal or over the slider.
    #[inline(always)]
    pub(crate) fn still_shields(&self, shield: &Shield, to: Square) -> bool {
        let (royal, slider) = (self.node(shield.royal).at, self.node(shield.slider).at);
        to == slider || Self::is_between(shield.axis as usize, royal, slider, to)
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
}
