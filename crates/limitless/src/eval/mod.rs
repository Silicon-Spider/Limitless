//! Static evaluation.
//!
//! On a board without edges or centre, much of what orthodox evaluation is made
//! of loses its meaning. There are no central squares, no rim, and a rook on an
//! open file attacks infinitely many squares of no importance. What remains
//! meaningful is how the pieces relate to *each other*, and that is what the
//! neighbour graph provides cheaply: one pass over all pieces visits every link
//! once and establishes who attacks and who protects whom. Threats, loose
//! pieces, pins, exposed kings and congestion all follow from it.
//!
//! The score is a weighted sum of counts (see [`weights`]), blended between a
//! middlegame and an endgame value by the amount of material left. Because it
//! is linear, the same code can report the counts instead of the score, which
//! is all the Texel tuner needs.

pub mod weights;

use crate::few::Few;
use crate::geometry::{Coord, ORTHODOX_AXES, Square, along, line_key, square_on};
use crate::graph::{Id, NONE};
use crate::piece::{Color, KINDS, Kind, RIDER_AXES, leapers_by_offset};
use crate::position::{Class, Position};
use crate::values::nominal;
use weights::{COUNT, S, Weights, offset};

/// Officer material, both sides together, at which a position counts fully as
/// middlegame.
const FULL_MIDDLEGAME: i32 = 7000;
/// Resolution of the game phase.
const PHASE_ONE: i32 = 256;

/// Receives the feature counts of an evaluation.
pub trait Tracer {
    const ON: bool;
    fn add(&mut self, side: usize, index: usize, count: i32);
}

/// Used in play; compiles to nothing.
pub struct Silent;

impl Tracer for Silent {
    const ON: bool = false;
    #[inline(always)]
    fn add(&mut self, _: usize, _: usize, _: i32) {}
}

/// Feature counts of one position, for tuning.
#[derive(Clone)]
pub struct Trace {
    /// Counts per side and weight.
    pub counts: [[i32; COUNT]; 2],
    /// Game phase, 0 (endgame) to 256 (middlegame).
    pub phase: i32,
    /// Part of the score that does not depend on the weights, White's view.
    pub fixed: i32,
}

impl Tracer for Trace {
    const ON: bool = true;
    fn add(&mut self, side: usize, index: usize, count: i32) {
        self.counts[side][index] += count;
    }
}

impl Trace {
    /// Reproduces the evaluation from the counts, White's view.
    pub fn score(&self, w: &Weights) -> i32 {
        let mut total = S::default();
        for (i, &weight) in w.as_slice().iter().enumerate() {
            total += weight * (self.counts[0][i] - self.counts[1][i]);
        }
        blend(total, self.phase) + self.fixed
    }
}

#[inline(always)]
fn blend(total: S, phase: i32) -> i32 {
    (total.mg * phase + total.eg * (PHASE_ONE - phase)) / PHASE_ONE
}

/// What the pass over all pieces found out about one piece.
#[derive(Clone, Copy, Default)]
struct Mark {
    attackers: u8,
    defenders: u8,
    by_pawn: bool,
    /// Nominal value of the cheapest attacker.
    cheapest: i32,
}

/// A pawn that no enemy pawn can stop, with its distance to promotion.
#[derive(Clone, Copy, Default, Debug, PartialEq)]
struct Passer {
    at: Square,
    distance: Coord,
}

#[derive(Clone, Copy)]
struct PawnEntry {
    key: u64,
    score: [S; 2],
    passers: [Few<Passer, 6>; 2],
}

const PAWN_CACHE: usize = 1 << 12;

/// The evaluation function together with its caches. One per thread.
pub struct Evaluator {
    weights: Weights,
    marks: Vec<Mark>,
    pawns: Vec<PawnEntry>,
    roam: Roam,
}

impl Default for Evaluator {
    fn default() -> Self {
        Self::new()
    }
}

impl Evaluator {
    pub fn new() -> Evaluator {
        Evaluator::with_weights(weights::DEFAULT)
    }

    pub fn with_weights(weights: Weights) -> Evaluator {
        let empty = PawnEntry {
            key: !0,
            score: [S::default(); 2],
            passers: [Few::default(); 2],
        };
        Evaluator {
            weights,
            marks: Vec::new(),
            pawns: vec![empty; PAWN_CACHE],
            roam: Roam::default(),
        }
    }

    /// Score in centipawns from the point of view of the side to move.
    pub fn evaluate(&mut self, pos: &Position) -> i32 {
        let white = self.run(pos, Silent).0;
        if pos.turn() == Color::White {
            white
        } else {
            -white
        }
    }

    /// Feature counts of a position.
    pub fn trace(&mut self, pos: &Position) -> Trace {
        let empty = Trace {
            counts: [[0; COUNT]; 2],
            phase: 0,
            fixed: 0,
        };
        self.run(pos, empty).1
    }

    fn run<T: Tracer + Finish>(&mut self, pos: &Position, tracer: T) -> (i32, T) {
        let mut marks = std::mem::take(&mut self.marks);
        marks.clear();
        marks.resize(pos.graph.id_bound(), Mark::default());
        let mut pass = Pass {
            pos,
            w: &self.weights,
            total: [S::default(); 2],
            marks: &mut marks,
            units: [0; 2],
            slides: [0; 2],
            officers: [0; 2],
            tracer,
        };

        // Pawns, from the cache if possible.
        let key = pos.state().pawn_key ^ pos.rules_key();
        let slot = key as usize % PAWN_CACHE;
        let passers = if !T::ON && self.pawns[slot].key == key {
            let e = &self.pawns[slot];
            pass.total = e.score;
            e.passers
        } else {
            let passers = Color::PLAYERS.map(|c| pass.pawn_structure(c));
            self.pawns[slot] = PawnEntry {
                key,
                score: pass.total,
                passers,
            };
            passers
        };

        let focus = pass.focus();
        for side in Color::PLAYERS {
            pass.pawn_contacts(side);
            pass.officers(side, focus);
        }
        for side in Color::PLAYERS {
            pass.threats(side);
            pass.king(side);
            pass.passers(side, &passers[side.index()]);
        }
        pass.add(pos.turn(), offset::tempo, 1);

        let phase = (pass.officers[0] + pass.officers[1]).min(FULL_MIDDLEGAME) * PHASE_ONE
            / FULL_MIDDLEGAME;
        let mut score = blend(pass.total[0] - pass.total[1], phase);
        let fixed = self.roam.hunt(pos, &pass.officers);
        score += fixed;
        let mut tracer = pass.tracer;
        tracer.finish(phase, fixed);
        self.marks = marks;
        (score, tracer)
    }
}

/// How a pawn relates to the other pawns.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct PawnFeatures {
    /// Protected by a pawn.
    chained: bool,
    /// A pawn stands to its right on the same rank.
    phalanx: bool,
    /// No own pawn on a neighbouring file within a few ranks.
    isolated: bool,
    /// Another own pawn is close in front.
    doubled: bool,
    /// An enemy pawn stands on the way to promotion or guards it.
    stopped: bool,
}

const NEIGHBOUR_REACH: Coord = 5;
const DOUBLED_REACH: Coord = 4;

impl PawnFeatures {
    /// Compares with every other pawn. Works for pawns anywhere.
    fn by_comparison(pos: &Position, us: Color, at: Square, distance: Coord) -> PawnFeatures {
        let forward = us.forward();
        let mut f = PawnFeatures {
            chained: false,
            phalanx: false,
            isolated: true,
            doubled: false,
            stopped: false,
        };
        for &o in pos.list(us, Class::Pawn) {
            let other = pos.node(o).at;
            let (dx, dy) = (other.x - at.x, (other.y - at.y) * forward);
            if dx.abs() == 1 {
                f.chained |= dy == -1;
                f.phalanx |= dx == 1 && dy == 0;
                f.isolated &= dy.abs() > NEIGHBOUR_REACH;
            } else if dx == 0 {
                f.doubled |= 0 < dy && dy <= DOUBLED_REACH;
            }
        }
        f.stopped = pos.list(us.other(), Class::Pawn).iter().any(|&e| {
            let other = pos.node(e).at;
            let dy = (other.y - at.y) * forward;
            (other.x - at.x).abs() <= 1 && 0 < dy && dy <= distance
        });
        f
    }
}

/// The pawns as one bit mask of ranks per file, which answers the same
/// questions without comparing pairs. Only possible if all pawns fit into a
/// window of 64 by 64 squares, which they do in practice.
struct PawnMap {
    left: Coord,
    /// Rank from which advancement is counted, seen from the side in question.
    base: Coord,
    forward: Coord,
    /// Own and enemy pawns, with an empty file on either side.
    own: [u64; 66],
    enemy: [u64; 66],
}

impl PawnMap {
    fn new(pos: &Position, us: Color) -> Option<PawnMap> {
        let (own, enemy) = (pos.list(us, Class::Pawn), pos.list(us.other(), Class::Pawn));
        let (mut left, mut right) = (Coord::MAX, Coord::MIN);
        let (mut bottom, mut top) = (Coord::MAX, Coord::MIN);
        for &id in own.iter().chain(enemy) {
            let at = pos.node(id).at;
            left = left.min(at.x);
            right = right.max(at.x);
            bottom = bottom.min(at.y);
            top = top.max(at.y);
        }
        if own.is_empty() || right - left >= 64 || top - bottom >= 64 {
            return None;
        }
        let forward = us.forward();
        let mut map = PawnMap {
            left,
            base: if forward > 0 { bottom } else { top },
            forward,
            own: [0; 66],
            enemy: [0; 66],
        };
        for (list, own_side) in [(own, true), (enemy, false)] {
            for &id in list {
                let (file, rank) = map.locate(pos.node(id).at);
                let files = if own_side {
                    &mut map.own
                } else {
                    &mut map.enemy
                };
                files[file] |= 1 << rank;
            }
        }
        Some(map)
    }

    #[inline(always)]
    fn locate(&self, at: Square) -> (usize, u32) {
        (
            (at.x - self.left + 1) as usize & 127,
            ((at.y - self.base) * self.forward) as u32 & 63,
        )
    }

    #[inline(always)]
    fn features(&self, at: Square, distance: Coord) -> PawnFeatures {
        let (file, rank) = self.locate(at);
        // Ranks from `low` to `high`, relative to the pawn, cut off at the edges
        // of the window, beyond which there are no pawns.
        let ranks = |low: Coord, high: Coord| -> u64 {
            let low = (rank as Coord + low).max(0);
            let high = (rank as Coord + high).min(63);
            if low > high {
                0
            } else {
                (!0u64 >> (63 - (high - low))) << low
            }
        };
        let beside = self.own[file - 1] | self.own[file + 1];
        let ahead = self.enemy[file - 1] | self.enemy[file] | self.enemy[file + 1];
        PawnFeatures {
            chained: beside & ranks(-1, -1) != 0,
            phalanx: self.own[file + 1] & ranks(0, 0) != 0,
            isolated: beside & ranks(-NEIGHBOUR_REACH, NEIGHBOUR_REACH) == 0,
            doubled: self.own[file] & ranks(1, DOUBLED_REACH) != 0,
            stopped: ahead & ranks(1, distance.min(64)) != 0,
        }
    }
}

/// Lets the generic pass hand over what is not a count.
trait Finish {
    fn finish(&mut self, phase: i32, fixed: i32);
}
impl Finish for Silent {
    #[inline(always)]
    fn finish(&mut self, _: i32, _: i32) {}
}
impl Finish for Trace {
    fn finish(&mut self, phase: i32, fixed: i32) {
        self.phase = phase;
        self.fixed = fixed;
    }
}

struct Pass<'a, T> {
    pos: &'a Position,
    w: &'a Weights,
    total: [S; 2],
    marks: &'a mut [Mark],
    /// Attack units collected against each side's king.
    units: [i32; 2],
    /// Union of the axes each side's sliders move along.
    slides: [u8; 2],
    /// Nominal value of each side's officers.
    officers: [i32; 2],
    tracer: T,
}

/// Weight classes of victims.
#[inline(always)]
fn class_of(kind: Kind) -> usize {
    match kind {
        Kind::Pawn => 0,
        Kind::Rook | Kind::Knightrider | Kind::Archbishop | Kind::Centaur => 2,
        Kind::Queen | Kind::Chancellor | Kind::Amazon => 3,
        _ => 1,
    }
}

/// Contribution of a piece that bears on the enemy king.
#[inline(always)]
const fn attack_units(kind: Kind) -> i32 {
    const UNITS: [i32; KINDS] = {
        let mut t = [2; KINDS];
        t[Kind::Pawn as usize] = 1;
        t[Kind::Rook as usize] = 3;
        t[Kind::Hawk as usize] = 3;
        t[Kind::Knightrider as usize] = 3;
        t[Kind::Centaur as usize] = 3;
        t[Kind::Archbishop as usize] = 4;
        t[Kind::Chancellor as usize] = 4;
        t[Kind::Queen as usize] = 4;
        t[Kind::Amazon as usize] = 5;
        t
    };
    UNITS[kind as usize]
}

impl<T: Tracer> Pass<'_, T> {
    #[inline(always)]
    fn add(&mut self, side: Color, index: usize, count: i32) {
        self.total[side.index()] += self.w.as_slice()[index] * count;
        if T::ON {
            self.tracer.add(side.index(), index, count);
        }
    }

    // -- pawns ---------------------------------------------------------------

    /// Squares to the nearest promotion rank ahead.
    #[inline(always)]
    fn promotion_distance(&self, side: Color, y: Coord) -> Option<Coord> {
        self.pos.rules.promotion[side.index()]
            .ranks
            .iter()
            .map(|r| (r - y) * side.forward())
            .filter(|&d| d > 0)
            .min()
    }

    /// Everything about pawns that depends on nothing but pawns.
    fn pawn_structure(&mut self, us: Color) -> Few<Passer, 6> {
        let mut passers = Few::default();
        let pos = self.pos;
        let can_promote =
            !pos.promotions(us).is_empty() && !pos.rules.promotion[us.index()].ranks.is_empty();
        let map = PawnMap::new(pos, us);
        for &id in pos.list(us, Class::Pawn) {
            self.add(us, offset::material + Kind::Pawn.index(), 1);
            let at = pos.node(id).at;
            let distance = self.promotion_distance(us, at.y);
            let f = match &map {
                Some(m) => m.features(at, distance.unwrap_or(0)),
                None => PawnFeatures::by_comparison(pos, us, at, distance.unwrap_or(0)),
            };
            self.add(us, offset::chained, f.chained as i32);
            self.add(us, offset::phalanx, f.phalanx as i32);
            self.add(us, offset::isolated, f.isolated as i32);
            self.add(us, offset::doubled, f.doubled as i32);
            let Some(distance) = distance else {
                self.add(us, offset::spent, can_promote as i32);
                continue;
            };
            if !can_promote {
                continue;
            }
            let step = (distance - 1).min(7) as usize;
            self.add(us, offset::pawn_distance + step, 1);
            if !f.stopped && !f.doubled {
                self.add(us, offset::passed + step, 1);
                let _ = passers.push(Passer { at, distance });
            }
        }
        passers
    }

    /// Marks what the pawns attack and protect.
    fn pawn_contacts(&mut self, us: Color) {
        let pos = self.pos;
        let royal = pos.royals(us.other()).first().map(|&k| pos.node(k).at);
        for &id in pos.list(us, Class::Pawn) {
            let at = pos.node(id).at;
            for dx in [-1, 1] {
                let to = at.offset(dx, us.forward());
                let target = pos.graph.at(to);
                if target != NONE {
                    let hostile = !pos.node(target).piece.is(us);
                    let mark = &mut self.marks[target as usize];
                    if hostile {
                        mark.attackers += 1;
                        mark.by_pawn = true;
                        mark.cheapest = nominal(Kind::Pawn);
                    } else {
                        mark.defenders += 1;
                    }
                }
            }
            if let Some(k) = royal
                && (at.x - k.x).abs() <= 1
                && (at.y + us.forward() - k.y).abs() <= 1
            {
                self.units[us.other().index()] += attack_units(Kind::Pawn);
            }
        }
    }

    fn passers(&mut self, us: Color, passers: &Few<Passer, 6>) {
        let pos = self.pos;
        for p in passers.iter() {
            let front = p.at.offset(0, us.forward());
            let blocker = pos.graph.at(front);
            if blocker != NONE && !pos.node(blocker).piece.is(us) {
                self.add(us, offset::blocked_passer, 1);
            }
            let goal = p.at.offset(0, us.forward() * p.distance);
            for (i, side) in [us, us.other()].into_iter().enumerate() {
                if let Some(&k) = pos.royals(side).first() {
                    let d = pos.node(k).at.chebyshev(goal).min(8);
                    self.add(us, offset::passer_king + i, d as i32);
                }
            }
        }
    }

    // -- officers --------------------------------------------------------------

    /// Where the fighting is, or will be: half way between the kings, or at the
    /// only king. In doubled coordinates, so that nothing has to be rounded and
    /// mirrored positions get mirrored results.
    fn focus(&self) -> Square {
        let king = |side: Color| self.pos.royals(side).first().map(|&k| self.pos.node(k).at);
        let (a, b) = match (king(Color::White), king(Color::Black)) {
            (Some(a), Some(b)) => (a, b),
            (Some(k), None) | (None, Some(k)) => (k, k),
            (None, None) => (Square::new(0, 0), Square::new(0, 0)),
        };
        Square::new(a.x + b.x, a.y + b.y)
    }

    #[inline(always)]
    fn mark(&mut self, target: Id, us: Color, value: i32) {
        let piece = self.pos.node(target).piece;
        let mark = &mut self.marks[target as usize];
        if piece.is(us) {
            mark.defenders += 1;
        } else {
            if mark.attackers == 0 || value < mark.cheapest {
                mark.cheapest = value;
            }
            mark.attackers += 1;
        }
    }

    fn officers(&mut self, us: Color, focus: Square) {
        let pos = self.pos;
        let them = us.other();
        let royal = pos.royals(them).first().map(|&k| pos.node(k).at);
        let mut bishops = [false; 2];
        for class in [Class::Slider, Class::Leaper, Class::Royal] {
            for &id in pos.list(us, class) {
                let node = pos.node(id);
                let kind = node.piece.kind();
                let value = nominal(kind);
                let slides = kind.slides();
                let mut bears_on_king = false;
                if class != Class::Royal {
                    self.add(us, offset::material + kind.index(), 1);
                    self.officers[us.index()] += value;
                    if matches!(kind, Kind::Bishop | Kind::Archbishop) {
                        bishops[node.at.shade()] = true;
                    }
                }
                if slides != 0 {
                    bears_on_king |= self.slides(id, slides, value, us, royal);
                }
                if !kind.leaps().is_empty() {
                    bears_on_king |= self.leaps(id, kind, value, us, royal);
                }
                if matches!(kind, Kind::Huygen | Kind::Rose) {
                    self.irregular_contacts(id, value, us);
                }
                if class == Class::Leaper && slides == 0 && kind != Kind::Huygen {
                    let doubled = Square::new(2 * node.at.x, 2 * node.at.y);
                    let distance = (doubled.chebyshev(focus) / 2 - 5).clamp(0, 14);
                    self.add(us, offset::remote, distance as i32);
                }
                if bears_on_king && class != Class::Royal {
                    self.units[them.index()] += attack_units(kind);
                }
            }
        }
        if bishops == [true; 2] {
            self.add(us, offset::bishop_pair, 1);
        }
    }

    /// Visits the neighbours of a slider. Returns whether it bears on the
    /// squares around the enemy king.
    #[inline(always)]
    fn slides(&mut self, id: Id, slides: u8, value: i32, us: Color, royal: Option<Square>) -> bool {
        let pos = self.pos;
        self.slides[us.index()] |= slides;
        let node = pos.node(id);
        let (mut open, mut congested) = (0, 0);
        let mut bears = false;
        let mut mask = slides;
        while mask != 0 {
            let axis = mask.trailing_zeros() as usize;
            mask &= mask - 1;
            for dir in [2 * axis, 2 * axis + 1] {
                let n = node.link[dir];
                if n == NONE {
                    open += 1;
                } else {
                    self.mark(n, us, value);
                    if pos.graph.steps(axis, id, n) == 1 && pos.node(n).piece.is(us) {
                        congested += 1;
                    }
                }
            }
            if let Some(k) = royal {
                bears |= self.passes_king(id, axis, k);
            }
        }
        self.add(us, offset::open_ray, open);
        self.add(us, offset::congested, congested);
        bears
    }

    /// Whether the line of family `axis` through a slider touches a square next
    /// to the king and nothing blocks it on the way there.
    #[inline(always)]
    fn passes_king(&self, id: Id, axis: usize, king: Square) -> bool {
        let node = self.pos.node(id);
        let aside = (line_key(axis, node.at) - line_key(axis, king)).abs();
        let reach = if axis < 2 {
            1
        } else if axis < 4 {
            2
        } else {
            3
        };
        if aside > reach {
            return false;
        }
        let (t, tk) = (along(axis, node.at), along(axis, king));
        let distance = (tk - t).abs();
        let n = node.link[2 * axis + (tk < t) as usize];
        n == NONE || (along(axis, self.pos.node(n).at) - t).abs() >= distance - 1
    }

    /// Visits the squares a leaper attacks.
    #[inline(always)]
    fn leaps(&mut self, id: Id, kind: Kind, value: i32, us: Color, royal: Option<Square>) -> bool {
        let pos = self.pos;
        let at = pos.node(id).at;
        let bounded = pos.is_bounded();
        // Most leapers are too far from the king for any of their jumps to
        // matter to it.
        let king = royal.filter(|&k| at.chebyshev(k) <= crate::piece::MAX_LEAP + 1);
        let mut free = 0;
        let mut bears = false;
        for &(dx, dy) in kind.leaps() {
            let to = at.offset(dx as Coord, dy as Coord);
            let target = pos.graph.at(to);
            if target == NONE {
                free += (!bounded || pos.rules.border.contains(to)) as i32;
            } else {
                self.mark(target, us, value);
                free += !pos.node(target).piece.is(us) as i32;
            }
            if let Some(k) = king {
                bears |= to.chebyshev(k) <= 1;
            }
        }
        if !kind.is_royal() {
            self.add(us, offset::leaps, free);
        }
        bears
    }

    /// Huygens and roses do not move along simple lines.
    #[cold]
    fn irregular_contacts(&mut self, id: Id, value: i32, us: Color) {
        let pos = self.pos;
        if pos.node(id).piece.kind() == Kind::Rose {
            pos.rose_contacts(id, |target| self.mark(target, us, value));
        } else {
            for dir in 0..4 {
                if let Some((target, _)) = pos.huygen_blocker(id, dir) {
                    self.mark(target, us, value);
                }
            }
        }
    }

    // -- relations -----------------------------------------------------------------

    fn threats(&mut self, us: Color) {
        let pos = self.pos;
        let mut loose = 0;
        for class in [Class::Pawn, Class::Slider, Class::Leaper] {
            for &id in pos.list(us, class) {
                let m = self.marks[id as usize];
                if m.attackers == 0 {
                    loose += (m.defenders == 0 && class != Class::Pawn) as i32;
                    continue;
                }
                let kind = pos.node(id).piece.kind();
                let victim = class_of(kind);
                if m.by_pawn {
                    self.add(us, offset::pawn_attack + victim, 1);
                } else if m.defenders == 0 {
                    self.add(us, offset::hanging + victim, 1);
                } else if m.cheapest + 80 < nominal(kind) {
                    self.add(us, offset::outclassed + victim - 1, 1);
                }
            }
        }
        self.add(us, offset::loose, loose);
    }

    fn king(&mut self, us: Color) {
        let pos = self.pos;
        let them = us.other();
        let Some(&king) = pos.royals(us).first() else {
            return;
        };
        let node = pos.node(king);
        let hostile = self.slides[them.index()];
        let (mut open, mut guard, mut pinned) = (0, 0, 0);
        for dir in 0..2 * pos.graph.axes() {
            let axis_bit = 1 << (dir / 2);
            let n = node.link[dir];
            if n == NONE {
                open += (hostile & axis_bit & !RIDER_AXES != 0) as i32;
                continue;
            }
            let piece = pos.node(n).piece;
            if !piece.is(us) {
                continue;
            }
            if dir < 8 && pos.graph.steps(dir / 2, king, n) == 1 {
                guard += 1;
            }
            let behind = pos.graph.next(n, dir);
            if hostile & axis_bit != 0 && behind != NONE {
                let q = pos.node(behind).piece;
                if q.is(them) && q.kind().slides() & axis_bit != 0 && piece.kind() != Kind::Pawn {
                    pinned += 1;
                }
            }
        }
        self.add(us, offset::king_open, open);
        self.add(us, offset::king_guard, guard);
        self.add(us, offset::pinned, pinned);
        let units = self.units[us.index()] + self.safe_checks(us, king);
        self.add(us, offset::king_danger + units.clamp(0, 15) as usize, 1);
    }

    /// Attack units for checks the enemy could give next move without losing
    /// the piece.
    fn safe_checks(&self, us: Color, king: Id) -> i32 {
        let pos = self.pos;
        let them = us.other();
        let view = KingView::new(pos, king);
        let mut units = 0;
        for class in [Class::Slider, Class::Leaper] {
            for &id in pos.list(them, class) {
                let node = pos.node(id);
                let kind = node.piece.kind();
                let slides = kind.slides();
                let safe = |s: Square| !pos.is_square_attacked(s, us, NONE);
                let mut found = slides != 0 && view.check_by_slide(pos, id, slides, safe);
                if !found && !kind.leaps().is_empty() {
                    let reach = 2 * crate::piece::MAX_LEAP;
                    if node.at.chebyshev(view.at) <= reach {
                        found = kind.leaps().iter().any(|&(dx, dy)| {
                            let to = node.at.offset(dx as Coord, dy as Coord);
                            leapers_by_offset(view.at.x - to.x, view.at.y - to.y) >> kind.index()
                                & 1
                                == 1
                                && pos.may_land(to, them)
                                && safe(to)
                        });
                    }
                }
                if found {
                    units += 1 + attack_units(kind) / 2;
                }
            }
        }
        units
    }
}

/// A king with the lines through it, and from how far away it can be seen along
/// each.
struct KingView {
    id: Id,
    at: Square,
    low: [Coord; ORTHODOX_AXES],
    high: [Coord; ORTHODOX_AXES],
}

impl KingView {
    fn new(pos: &Position, id: Id) -> KingView {
        let mut v = KingView {
            id,
            at: pos.node(id).at,
            low: [0; ORTHODOX_AXES],
            high: [0; ORTHODOX_AXES],
        };
        for axis in 0..ORTHODOX_AXES {
            (v.low[axis], v.high[axis]) = pos.free_range(id, axis);
        }
        v
    }

    /// Whether a slider can go to a square from which it would check the king
    /// along a line, and which satisfies `accept`.
    #[inline(always)]
    fn check_by_slide(
        &self,
        pos: &Position,
        id: Id,
        slides: u8,
        accept: impl Fn(Square) -> bool,
    ) -> bool {
        if slides & RIDER_AXES != 0 {
            return pos.any_crossing(id, slides, self.id, accept);
        }
        let from = pos.node(id).at;
        let (x, y) = (from.x, from.y);
        let (kx, ky) = (self.at.x, self.at.y);
        let (sum, difference) = (kx + ky, kx - ky);
        let mut axes = slides;
        while axes != 0 {
            let axis = axes.trailing_zeros() as usize;
            axes &= axes - 1;
            let (lo, hi) = pos.free_range(id, axis);
            // Where our line of travel meets the king's rank, file and
            // diagonals, as a position along our line. Two diagonals may meet
            // between squares.
            let meets: [Option<Coord>; ORTHODOX_AXES] = match axis {
                0 => [None, Some(kx), Some(difference + y), Some(sum - y)],
                1 => [Some(ky), None, Some(x - difference), Some(sum - x)],
                2 => {
                    let twice = sum + x - y;
                    [
                        Some(ky + x - y),
                        Some(kx),
                        None,
                        (twice & 1 == 0).then_some(twice >> 1),
                    ]
                }
                _ => {
                    let twice = difference + x + y;
                    [
                        Some(x + y - ky),
                        Some(kx),
                        (twice & 1 == 0).then_some(twice >> 1),
                        None,
                    ]
                }
            };
            for (view, t) in meets.into_iter().enumerate() {
                if slides >> view & 1 == 0 {
                    continue;
                }
                let Some(t) = t else { continue };
                if t <= lo || t >= hi {
                    continue;
                }
                let s = square_on(axis, line_key(axis, from), t);
                let v = along(view, s);
                if self.low[view] < v
                    && v < self.high[view]
                    && s != from
                    && pos.in_bounds(s)
                    && accept(s)
                {
                    return true;
                }
            }
        }
        false
    }
}

// ---------------------------------------------------------------------------
// Hunting a lone king
// ---------------------------------------------------------------------------

/// Measures how much room a lone king has, and rewards the hunters for taking
/// it away.
///
/// There is no edge to drive the king to, so a mating net has to be built in the
/// open. What all nets have in common is that the king runs out of squares.
/// The measure used here is literally that: starting from the king, how many
/// squares of the surrounding window can it still walk to without stepping into
/// an attack? A rook standing on the next rank cuts the window in half, a
/// second one on the other side leaves a corridor, a world border acts as a
/// wall by itself, and bishops, hawks or anything else count for exactly what
/// they take away.
#[derive(Default)]
struct Roam {
    seen: Vec<bool>,
    queue: Vec<(i8, i8)>,
}

const WINDOW: i64 = 6;
const SIDE: usize = 2 * WINDOW as usize + 1;

impl Roam {
    /// Bonus for the side that hunts a lone king, from White's point of view.
    fn hunt(&mut self, pos: &Position, officers: &[i32; 2]) -> i32 {
        for prey in Color::PLAYERS {
            let hunter = prey.other();
            let [king] = pos.royals(prey) else { continue };
            if officers[prey.index()] > 0 || officers[hunter.index()] < nominal(Kind::Rook) {
                continue;
            }
            if !pos.rules.must_avoid_check(prey) {
                continue;
            }
            let k = pos.node(*king).at;
            let room = self.room(pos, *king, prey);
            // Squares taken away count more the fewer are left.
            let area = (SIDE * SIDE) as i32;
            let mut bonus = 2 * (area - room) + if room < 40 { 6 * (40 - room) } else { 0 };
            // Short-range pieces and the king have to come close to help.
            for id in pos.officers(hunter) {
                let node = pos.node(id);
                let short = node.piece.kind().slides() == 0;
                let d = node.at.chebyshev(k).min(40) as i32;
                bonus -= if short { 5 * d } else { d };
            }
            return if hunter == Color::White {
                bonus
            } else {
                -bonus
            };
        }
        0
    }

    fn room(&mut self, pos: &Position, king: Id, prey: Color) -> i32 {
        let hunter = prey.other();
        let node = pos.node(king);
        let k = node.at;
        self.seen.clear();
        self.seen.resize(SIDE * SIDE, false);
        self.queue.clear();
        self.queue.push((0, 0));
        self.seen[SIDE * SIDE / 2] = true;
        let mut count = 0;
        let mut head = 0;
        while head < self.queue.len() {
            let (x, y) = self.queue[head];
            head += 1;
            count += 1;
            for &(dx, dy) in &crate::piece::KING_LEAPS {
                let (nx, ny) = (x + dx, y + dy);
                if (nx as i64).abs() > WINDOW || (ny as i64).abs() > WINDOW {
                    continue;
                }
                let i = (ny as i64 + WINDOW) as usize * SIDE + (nx as i64 + WINDOW) as usize;
                if self.seen[i] {
                    continue;
                }
                self.seen[i] = true;
                let s = k.offset(nx as Coord, ny as Coord);
                let occupant = pos.graph.at(s);
                let blocked = occupant != NONE && !pos.node(occupant).piece.is(hunter);
                if !blocked
                    && pos.rules.border.contains(s)
                    && !pos.is_square_attacked(s, hunter, king)
                {
                    self.queue.push((nx, ny));
                }
            }
        }
        count
    }
}

/// Convenience for tests and tools.
pub fn evaluate(pos: &Position) -> i32 {
    Evaluator::new().evaluate(pos)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The fast pawn code must agree with the obvious one.
    #[test]
    fn pawn_masks_equal_pairwise_comparison() {
        let mut compared = 0;
        for line in include_str!("../../tests/data/site_moves.txt")
            .lines()
            .filter(|l| !l.starts_with('#'))
        {
            let pos = Position::from_icn(line.split('\t').next().unwrap()).unwrap();
            for us in Color::PLAYERS {
                let Some(map) = PawnMap::new(&pos, us) else {
                    continue;
                };
                for &id in pos.list(us, Class::Pawn) {
                    let at = pos.node(id).at;
                    for distance in [0, 1, 3, 9, 200] {
                        assert_eq!(
                            map.features(at, distance),
                            PawnFeatures::by_comparison(&pos, us, at, distance),
                            "{line} {at}"
                        );
                        compared += 1;
                    }
                }
            }
        }
        assert!(compared > 3000, "{compared}");
        // Pawns too far apart for the masks still work.
        let pos = Position::from_icn("w (8|1) K0,0|k9,9|P0,2|P1,2|P500,3|p0,5").unwrap();
        assert!(PawnMap::new(&pos, Color::White).is_none());
        assert!(PawnFeatures::by_comparison(&pos, Color::White, Square::new(0, 2), 6).stopped);
        evaluate(&pos);
    }
}
