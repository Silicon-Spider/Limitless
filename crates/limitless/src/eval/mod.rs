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
use crate::geometry::{
    Coord, ORTHODOX_AXES, Square, along, line_key, orthodox_axis_between, square_on,
};
use crate::graph::{Id, NONE};
use crate::piece::{Color, KINDS, Kind, Piece, RIDER_AXES};
use crate::position::{Class, Position};
use crate::values::nominal;
use weights::{COUNT, S, Weights, offset};

/// Officer material, both sides together, at which a position counts fully as
/// middlegame.
const FULL_MIDDLEGAME: i32 = 7000;
/// The axis along which pawns move.
const COLUMNS: usize = 1;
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
    /// How much of a lead counts, out of [`FULL_SCALE`], if White or if Black is
    /// ahead.
    pub scale: [i32; 2],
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
        let lead = blend(total, self.phase);
        scaled(lead, self.scale[(lead < 0) as usize]) + self.fixed
    }
}

#[inline(always)]
fn blend(total: S, phase: i32) -> i32 {
    (total.mg * phase + total.eg * (PHASE_ONE - phase)) / PHASE_ONE
}

/// Scale of a lead that counts in full.
pub const FULL_SCALE: i32 = 64;

#[inline(always)]
fn scaled(lead: i32, scale: i32) -> i32 {
    lead * scale / FULL_SCALE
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
    /// Mean of the positions of all pawns, in doubled coordinates.
    center: Option<Square>,
}

impl PawnEntry {
    /// The same with all squares moved. The key does not depend on where on the
    /// infinite board the position is, so entries store squares relative to the
    /// origin of the position.
    fn moved(mut self, dx: Coord, dy: Coord) -> PawnEntry {
        for p in self.passers.iter_mut().flat_map(|p| p.iter_mut()) {
            p.at = p.at.offset(dx, dy);
        }
        self.center = self.center.map(|c| c.offset(2 * dx, 2 * dy));
        self
    }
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
            center: None,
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
            scale: [FULL_SCALE; 2],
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
        let origin = pos.origin();
        let entry = if !T::ON && self.pawns[slot].key == key {
            self.pawns[slot].moved(origin.x, origin.y)
        } else {
            let passers = Color::PLAYERS.map(|c| pass.pawn_structure(c));
            let entry = PawnEntry {
                key,
                score: pass.total,
                passers,
                center: pawn_center(pos),
            };
            self.pawns[slot] = entry.moved(-origin.x, -origin.y);
            entry
        };
        pass.total = entry.score;
        let (passers, center) = (entry.passers, entry.center);

        let focus = pass.focus(center);
        for side in Color::PLAYERS {
            pass.pawn_contacts(side);
            pass.officers(side, focus);
        }
        for side in Color::PLAYERS {
            pass.threats(side);
            pass.king_safety(side, center);
            pass.passers(side, &passers[side.index()]);
        }
        pass.add(pos.turn(), offset::tempo, 1);

        let phase = (pass.officers[0] + pass.officers[1]).min(FULL_MIDDLEGAME) * PHASE_ONE
            / FULL_MIDDLEGAME;
        let lead = blend(pass.total[0] - pass.total[1], phase);
        let ahead = if lead < 0 { Color::Black } else { Color::White };
        let fixed = self.roam.hunt(pos, &pass.officers);
        let score = scaled(lead, winning_chances(pos, ahead, &pass.officers)) + fixed;
        let mut tracer = pass.tracer;
        if T::ON {
            let scale = Color::PLAYERS.map(|c| winning_chances(pos, c, &pass.officers));
            tracer.finish(phase, scale, fixed);
        }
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
    /// Only guarded, and by no more enemy pawns than there are own pawns on the
    /// neighbouring files to help.
    candidate: bool,
}

const NEIGHBOUR_REACH: Coord = 5;
const DOUBLED_REACH: Coord = 4;

/// Distances to promotion in ten groups.
#[inline(always)]
const fn fine(distance: Coord) -> usize {
    match distance {
        ..=7 => distance as usize - 1,
        8..=10 => 7,
        11..=15 => 8,
        _ => 9,
    }
}

/// Distances to promotion in five groups.
#[inline(always)]
const fn coarse(distance: Coord) -> usize {
    match distance {
        ..=2 => 0,
        3..=4 => 1,
        5..=6 => 2,
        7..=10 => 3,
        _ => 4,
    }
}

/// Mean position of all pawns in doubled coordinates. Calculated from the
/// middle of the box around them, so that neither moving nor mirroring the
/// position makes a difference.
fn pawn_center(pos: &Position) -> Option<Square> {
    let all = || {
        Color::PLAYERS
            .into_iter()
            .flat_map(|c| pos.list(c, Class::Pawn))
            .map(|&id| pos.node(id).at)
    };
    let first = all().next()?;
    let (mut low, mut high, mut n) = (first, first, 0);
    for at in all() {
        low = Square::new(low.x.min(at.x), low.y.min(at.y));
        high = Square::new(high.x.max(at.x), high.y.max(at.y));
        n += 1;
    }
    let middle = Square::new(low.x + high.x, low.y + high.y);
    // The limit is out of reach in practice and keeps the sum from overflowing.
    let far = 1 << 40;
    let (mut x, mut y) = (0, 0);
    for at in all() {
        x += (2 * at.x - middle.x).clamp(-far, far);
        y += (2 * at.y - middle.y).clamp(-far, far);
    }
    Some(middle.offset(x / n, y / n))
}

/// How much of a lead is likely to be converted, out of [`FULL_SCALE`].
///
/// Without an edge to drive the king to, it takes more material to force mate
/// than on a chess board: a queen is not enough. So the last pawns, or the last
/// pieces beyond the bare minimum, are worth more than their own strength, and
/// a lead that cannot be turned into a mating force is worth little.
fn winning_chances(pos: &Position, ahead: Color, officers: &[i32; 2]) -> i32 {
    const PLENTY: i32 = 3000;
    let own = officers[ahead.index()];
    if own >= PLENTY || pos.list(ahead, Class::Pawn).len() > 3 {
        return FULL_SCALE;
    }
    let Some(needed) = pos.promotions_needed_to_mate(ahead) else {
        return FULL_SCALE;
    };
    let pawns = pos
        .list(ahead, Class::Pawn)
        .iter()
        .filter(|&&id| promotion_distance(pos, ahead, pos.node(id).at.y).is_some())
        .count();
    if pawns < needed {
        return 4;
    }
    if pawns > 0 {
        return match pawns - needed {
            0 => 34,
            1 => 52,
            _ => FULL_SCALE,
        };
    }
    // Enough to mate a lone king, but the defender will offer exchanges.
    let enough = if pos.rules.border.is_near() {
        500
    } else {
        1500
    };
    let surplus = own - officers[ahead.other().index()];
    (FULL_SCALE * surplus / enough).clamp(12, FULL_SCALE)
}

/// Squares to the nearest promotion rank ahead.
#[inline(always)]
fn promotion_distance(pos: &Position, side: Color, y: Coord) -> Option<Coord> {
    pos.rules.promotion[side.index()]
        .ranks
        .iter()
        .map(|r| (r - y) * side.forward())
        .filter(|&d| d > 0)
        .min()
}

impl PawnFeatures {
    /// Compares with every other pawn. Works for pawns anywhere.
    fn by_comparison(pos: &Position, us: Color, at: Square, distance: Coord) -> PawnFeatures {
        let forward = us.forward();
        let (mut chained, mut phalanx, mut near, mut doubled) = (false, false, false, false);
        let (mut helpers, mut guards, mut blocked) = (0, 0, false);
        for &o in pos.list(us, Class::Pawn) {
            let other = pos.node(o).at;
            let (dx, dy) = (other.x - at.x, (other.y - at.y) * forward);
            if dx.abs() == 1 {
                chained |= dy == -1;
                phalanx |= dx == 1 && dy == 0;
                near |= dy.abs() <= NEIGHBOUR_REACH;
                helpers += (-NEIGHBOUR_REACH <= dy && dy <= 0) as u32;
            } else if dx == 0 {
                doubled |= 0 < dy && dy <= DOUBLED_REACH;
            }
        }
        for &e in pos.list(us.other(), Class::Pawn) {
            let other = pos.node(e).at;
            let dy = (other.y - at.y) * forward;
            if 0 < dy && dy <= distance {
                match other.x - at.x {
                    -1 | 1 => guards += 1,
                    0 => blocked = true,
                    _ => {}
                }
            }
        }
        PawnFeatures {
            chained,
            phalanx,
            isolated: !near,
            doubled,
            stopped: blocked || guards > 0,
            candidate: !blocked && !doubled && guards > 0 && helpers >= guards,
        }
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
        let doubled = self.own[file] & ranks(1, DOUBLED_REACH) != 0;
        let way = ranks(1, distance.min(64));
        let blocked = self.enemy[file] & way != 0;
        let guards =
            (self.enemy[file - 1] & way).count_ones() + (self.enemy[file + 1] & way).count_ones();
        let behind = ranks(-NEIGHBOUR_REACH, 0);
        let helpers =
            (self.own[file - 1] & behind).count_ones() + (self.own[file + 1] & behind).count_ones();
        PawnFeatures {
            chained: beside & ranks(-1, -1) != 0,
            phalanx: self.own[file + 1] & ranks(0, 0) != 0,
            isolated: beside & ranks(-NEIGHBOUR_REACH, NEIGHBOUR_REACH) == 0,
            doubled,
            stopped: blocked || guards > 0,
            candidate: !blocked && !doubled && guards > 0 && helpers >= guards,
        }
    }
}

/// Lets the generic pass hand over what is not a count.
trait Finish {
    fn finish(&mut self, phase: i32, scale: [i32; 2], fixed: i32);
}
impl Finish for Silent {
    #[inline(always)]
    fn finish(&mut self, _: i32, _: [i32; 2], _: i32) {}
}
impl Finish for Trace {
    fn finish(&mut self, phase: i32, scale: [i32; 2], fixed: i32) {
        self.phase = phase;
        self.scale = scale;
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
            let distance = promotion_distance(pos, us, at.y);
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
            self.add(us, offset::pawn_distance + fine(distance), 1);
            if !f.stopped && !f.doubled {
                self.add(us, offset::passed + fine(distance), 1);
                let _ = passers.push(Passer { at, distance });
            } else if f.candidate {
                self.add(us, offset::candidate + coarse(distance), 1);
            }
        }
        passers
    }

    /// Marks what the pawns attack and protect.
    fn pawn_contacts(&mut self, us: Color) {
        let pos = self.pos;
        let royal = self.king_square(us.other());
        let ahead = 2 * COLUMNS + (us.forward() < 0) as usize;
        let mut blocked = [0; 2];
        for &id in pos.list(us, Class::Pawn) {
            let node = pos.node(id);
            let at = node.at;
            let front = node.link[ahead];
            if front != NONE && pos.graph.steps(COLUMNS, id, front) == 1 {
                let piece = pos.node(front).piece;
                if piece.is(us) {
                    blocked[0] += 1;
                } else if piece.kind() != Kind::Pawn {
                    blocked[1] += 1;
                }
            }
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
        for (what, n) in blocked.into_iter().enumerate() {
            self.add(us, offset::blocked_pawn + what, n);
        }
    }

    fn passers(&mut self, us: Color, passers: &Few<Passer, 6>) {
        let pos = self.pos;
        let ahead = 2 * COLUMNS + (us.forward() < 0) as usize;
        for p in passers.iter() {
            let front = pos.node(pos.graph.at(p.at)).link[ahead];
            let free = match front {
                NONE => Coord::MAX,
                n => (pos.node(n).at.y - p.at.y).abs() - 1,
            };
            if free >= p.distance {
                self.add(us, offset::clear_way + coarse(p.distance), 1);
                if self.runs_away(us, p) {
                    self.add(us, offset::runaway, 1);
                }
            } else if free == 0 && !pos.node(front).piece.is(us) {
                self.add(us, offset::blocked_passer, 1);
            }
            let goal = p.at.offset(0, us.forward() * p.distance);
            for (i, side) in [us, us.other()].into_iter().enumerate() {
                if let Some(k) = self.king_square(side) {
                    let d = k.chebyshev(goal).min(8);
                    self.add(us, offset::passer_king + i, d as i32);
                }
            }
        }
    }

    /// Whether a passed pawn with a clear way promotes before any enemy piece
    /// can get there. Only decided when no slider is around, since those need no
    /// time to arrive.
    fn runs_away(&self, us: Color, p: &Passer) -> bool {
        let pos = self.pos;
        let them = us.other();
        let far_reaching = [Kind::Huygen, Kind::Rose, Kind::RoyalQueen];
        if !pos.list(them, Class::Slider).is_empty()
            || far_reaching.iter().any(|&k| pos.count(them, k) > 0)
        {
            return false;
        }
        let goal = p.at.offset(0, us.forward() * p.distance);
        let moves = p.distance + (pos.turn() == them) as Coord;
        [Class::Leaper, Class::Royal]
            .into_iter()
            .flat_map(|class| pos.list(them, class))
            .all(|&id| {
                let node = pos.node(id);
                let leaps = node.piece.kind().leaps();
                let reach = leaps.iter().map(|&(dx, dy)| dx.abs().max(dy.abs()));
                node.at.chebyshev(goal) > reach.max().unwrap_or(0) as Coord * moves
            })
    }

    // -- officers --------------------------------------------------------------

    /// The king of a side. If there are several royals, always the same one,
    /// whatever order they are listed in.
    #[inline(always)]
    fn king(&self, side: Color) -> Option<Id> {
        self.pos.royals(side).iter().copied().min()
    }

    #[inline(always)]
    fn king_square(&self, side: Color) -> Option<Square> {
        self.king(side).map(|k| self.pos.node(k).at)
    }

    /// Where the fighting is, or will be: half way between the middle of the
    /// kings and the middle of the pawns. In coordinates multiplied by four, so
    /// that nothing has to be rounded and mirrored positions get mirrored
    /// results.
    fn focus(&self, pawns: Option<Square>) -> Square {
        let kings = match (
            self.king_square(Color::White),
            self.king_square(Color::Black),
        ) {
            (Some(a), Some(b)) => Some(Square::new(a.x + b.x, a.y + b.y)),
            (Some(k), None) | (None, Some(k)) => Some(Square::new(2 * k.x, 2 * k.y)),
            (None, None) => None,
        };
        let (a, b) = match (kings, pawns) {
            (Some(a), Some(b)) => (a, b),
            (Some(a), None) | (None, Some(a)) => (a, a),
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
        let royal = self.king_square(them);
        let own_royal = self.king_square(us);
        let mut bishops = [false; 2];
        // Closeness to the enemy king, to the own king, and distances from the
        // scene of action.
        let (mut hunters, mut guards, mut remote, mut aside) = (0, 0, 0, 0);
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
                    let closeness = |k: Option<Square>| match k {
                        Some(k) => 8 * attack_units(kind) as Coord / (node.at.chebyshev(k) + 3),
                        None => 0,
                    };
                    hunters += closeness(royal);
                    guards += closeness(own_royal);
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
                // Compare with the scene of action in its finer coordinates.
                let at = Square::new(4 * node.at.x, 4 * node.at.y);
                if class == Class::Leaper && kind != Kind::Huygen {
                    remote += (at.chebyshev(focus) / 4 - 5).clamp(0, 14);
                } else if class == Class::Slider {
                    let mut nearest = Coord::MAX;
                    for axis in 0..ORTHODOX_AXES {
                        if slides >> axis & 1 == 1 {
                            let d = (line_key(axis, at) - line_key(axis, focus)).abs();
                            nearest = nearest.min(d);
                        }
                    }
                    aside += (nearest / 4 - 3).clamp(0, 14);
                }
                if bears_on_king && class != Class::Royal {
                    self.units[them.index()] += attack_units(kind);
                }
            }
        }
        self.add(us, offset::near_enemy, hunters as i32);
        self.add(us, offset::near_own, guards as i32);
        self.add(us, offset::remote, remote as i32);
        self.add(us, offset::aside, aside as i32);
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
        let mut open = 0;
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
                    let what = Self::seen_by(us, pos.node(n).piece);
                    let far = match pos.graph.steps(axis, id, n) {
                        1 => 0,
                        2..=3 => 1,
                        4..=7 => 2,
                        _ => 3,
                    };
                    self.add(us, offset::ray + 4 * what + far, 1);
                }
            }
            if let Some(k) = royal {
                bears |= self.passes_king(id, axis, k);
            }
        }
        self.add(us, offset::open_ray, open);
        bears
    }

    /// Groups of pieces a slider can run into.
    #[inline(always)]
    fn seen_by(us: Color, piece: Piece) -> usize {
        let officer = (piece.kind() != Kind::Pawn) as usize;
        if piece.is(us) {
            officer
        } else if piece.is(us.other()) {
            2 + officer
        } else {
            4
        }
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
        let (mut loose, mut contested) = (0, 0);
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
                } else {
                    contested += 1;
                }
            }
        }
        self.add(us, offset::loose, loose);
        self.add(us, offset::contested, contested);
    }

    fn king_safety(&mut self, us: Color, pawns: Option<Square>) {
        let pos = self.pos;
        let them = us.other();
        let Some(king) = self.king(us) else {
            return;
        };
        let node = pos.node(king);
        let hostile = self.slides[them.index()];
        let (mut guard, mut pinned) = (0, 0);
        for dir in 0..2 * pos.graph.axes() {
            let axis = dir / 2;
            let ordinary = axis < ORTHODOX_AXES;
            let exposed = hostile >> axis & 1 == 1;
            let n = node.link[dir];
            if n == NONE {
                if ordinary && exposed {
                    self.add(us, offset::king_ray, 1);
                }
                continue;
            }
            let piece = pos.node(n).piece;
            let own = piece.is(us);
            if ordinary {
                let steps = pos.graph.steps(axis, king, n);
                guard += (own && steps == 1) as i32;
                let what = if own {
                    match steps {
                        1 => 1 + (piece.kind() != Kind::Pawn) as usize,
                        2..=3 => 3,
                        _ => 4,
                    }
                } else {
                    5 + (steps > 3) as usize
                };
                // Pieces that attack along the line are checks, not shelter.
                let attacks = piece.is(them) && piece.kind().slides() >> axis & 1 == 1;
                if exposed && !attacks {
                    self.add(us, offset::king_ray + what, 1);
                }
            }
            if own && exposed && piece.kind() != Kind::Pawn {
                let behind = pos.graph.next(n, dir);
                if behind != NONE {
                    let q = pos.node(behind).piece;
                    pinned += (q.is(them) && q.kind().slides() >> axis & 1 == 1) as i32;
                }
            }
        }
        self.add(us, offset::king_guard, guard);
        self.add(us, offset::pinned, pinned);
        if let Some(p) = pawns {
            let at = Square::new(2 * node.at.x, 2 * node.at.y);
            let distance = (at.chebyshev(p) / 2 - 3).clamp(0, 12);
            self.add(us, offset::king_remote, distance as i32);
        }
        let units = self.units[us.index()] + self.safe_checks(us, king);
        let danger = match units {
            0..=15 => units,
            16..=17 => 16,
            18..=20 => 17,
            21..=24 => 18,
            _ => 19,
        };
        self.add(us, offset::king_danger + danger as usize, 1);
    }

    /// Attack units for checks the enemy could give next move without losing
    /// the piece. Compound pieces can arrive with one kind of movement and give
    /// check with the other.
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
                let leaps = kind.leaps();
                let mut found = slides != 0 && view.check_by_slide(pos, id, slides, safe);
                if !found && !leaps.is_empty() {
                    let compound = slides != 0;
                    let near = node.at.chebyshev(view.at) <= 2 * crate::piece::MAX_LEAP;
                    // Jump, then check by jumping or sliding.
                    found = (near || compound)
                        && leaps.iter().any(|&(dx, dy)| {
                            let to = node.at.offset(dx as Coord, dy as Coord);
                            (kind.leaps_by(view.at.x - to.x, view.at.y - to.y)
                                || compound && view.is_seen_from(to, slides))
                                && pos.may_land(to, them)
                                && safe(to)
                        });
                    // Slide next to the king, then check by jumping.
                    found |= !found
                        && compound
                        && leaps.iter().any(|&(dx, dy)| {
                            let to = view.at.offset(dx as Coord, dy as Coord);
                            orthodox_axis_between(node.at, to)
                                .is_some_and(|axis| slides >> axis & 1 == 1)
                                && pos.may_land(to, them)
                                && pos.attacks(id, to, NONE)
                                && safe(to)
                        });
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

    /// Whether a piece on `s` would see the king along one of its lines.
    #[inline(always)]
    fn is_seen_from(&self, s: Square, slides: u8) -> bool {
        s != self.at
            && orthodox_axis_between(s, self.at).is_some_and(|axis| {
                let t = along(axis, s);
                slides >> axis & 1 == 1 && self.low[axis] < t && t < self.high[axis]
            })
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
/// Below this many squares each one taken away counts [`CLOSING_IN`] times more.
const CLOSE: i32 = 40;
const CLOSING_IN: i32 = 6;
/// What every square counts by which a hunter is closer to the prey than
/// [`FAR`]. It has to be a bonus for being near, not a penalty for being far,
/// or else an army that is far away would rather give up a piece for a draw.
/// The king has to walk the whole way himself and is needed for almost every
/// mate; sliders help from afar. The values were found with `lab mates`: with
/// less, armies enjoy the space they control and never get around to the mate.
const FAR: Coord = 40;
const PULL_KING: i32 = 15;
const PULL_LEAPER: i32 = 8;
const PULL_SLIDER: i32 = 1;
/// The same for the distance of the prey from a corner in which it can be mated,
/// where that decides everything. Room must not count then: the king has to be
/// let out of the wrong corner to be driven to the right one.
const PULL_CORNER: i32 = 30;

/// Bishops that all stand on one colour, helped only by leapers, can mate a king
/// at the edge of the board in the corners of their colour only. Returns how far
/// the king is from the nearest one, if that is the situation.
fn distance_to_mating_corner(pos: &Position, hunter: Color, king: Square) -> Option<Coord> {
    let border = &pos.rules.border;
    if !border.is_near() {
        return None;
    }
    let mut shades = [false; 2];
    for &id in pos.list(hunter, Class::Slider) {
        if pos.kind(id) != Kind::Bishop {
            return None;
        }
        shades[pos.node(id).at.shade()] = true;
    }
    let shade = match shades {
        [true, false] => 0,
        [false, true] => 1,
        _ => return None,
    };
    [border.left, border.right]
        .into_iter()
        .flat_map(|x| [border.bottom, border.top].map(|y| Square::new(x, y)))
        .filter(|c| c.shade() == shade)
        // Walking along the edge takes as many steps as the king has files (or
        // ranks) to go, so both count.
        .map(|c| (c.x - king.x).abs() + (c.y - king.y).abs())
        .min()
}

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
            let mut bonus = match distance_to_mating_corner(pos, hunter, k) {
                Some(distance) => PULL_CORNER * (FAR - distance).max(0) as i32,
                None => {
                    let room = self.room(pos, *king, prey);
                    let area = (SIDE * SIDE) as i32;
                    area - room + CLOSING_IN * (CLOSE - room).max(0)
                }
            };
            for id in pos.officers(hunter) {
                let node = pos.node(id);
                let kind = node.piece.kind();
                let pull = if kind.is_royal() {
                    PULL_KING
                } else if kind.slides() == 0 {
                    PULL_LEAPER
                } else {
                    PULL_SLIDER
                };
                bonus += pull * (FAR - node.at.chebyshev(k)).max(0) as i32;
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
