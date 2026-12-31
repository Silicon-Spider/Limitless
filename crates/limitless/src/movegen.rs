//! Move generation.
//!
//! # The problem
//!
//! A rook on an open file of an unbounded board has infinitely many moves. The
//! engine therefore distinguishes two notions:
//!
//! * the *legal moves*, a possibly infinite set. [`Position::complete`] together
//!   with [`Position::is_legal`] decides membership, so the engine understands
//!   whatever the opponent plays;
//! * the *candidate moves* that are worth searching, always a finite set.
//!
//! Most of the generator is exact: captures (a slider can capture only its
//! nearest neighbour), all moves of leapers, pawns and kings, castling, and all
//! replies to a check (a slider crosses the checking line in one point at most).
//! Selection happens only for quiet moves of sliders when not in check.
//!
//! # Which quiet slider moves matter
//!
//! Slide a queen along a ray and watch what changes: which pieces she attacks or
//! protects *across* the ray. That set is constant between a few special
//! squares, the ones where a line through her new square meets another piece with
//! nothing in between. Everything else in an interval is equivalent as far as
//! the next move is concerned. So the generator enumerates exactly the special
//! squares, for those pieces that are worth attacking or protecting:
//!
//! * the slider's ray and the target's ray are both free segments ending at the
//!   next piece, which both nodes know from their links;
//! * the crossing point of two lines is one small linear equation.
//!
//! To this it adds short steps, which stand in for the equivalent squares of an
//! interval and allow local regrouping, and squares that control the lines next
//! to the enemy king, which is how a king is fenced in when the board has no
//! edge.
//!
//! Two purposes of a move do not show in what the slider sees: blocking an attack
//! on a line it does not move along itself, and guarding an empty square on which
//! a pawn is about to promote. Both are added.

use crate::attacks::{CheckInfo, ROSE_PATHS, rose_path};
use crate::geometry::{Coord, STEP, Square, along, is_prime, line_key, square_on};
use crate::graph::{Dir, Id, NONE};
use crate::piece::{Color, Kind, Piece, leapers_by_offset};
use crate::position::{Class, MIN_CASTLING_DISTANCE, Move, MoveKind, Position};
use crate::slides::Target;
use crate::values::nominal;
use std::collections::HashSet;

/// A generated move with the tactical merit the generator already knows about.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Candidate {
    pub mv: Move,
    /// Centipawns worth of enemy pieces this move newly attacks, plus own
    /// pieces it comes to protect. Only filled in for slides.
    pub merit: i32,
}

/// Output of the generator.
#[derive(Clone, Default)]
pub struct MoveList(pub Vec<Candidate>);

impl MoveList {
    pub fn with_capacity(n: usize) -> MoveList {
        MoveList(Vec::with_capacity(n))
    }

    #[inline(always)]
    pub fn push(&mut self, mv: Move) {
        self.0.push(Candidate { mv, merit: 0 });
    }

    #[inline(always)]
    pub fn extend(&mut self, moves: impl Iterator<Item = Move>) {
        self.0.extend(moves.map(|mv| Candidate { mv, merit: 0 }));
    }

    #[inline(always)]
    pub fn len(&self) -> usize {
        self.0.len()
    }

    #[inline(always)]
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

/// Which promotions to push for a promoting move. The best one counts as a
/// tactical move and is generated together with the captures.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Promote {
    All,
    Best,
    Rest,
}

/// A huygen's quiet moves are tried up to this distance; captures and checks
/// are found at any distance.
const HUYGEN_QUIET_REACH: Coord = 13;

/// How far to look when everything else has failed. Between numbers of 60 bits
/// there is always a prime within this distance.
const LONG_WAY: Coord = 2000;

/// How many quiet slider moves to consider.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub enum Breadth {
    /// Targets worth attacking or protecting only; for the bulk of the tree.
    Narrow,
    /// More targets and more squares near the start of each ray; for the
    /// principal variation and nodes far from the leaves.
    Wide,
    /// Every piece is a target. For the root, where a move that is not
    /// generated is a move that is never played.
    Root,
    /// Every legal move without exception. Only for boards where that is a
    /// finite number, that is, for tests on bounded boards.
    Complete,
}

impl Breadth {
    /// Rays with at most this much room are generated square by square, since
    /// picking candidates only pays on long rays.
    #[inline(always)]
    pub(crate) fn full_ray(self) -> Coord {
        match self {
            Breadth::Narrow => 3,
            Breadth::Wide | Breadth::Root => 7,
            Breadth::Complete => 100_000,
        }
    }

    /// Steps from the slider that are generated on longer rays.
    #[inline(always)]
    pub(crate) fn steps(self) -> Coord {
        if self == Breadth::Narrow { 1 } else { 3 }
    }
}

impl Position {
    /// Whether `us` may capture the piece `id`.
    #[inline(always)]
    fn is_enemy(&self, id: Id, us: Color) -> bool {
        self.node(id).piece.is(us.other())
    }

    #[inline(always)]
    pub(crate) fn is_obstacle(&self, id: Id) -> bool {
        self.node(id).piece.kind() == Kind::Obstacle
    }

    /// Captures of enemy pieces and promotions. Taking an obstacle wins nothing
    /// and counts as a quiet move.
    #[inline(always)]
    pub fn is_tactical(&self, mv: Move) -> bool {
        mv.promo.is_some() || mv.is_capture() && !self.is_obstacle(mv.other)
    }

    /// Whether a pawn of `by` attacks the square.
    #[inline(always)]
    pub fn is_pawn_attacked(&self, s: Square, by: Color) -> bool {
        let pawn = Piece::new(Kind::Pawn, by);
        [-1, 1].into_iter().any(|dx| {
            let id = self.graph.at(s.offset(dx, -by.forward()));
            id != NONE && self.node(id).piece == pawn
        })
    }

    // -- arbitrary moves -------------------------------------------------------

    /// Turns "piece `id` goes to `to`" into a full move if the piece can move
    /// that way, ignoring whether a royal would be left in check. This accepts
    /// every pseudo-legal move, not just generated candidates.
    pub fn complete(&self, id: Id, to: Square, promo: Option<Kind>) -> Option<Move> {
        let us = self.turn();
        let node = self.node(id);
        if !node.piece.is(us)
            || node.at == to
            || !self.is_on_board(id)
            || !self.rules.border.contains(to)
        {
            return None;
        }
        let target = self.graph.at(to);
        if target != NONE && !self.is_enemy(target, us) && !self.is_obstacle(target) {
            return None;
        }
        let kind = node.piece.kind();
        if kind == Kind::Pawn {
            return self.complete_pawn_move(id, to, target, promo);
        }
        if promo.is_some() {
            return None;
        }
        if self.attacks(id, to, NONE) {
            return Some(Move::new(id, to, target));
        }
        if kind.can_castle() && node.special && target == NONE && to.y == node.at.y {
            let dir = match to.x - node.at.x {
                2 => 0,
                -2 => 1,
                _ => return None,
            };
            return self.castling(id, dir);
        }
        None
    }

    fn complete_pawn_move(
        &self,
        id: Id,
        to: Square,
        target: Id,
        promo: Option<Kind>,
    ) -> Option<Move> {
        let us = self.turn();
        let node = self.node(id);
        let (dx, dy) = (to.x - node.at.x, (to.y - node.at.y) * us.forward());
        let mut mv = Move::new(id, to, target);
        match (dx, dy) {
            (0, 1) if target == NONE => {}
            (0, 2) if target == NONE && node.special => {
                if self.graph.at(node.at.offset(0, us.forward())) != NONE {
                    return None;
                }
                mv.kind = MoveKind::DoubleStep;
            }
            (-1 | 1, 1) if target != NONE => {}
            (-1 | 1, 1) => match self.state().ep {
                Some(ep) if ep.target == to => {
                    mv.kind = MoveKind::EnPassant;
                    mv.other = ep.pawn;
                }
                _ => return None,
            },
            _ => return None,
        }
        // Promotion is compulsory on a promotion rank and impossible elsewhere.
        if self.rules.is_promotion_rank(us, to.y) {
            let kinds = &self.rules.promotion[us.index()].kinds;
            if !kinds.is_empty() {
                promo.filter(|k| kinds.contains(k))?;
                mv.promo = promo;
                return Some(mv);
            }
        }
        promo.is_none().then_some(mv)
    }

    /// Castling with the nearest piece in direction `dir` (0 right, 1 left).
    /// Checks everything except whether the final position leaves the king in
    /// check, which can happen when the partner was shielding the rank.
    fn castling(&self, id: Id, dir: Dir) -> Option<Move> {
        let us = self.turn();
        let node = self.node(id);
        let partner = self.graph.next(id, dir);
        if partner == NONE {
            return None;
        }
        let p = self.node(partner);
        if !p.piece.is(us)
            || !p.special
            || p.piece.kind() == Kind::Pawn
            || p.piece.kind().can_castle()
            || (p.at.x - node.at.x).abs() < MIN_CASTLING_DISTANCE
        {
            return None;
        }
        let step = if dir == 0 { 1 } else { -1 };
        if self.rules.must_avoid_check(us) {
            let them = us.other();
            // The partner can be a royal, too, and must not flee from a check
            // this way either.
            if self.in_check(us)
                || self.is_square_attacked(node.at.offset(step, 0), them, id)
                || self.is_square_attacked(node.at.offset(2 * step, 0), them, id)
            {
                return None;
            }
        }
        Some(Move {
            to: node.at.offset(2 * step, 0),
            id,
            other: partner,
            kind: MoveKind::Castle,
            promo: None,
        })
    }

    // -- legality ----------------------------------------------------------------

    /// Whether a pseudo-legal move keeps all royals out of check. `info` must
    /// come from [`Position::check_info`] for the current position.
    pub fn is_legal(&mut self, mv: Move, info: &CheckInfo) -> bool {
        let us = self.turn();
        if !self.rules.must_avoid_check(us) || self.royals(us).is_empty() {
            return true;
        }
        let royal_moves = self.kind(mv.id).is_royal();
        if info.irregular
            || info.several_royals
            || matches!(mv.kind, MoveKind::EnPassant | MoveKind::Castle)
            || royal_moves && self.royals(us).len() > 1
        {
            return self.survives(mv);
        }
        if royal_moves {
            return !self.is_square_attacked(mv.to, us.other(), mv.id);
        }
        for pin in &info.pins[..] {
            if pin.id == mv.id && !self.still_shields(pin, mv.to) {
                return false;
            }
        }
        match info.checkers[..] {
            [] => true,
            [checker] => {
                let c = self.node(checker);
                if mv.to == c.at {
                    return true;
                }
                let royal = self.node(info.royal).at;
                match crate::geometry::axis_between(c.at, royal) {
                    Some(axis) if c.piece.kind().slides() >> axis & 1 == 1 => {
                        Self::is_between(axis, c.at, royal, mv.to)
                    }
                    _ => false,
                }
            }
            _ => false,
        }
    }

    /// Legality by brute force: play the move and look.
    fn survives(&mut self, mv: Move) -> bool {
        let us = self.turn();
        self.make(mv);
        let ok = !self.in_check(us);
        self.unmake();
        ok
    }

    // -- captures ------------------------------------------------------------------

    /// All captures of enemy pieces, and promotions to the best piece.
    pub fn generate_captures(&self, breadth: Breadth, out: &mut MoveList) {
        let us = self.turn();
        for &id in self.list(us, Class::Slider) {
            self.slider_captures(id, us, out);
        }
        for class in [Class::Leaper, Class::Royal] {
            for &id in self.list(us, class) {
                self.slider_captures(id, us, out);
                self.leaper_moves(id, out, |target| {
                    target != NONE && self.is_enemy(target, us)
                });
                match self.kind(id) {
                    Kind::Huygen => self.huygen_captures(id, out, |t| self.is_enemy(t, us)),
                    Kind::Rose => self.rose_moves(id, out, |t| t != NONE && self.is_enemy(t, us)),
                    _ => {}
                }
            }
        }
        self.pawn_captures(breadth, out);
    }

    #[inline(always)]
    fn slider_captures(&self, id: Id, us: Color, out: &mut MoveList) {
        let node = self.node(id);
        let slides = node.piece.kind().slides();
        for dir in slide_dirs(slides) {
            let n = node.link[dir];
            if n != NONE && self.is_enemy(n, us) {
                out.push(Move::new(id, self.node(n).at, n));
            }
        }
    }

    /// Pushes the leaps of a piece whose destination satisfies `accept`, which
    /// is given the occupant of the square.
    #[inline(always)]
    fn leaper_moves(&self, id: Id, out: &mut MoveList, accept: impl Fn(Id) -> bool) {
        let node = self.node(id);
        for &(dx, dy) in node.piece.kind().leaps() {
            let to = node.at.offset(dx as Coord, dy as Coord);
            let target = self.graph.at(to);
            if accept(target) && self.rules.border.contains(to) {
                out.push(Move::new(id, to, target));
            }
        }
    }

    /// The first piece at a prime distance in each direction, if accepted.
    fn huygen_captures(&self, id: Id, out: &mut MoveList, accept: impl Fn(Id) -> bool) {
        for dir in 0..4 {
            if let Some((n, _)) = self.huygen_blocker(id, dir)
                && accept(n)
            {
                out.push(Move::new(id, self.node(n).at, n));
            }
        }
    }

    fn rose_moves(&self, id: Id, out: &mut MoveList, accept: impl Fn(Id) -> bool) {
        let from = self.node(id).at;
        let start = out.len();
        for path in 0..ROSE_PATHS {
            for to in rose_path(from, path) {
                if !self.rules.border.contains(to) {
                    break;
                }
                let target = self.graph.at(to);
                // Different circles meet, so avoid duplicates.
                if accept(target) && !out.0[start..].iter().any(|c| c.mv.to == to) {
                    out.push(Move::new(id, to, target));
                }
                if target != NONE {
                    break;
                }
            }
        }
    }

    /// Promotions to generate, best first.
    #[inline(always)]
    fn promotion_choices(&self, us: Color, breadth: Breadth) -> &[Kind] {
        if breadth == Breadth::Complete {
            &self.rules.promotion[us.index()].kinds
        } else {
            self.promotions(us)
        }
    }

    /// Whether a pawn arriving on rank `y` turns into something else.
    #[inline(always)]
    pub(crate) fn promotes(&self, us: Color, y: Coord) -> bool {
        self.rules.is_promotion_rank(us, y) && !self.promotions(us).is_empty()
    }

    /// Pushes a pawn move, once per sensible promotion if it promotes.
    #[inline(always)]
    fn push_pawn_move(&self, mv: Move, which: Promote, breadth: Breadth, out: &mut MoveList) {
        let us = self.turn();
        if self.promotes(us, mv.to.y) {
            let kinds = self.promotion_choices(us, breadth);
            let kinds = match which {
                Promote::All => kinds,
                Promote::Best => &kinds[..1],
                Promote::Rest => &kinds[1..],
            };
            out.extend(kinds.iter().map(|&kind| Move {
                promo: Some(kind),
                ..mv
            }));
        } else if which != Promote::Rest {
            out.push(mv);
        }
    }

    fn pawn_captures(&self, breadth: Breadth, out: &mut MoveList) {
        let us = self.turn();
        let forward = us.forward();
        for &id in self.list(us, Class::Pawn) {
            let node = self.node(id);
            let at = node.at;
            for dx in [-1, 1] {
                let to = at.offset(dx, forward);
                let target = self.graph.at(to);
                if target != NONE && self.is_enemy(target, us) {
                    self.push_pawn_move(Move::new(id, to, target), Promote::Best, breadth, out);
                }
            }
            let free = |s: Square| self.graph.at(s) == NONE && self.rules.border.contains(s);
            let one = at.offset(0, forward);
            if self.promotes(us, one.y) && free(one) {
                self.push_pawn_move(Move::new(id, one, NONE), Promote::Best, breadth, out);
            }
            // On small boards a double step can go right to the last rank.
            let two = one.offset(0, forward);
            if node.special && self.promotes(us, two.y) && free(one) && free(two) {
                let mut mv = Move::new(id, two, NONE);
                mv.kind = MoveKind::DoubleStep;
                self.push_pawn_move(mv, Promote::Best, breadth, out);
            }
        }
        self.en_passant_captures(breadth, out);
    }

    /// En passant captures, which may promote at the same time in variants where
    /// the promotion rank lies next to the opponent's pawns.
    fn en_passant_captures(&self, breadth: Breadth, out: &mut MoveList) {
        let Some(ep) = self.state().ep else { return };
        let us = self.turn();
        let pawn = Piece::new(Kind::Pawn, us);
        for dx in [-1, 1] {
            let id = self.graph.at(ep.target.offset(dx, -us.forward()));
            if id != NONE && self.node(id).piece == pawn {
                let mut mv = Move::new(id, ep.target, ep.pawn);
                mv.kind = MoveKind::EnPassant;
                self.push_pawn_move(mv, Promote::All, breadth, out);
            }
        }
    }

    // -- quiet moves ------------------------------------------------------------------

    /// All quiet moves of pawns, leapers and royals, castling, captures of
    /// obstacles, lesser promotions, and candidate moves of sliders.
    pub fn generate_quiets(&self, breadth: Breadth, out: &mut MoveList) {
        let us = self.turn();
        self.pawn_quiets(breadth, out);
        let aims = self.aims(breadth);
        for class in [Class::Leaper, Class::Royal] {
            for &id in self.list(us, class) {
                let kind = self.kind(id);
                let start = out.len();
                self.leaper_moves(id, out, |t| t == NONE || self.is_obstacle(t));
                if class == Class::Leaper {
                    self.add_leaper_merits(kind, &aims.targets, start, out);
                }
                match kind {
                    Kind::Huygen => {
                        let reach = match breadth {
                            Breadth::Complete => breadth.full_ray(),
                            _ => HUYGEN_QUIET_REACH,
                        };
                        self.huygen_quiets(id, reach, out);
                    }
                    Kind::Rose => self.rose_moves(id, out, |t| t == NONE || self.is_obstacle(t)),
                    _ => {}
                }
                if kind.can_castle() && self.node(id).special {
                    out.extend((0..2).filter_map(|dir| self.castling(id, dir)));
                }
            }
        }
        self.slider_quiets(breadth, &aims, out);
    }

    /// Credits leaps from which the piece attacks something worthwhile.
    fn add_leaper_merits(&self, kind: Kind, targets: &[Target], start: usize, out: &mut MoveList) {
        let price = nominal(kind);
        for t in targets {
            let merit = t.merit(price);
            if merit == 0 {
                continue;
            }
            for c in &mut out.0[start..] {
                let hits = leapers_by_offset(t.at.x - c.mv.to.x, t.at.y - c.mv.to.y);
                if hits >> kind.index() & 1 == 1 {
                    c.merit += merit;
                }
            }
        }
    }

    fn pawn_quiets(&self, breadth: Breadth, out: &mut MoveList) {
        let us = self.turn();
        let forward = us.forward();
        for &id in self.list(us, Class::Pawn) {
            let node = self.node(id);
            for dx in [-1, 1] {
                let to = node.at.offset(dx, forward);
                let target = self.graph.at(to);
                if target == NONE {
                    continue;
                }
                if self.is_obstacle(target) {
                    self.push_pawn_move(Move::new(id, to, target), Promote::All, breadth, out);
                } else if self.is_enemy(target, us) {
                    self.push_pawn_move(Move::new(id, to, target), Promote::Rest, breadth, out);
                }
            }
            let to = node.at.offset(0, forward);
            if self.graph.at(to) != NONE || !self.rules.border.contains(to) {
                continue;
            }
            // The best promotion was already generated with the captures.
            let which = |to: Square| {
                if self.promotes(us, to.y) {
                    Promote::Rest
                } else {
                    Promote::All
                }
            };
            self.push_pawn_move(Move::new(id, to, NONE), which(to), breadth, out);
            if node.special {
                let to = to.offset(0, forward);
                if self.graph.at(to) == NONE && self.rules.border.contains(to) {
                    let mut mv = Move::new(id, to, NONE);
                    mv.kind = MoveKind::DoubleStep;
                    self.push_pawn_move(mv, which(to), breadth, out);
                }
            }
        }
    }

    fn huygen_quiets(&self, id: Id, reach: Coord, out: &mut MoveList) {
        let from = self.node(id).at;
        for dir in 0..4 {
            let blocker = self.huygen_blocker(id, dir);
            let limit = blocker.map_or(Coord::MAX, |(_, d)| d);
            let (dx, dy) = [(1, 0), (-1, 0), (0, 1), (0, -1)][dir];
            for d in 2..=reach {
                let to = from.offset(d * dx, d * dy);
                if d >= limit || !self.rules.border.contains(to) {
                    break;
                }
                if is_prime(d) {
                    out.push(Move::new(id, to, NONE));
                }
            }
            if let Some((n, _)) = blocker
                && self.is_obstacle(n)
            {
                out.push(Move::new(id, self.node(n).at, n));
            }
        }
    }

    /// Free range of a slider along an axis as an open interval of `t`.
    #[inline(always)]
    pub(crate) fn free_range(&self, id: Id, axis: usize) -> (Coord, Coord) {
        let node = self.node(id);
        let (up, down) = (node.link[2 * axis], node.link[2 * axis + 1]);
        let hi = if up == NONE {
            Coord::MAX
        } else {
            along(axis, self.node(up).at)
        };
        let lo = if down == NONE {
            Coord::MIN
        } else {
            along(axis, self.node(down).at)
        };
        (lo, hi)
    }

    /// Adds a slide unless the square is already on the list, in which case the
    /// merits add up: a square that attacks two pieces is a fork.
    #[inline(always)]
    fn push_unique(&self, id: Id, to: Square, merit: i32, start: usize, out: &mut MoveList) {
        if !self.rules.border.contains(to) {
            return;
        }
        match out.0[start..].iter_mut().find(|c| c.mv.to == to) {
            Some(c) => c.merit += merit,
            None => out.0.push(Candidate {
                mv: Move::new(id, to, NONE),
                merit,
            }),
        }
    }

    /// Empty squares a slider can cross in a direction before it meets a piece
    /// or the border.
    #[inline(always)]
    pub(crate) fn room(&self, id: Id, dir: Dir) -> Coord {
        let node = self.node(id);
        let n = node.link[dir];
        let free = if n == NONE {
            Coord::MAX
        } else {
            self.graph.steps(dir / 2, id, n) - 1
        };
        let border = &self.rules.border;
        let sign = 1 - 2 * (dir as Coord & 1);
        let (dx, dy) = STEP[dir / 2];
        let to_edge = |step: Coord, at: Coord, low: Coord, high: Coord| match step {
            0 => Coord::MAX,
            1 => high - at,
            -1 => at - low,
            s if s > 0 => (high - at) / s,
            s => (at - low) / -s,
        };
        free.min(to_edge(sign * dx, node.at.x, border.left, border.right))
            .min(to_edge(sign * dy, node.at.y, border.bottom, border.top))
    }

    /// Slides of a royal: the first few unattacked squares in each direction.
    ///
    /// An enemy piece spoils no more than five squares of a ray (a centaur does),
    /// unless it attacks along that very ray, so looking a bounded distance ahead
    /// finds a safe square whenever there is one. Huygens on the ray spoil squares
    /// at prime distances, which are few, but may be the first.
    pub(crate) fn royal_slides(&self, id: Id, slides: u8, breadth: Breadth, out: &mut MoveList) {
        let us = self.turn();
        let them = us.other();
        let node = self.node(id);
        let careful = self.rules.must_avoid_check(us);
        let horizon = if breadth == Breadth::Complete {
            breadth.full_ray()
        } else {
            let huygens = self.count(them, Kind::Huygen);
            (16 + 5 * self.pieces(them).count() as Coord) * (1 + huygens as Coord)
        };
        for dir in slide_dirs(slides) {
            let axis = dir / 2;
            let sign = 1 - 2 * (dir as Coord & 1);
            let (key, t) = (line_key(axis, node.at), along(axis, node.at));
            let n = node.link[dir];
            let mut found = 0;
            for d in 1..=horizon.min(self.room(id, dir)) {
                let to = square_on(axis, key, t + sign * d);
                if !careful || !self.is_square_attacked(to, them, id) {
                    out.push(Move::new(id, to, NONE));
                    found += 1;
                    if found == 3 && breadth != Breadth::Complete {
                        break;
                    }
                }
            }
            if n != NONE && self.is_obstacle(n) {
                out.push(Move::new(id, self.node(n).at, n));
            }
        }
    }

    /// Whether slider `id` can reach some square in one move, perhaps by capturing,
    /// from which it would have a clear view of `target`, and which satisfies
    /// `accept`.
    pub fn any_crossing(
        &self,
        id: Id,
        slides: u8,
        target: Id,
        accept: impl Fn(Square) -> bool,
    ) -> bool {
        let node = self.node(id);
        let (from, side) = (node.at, node.piece.color());
        let t_at = self.node(target).at;
        for move_axis in axes_of(slides) {
            let (lo, hi) = self.free_range(id, move_axis);
            for view_axis in axes_of(slides) {
                if view_axis == move_axis {
                    continue;
                }
                let Some(p) = Self::crossing(from, move_axis, view_axis, line_key(view_axis, t_at))
                else {
                    continue;
                };
                let t = along(move_axis, p);
                if t < lo || t > hi || p == from || p == t_at {
                    continue;
                }
                let (tlo, thi) = self.free_range(target, view_axis);
                let v = along(view_axis, p);
                if tlo <= v && v <= thi && self.may_land(p, side) && accept(p) {
                    return true;
                }
            }
        }
        false
    }

    // -- check evasions ------------------------------------------------------------------

    /// All moves that might answer a check. Complete: if none of them is legal,
    /// it is mate. They still have to pass [`Position::is_legal`].
    pub fn generate_evasions(&self, info: &CheckInfo, breadth: Breadth, out: &mut MoveList) {
        let us = self.turn();
        // The royals step aside or capture.
        for &id in self.royals(us) {
            let node = self.node(id);
            self.leaper_moves(id, out, |t| {
                t == NONE || self.is_enemy(t, us) || self.is_obstacle(t)
            });
            let slides = node.piece.kind().slides();
            if slides != 0 {
                self.slider_captures(id, us, out);
                self.royal_slides(id, slides, breadth, out);
            }
        }
        // Taken en passant, one pawn disappears and another blocks a line, which
        // can answer two checks at once.
        self.en_passant_captures(breadth, out);
        // Nothing else can, if there is only one royal. (One piece checking two
        // royals can be answered, and is listed once for each.)
        if info.checkers.len() > 1 && !info.irregular && !info.several_royals {
            return;
        }
        for &checker in &info.checkers[..] {
            self.captures_of(checker, breadth, out);
            let (c, royal) = (self.node(checker), self.node(info.royal));
            match c.piece.kind() {
                Kind::Rose => {
                    // Any stop on the way can be occupied.
                    for path in 0..ROSE_PATHS {
                        let path: Vec<Square> = rose_path(c.at, path)
                            .take_while(|&s| s != royal.at)
                            .collect();
                        if path.len() < 7 {
                            path.iter()
                                .for_each(|&s| self.moves_to_empty(s, breadth, out));
                        }
                    }
                }
                Kind::Huygen => {
                    if let Some(axis) = crate::geometry::orthodox_axis_between(c.at, royal.at) {
                        self.interpositions(axis, c.at, royal.at, breadth, out);
                        // Only prime distances block. Pieces already standing
                        // in between can shift to one, too.
                        let key = line_key(axis, c.at);
                        let (from, to) = (along(axis, c.at), along(axis, royal.at));
                        let sign = (to - from).signum();
                        for d in (2..(to - from).abs().min(100)).filter(|&d| is_prime(d)) {
                            self.moves_to_empty(
                                square_on(axis, key, from + sign * d),
                                breadth,
                                out,
                            );
                        }
                    }
                }
                kind => {
                    if let Some(axis) = crate::geometry::axis_between(c.at, royal.at)
                        && kind.slides() >> axis & 1 == 1
                    {
                        self.interpositions(axis, c.at, royal.at, breadth, out);
                    }
                }
            }
        }
        if info.irregular || info.several_royals {
            // Unusual geometry: a move can also resolve the check in ways the
            // simple pattern does not cover.
            self.generate_captures(breadth, out);
            self.generate_quiets(breadth.max(Breadth::Wide), out);
        }
    }

    /// Captures of one particular piece by anything but royals.
    fn captures_of(&self, target: Id, breadth: Breadth, out: &mut MoveList) {
        let us = self.turn();
        let at = self.node(target).at;
        let mut attackers = Vec::with_capacity(8);
        self.attackers_of(at, us, NONE, &mut attackers);
        for id in attackers {
            match self.kind(id) {
                Kind::Pawn => {
                    self.push_pawn_move(Move::new(id, at, target), Promote::All, breadth, out)
                }
                k if k.is_royal() => {}
                _ => out.push(Move::new(id, at, target)),
            }
        }
    }

    /// Non-royal moves to one empty square.
    fn moves_to_empty(&self, to: Square, breadth: Breadth, out: &mut MoveList) {
        if self.graph.at(to) != NONE || !self.rules.border.contains(to) {
            return;
        }
        let us = self.turn();
        for class in [Class::Slider, Class::Leaper] {
            for &id in self.list(us, class) {
                if self.attacks(id, to, NONE) {
                    out.push(Move::new(id, to, NONE));
                }
            }
        }
        self.pawn_pushes_to(to, breadth, out);
    }

    fn pawn_pushes_to(&self, to: Square, breadth: Breadth, out: &mut MoveList) {
        let us = self.turn();
        let pawn = Piece::new(Kind::Pawn, us);
        let below = to.offset(0, -us.forward());
        let id = self.graph.at(below);
        if id != NONE {
            if self.node(id).piece == pawn {
                self.push_pawn_move(Move::new(id, to, NONE), Promote::All, breadth, out);
            }
            return;
        }
        let id = self.graph.at(below.offset(0, -us.forward()));
        if id != NONE && self.node(id).piece == pawn && self.node(id).special {
            let mut mv = Move::new(id, to, NONE);
            mv.kind = MoveKind::DoubleStep;
            self.push_pawn_move(mv, Promote::All, breadth, out);
        }
    }

    /// Non-royal moves to any square strictly between a checker `a` and a royal `b`
    /// on a line. The squares in between are empty (or, for a huygen's line, may
    /// not be).
    fn interpositions(
        &self,
        axis: usize,
        a: Square,
        b: Square,
        breadth: Breadth,
        out: &mut MoveList,
    ) {
        let us = self.turn();
        let steps = (along(axis, a) - along(axis, b)).abs();
        if steps < 2 {
            return;
        }
        let key = line_key(axis, a);
        for class in [Class::Slider, Class::Leaper] {
            for &id in self.list(us, class) {
                let node = self.node(id);
                let kind = node.piece.kind();
                let start = out.len();
                for move_axis in axes_of(kind.slides()) {
                    if move_axis == axis {
                        continue;
                    }
                    if let Some(p) = Self::crossing(node.at, move_axis, axis, key)
                        && Self::is_between(axis, a, b, p)
                    {
                        let (lo, hi) = self.free_range(id, move_axis);
                        let t = along(move_axis, p);
                        if t > lo && t < hi && p != node.at {
                            self.push_unique(id, p, 0, start, out);
                        }
                    }
                }
                self.leaper_moves(id, out, |t| t == NONE);
                match kind {
                    Kind::Huygen => {
                        // It can land in between from the side, or along the
                        // line itself by jumping over the royal.
                        for move_axis in 0..2 {
                            if move_axis != axis
                                && let Some(p) = Self::crossing(node.at, move_axis, axis, key)
                                && self.graph.at(p) == NONE
                                && self.attacks(id, p, NONE)
                            {
                                out.push(Move::new(id, p, NONE));
                            }
                        }
                        if line_key(axis, node.at) == key {
                            let start = along(axis, b);
                            let sign = (along(axis, a) - start).signum();
                            let reach = steps.min(breadth.full_ray().max(LONG_WAY));
                            let most = match breadth {
                                Breadth::Complete => usize::MAX,
                                _ => 8,
                            };
                            let landings = (1..reach)
                                .map(|d| square_on(axis, key, start + sign * d))
                                .filter(|&p| self.graph.at(p) == NONE && self.attacks(id, p, NONE));
                            out.extend(landings.take(most).map(|p| Move::new(id, p, NONE)));
                        }
                    }
                    Kind::Rose => self.rose_moves(id, out, |t| t == NONE),
                    _ => {}
                }
                // Drop leaps that do not land in between.
                let mut i = start;
                while i < out.len() {
                    if Self::is_between(axis, a, b, out.0[i].mv.to) {
                        i += 1;
                    } else {
                        out.0.swap_remove(i);
                    }
                }
            }
        }
        for &id in self.list(us, Class::Pawn) {
            let node = self.node(id);
            let one = node.at.offset(0, us.forward());
            if self.graph.at(one) != NONE {
                continue;
            }
            if Self::is_between(axis, a, b, one) {
                self.push_pawn_move(Move::new(id, one, NONE), Promote::All, breadth, out);
            }
            if node.special {
                let two = one.offset(0, us.forward());
                if Self::is_between(axis, a, b, two) && self.graph.at(two) == NONE {
                    let mut mv = Move::new(id, two, NONE);
                    mv.kind = MoveKind::DoubleStep;
                    self.push_pawn_move(mv, Promote::All, breadth, out);
                }
            }
        }
    }

    // -- everything at once ----------------------------------------------------------------

    /// Candidate moves of every sort, legal or not.
    fn candidates(&self, info: &CheckInfo, breadth: Breadth) -> MoveList {
        let mut moves = MoveList::with_capacity(128);
        if info.in_check() && self.rules.must_avoid_check(self.turn()) {
            self.generate_evasions(info, breadth, &mut moves);
        } else {
            self.generate_captures(breadth, &mut moves);
            self.generate_quiets(breadth, &mut moves);
        }
        moves
    }

    /// Slides and prime jumps to all squares within a long distance.
    ///
    /// If any slide of a piece in a direction is legal, then normally the shortest
    /// one is, or else the one that blocks a check. It is different when an enemy
    /// huygen or rose is involved, since only some of the squares on its way block
    /// it. This list is for the case that nothing else was legal.
    fn long_slides(&self) -> MoveList {
        let us = self.turn();
        let mut moves = MoveList::default();
        for class in [Class::Slider, Class::Leaper] {
            for &id in self.list(us, class) {
                let node = self.node(id);
                let kind = node.piece.kind();
                for dir in slide_dirs(kind.slides()) {
                    let axis = dir / 2;
                    let sign = 1 - 2 * (dir as Coord & 1);
                    let (key, t) = (line_key(axis, node.at), along(axis, node.at));
                    for d in 1..=self.room(id, dir).min(LONG_WAY) {
                        moves.push(Move::new(id, square_on(axis, key, t + sign * d), NONE));
                    }
                }
                if kind == Kind::Huygen {
                    self.huygen_quiets(id, LONG_WAY, &mut moves);
                }
            }
        }
        moves
    }

    /// All legal candidate moves, for the root, tests and tools. Empty only if
    /// there is no legal move.
    pub fn legal_candidates(&mut self, breadth: Breadth) -> Vec<Move> {
        let info = self.check_info();
        let moves = self.candidates(&info, breadth);
        let mut out = self.legal_ones(&moves, &info);
        if out.is_empty() && info.irregular {
            out = self.legal_ones(&self.long_slides(), &info);
        }
        out
    }

    /// The legal moves of a list, each once.
    fn legal_ones(&mut self, moves: &MoveList, info: &CheckInfo) -> Vec<Move> {
        let mut seen = HashSet::with_capacity(moves.len());
        moves
            .0
            .iter()
            .map(|c| c.mv)
            .filter(|&mv| self.is_legal(mv, info) && seen.insert((mv.id, mv.to, mv.promo)))
            .collect()
    }

    /// Whether the side to move has any legal move at all.
    pub fn has_legal_move(&mut self) -> bool {
        let info = self.check_info();
        self.has_ordinary_move(&info)
            || info.irregular && {
                let moves = self.long_slides();
                moves.0.iter().any(|c| self.is_legal(c.mv, &info))
            }
    }

    /// The same in a hurry, for the search. Only wrong if an enemy huygen or rose
    /// is involved and the only legal moves are slides over some distance.
    pub(crate) fn has_ordinary_move(&mut self, info: &CheckInfo) -> bool {
        let us = self.turn();
        let mut moves = MoveList::default();
        if info.in_check() && self.rules.must_avoid_check(us) {
            self.generate_evasions(info, Breadth::Wide, &mut moves);
            return moves.0.iter().any(|c| self.is_legal(c.mv, info));
        }
        // The very first piece can move in nearly all positions, so do not generate
        // everything at once.
        let officers: Vec<Id> = self.officers(us).collect();
        for id in officers {
            moves.0.clear();
            self.shortest_moves(id, &mut moves);
            if moves.0.iter().any(|c| self.is_legal(c.mv, info)) {
                return true;
            }
        }
        moves.0.clear();
        self.pawn_captures(Breadth::Wide, &mut moves);
        self.pawn_quiets(Breadth::Wide, &mut moves);
        moves.0.iter().any(|c| self.is_legal(c.mv, info))
    }

    /// Moves of an officer, but of its slides only the shortest in each direction.
    /// If a slide is legal, then so is that one. Castling is left out, because it is
    /// only legal if the king can also step aside.
    fn shortest_moves(&self, id: Id, out: &mut MoveList) {
        let us = self.turn();
        let node = self.node(id);
        let kind = node.piece.kind();
        let accept = |t: Id| t == NONE || self.is_enemy(t, us) || self.is_obstacle(t);
        self.leaper_moves(id, out, accept);
        self.slider_captures(id, us, out);
        if kind.is_royal() {
            self.royal_slides(id, kind.slides(), Breadth::Wide, out);
            return;
        }
        for dir in slide_dirs(kind.slides()) {
            let (axis, n) = (dir / 2, node.link[dir]);
            if self.room(id, dir) > 0 {
                let sign = 1 - 2 * (dir as Coord & 1);
                let (key, t) = (line_key(axis, node.at), along(axis, node.at));
                out.push(Move::new(id, square_on(axis, key, t + sign), NONE));
            } else if n != NONE && self.is_obstacle(n) {
                out.push(Move::new(id, self.node(n).at, n));
            }
        }
        match kind {
            Kind::Huygen => {
                self.huygen_captures(id, out, |t| self.is_enemy(t, us));
                self.huygen_quiets(id, HUYGEN_QUIET_REACH, out);
            }
            Kind::Rose => self.rose_moves(id, out, accept),
            _ => {}
        }
    }

    /// Whether [`Breadth::Complete`] really means every legal move.
    pub fn is_countable(&self) -> bool {
        self.rules.border.is_within(Breadth::Complete.full_ray())
    }
}

/// Directions belonging to a set of axes.
#[inline(always)]
pub(crate) fn slide_dirs(slides: u8) -> impl Iterator<Item = Dir> {
    axes_of(slides).flat_map(|a| [2 * a, 2 * a + 1])
}

/// Axes contained in a bit mask.
#[inline(always)]
pub(crate) fn axes_of(mut mask: u8) -> impl Iterator<Item = usize> {
    std::iter::from_fn(move || {
        (mask != 0).then(|| {
            let axis = mask.trailing_zeros() as usize;
            mask &= mask - 1;
            axis
        })
    })
}

/// Number of positions reached after `depth` half-moves, counting every legal
/// move. Only makes sense if [`Position::is_countable`].
pub fn perft(pos: &mut Position, depth: u32) -> u64 {
    let moves = pos.legal_candidates(Breadth::Complete);
    if depth <= 1 {
        return if depth == 0 { 1 } else { moves.len() as u64 };
    }
    let mut n = 0;
    for mv in moves {
        pos.make(mv);
        n += perft(pos, depth - 1);
        pos.unmake();
    }
    n
}
