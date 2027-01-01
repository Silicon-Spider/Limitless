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

mod hunt;
mod pawns;
mod view;
pub mod weights;

use crate::few::Few;
use crate::geometry::{AXES, Coord, ORTHODOX_AXES, Square, along, line_key, orthodox_axis_between};
use crate::graph::{Id, NONE};
use crate::piece::{Color, KINDS, Kind, Piece};
use crate::position::{Class, Position};
use crate::values::nominal;
use hunt::Roam;
use pawns::{PawnFeatures, PawnMap, coarse, fine};
use view::KingView;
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
    let (mg, eg, phase) = (total.mg as i64, total.eg as i64, phase as i64);
    ((mg * phase + eg * (PHASE_ONE as i64 - phase)) / PHASE_ONE as i64) as i32
}

/// Scale of a lead that counts in full.
pub const FULL_SCALE: i32 = 64;

#[inline(always)]
fn scaled(lead: i32, scale: i32) -> i32 {
    (lead as i64 * scale as i64 / FULL_SCALE as i64) as i32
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

/// What the pawn cache remembers. The key does not depend on where on the infinite
/// board the position is, so squares are relative to the origin of the position.
#[derive(Clone, Copy)]
struct PawnEntry {
    key: u64,
    score: [S; 2],
    /// Pawns that no enemy pawn can stop.
    passers: [Few<(i16, i16), 24>; 2],
    /// Mean of the positions of all pawns, in doubled coordinates.
    center: Option<Square>,
}

impl PawnEntry {
    /// `None` if something does not fit, in which case it is simply not remembered.
    fn new(
        key: u64,
        score: [S; 2],
        passers: &[Vec<Square>; 2],
        center: Option<Square>,
        origin: Square,
    ) -> Option<PawnEntry> {
        let mut entry = PawnEntry {
            key,
            score,
            passers: [Few::default(); 2],
            center: center.map(|c| c.offset(-2 * origin.x, -2 * origin.y)),
        };
        for (short, list) in entry.passers.iter_mut().zip(passers) {
            for p in list {
                let x = i16::try_from(p.x - origin.x).ok()?;
                let y = i16::try_from(p.y - origin.y).ok()?;
                if !short.push((x, y)) {
                    return None;
                }
            }
        }
        Some(entry)
    }
}

const PAWN_CACHE: usize = 1 << 12;

/// The evaluation function together with its caches. One per thread.
pub struct Evaluator {
    weights: Weights,
    marks: Vec<Mark>,
    passers: [Vec<Square>; 2],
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
            passers: Default::default(),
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
        let key = pos.state().pawn_key;
        let slot = key as usize % PAWN_CACHE;
        let origin = pos.origin();
        let entry = &self.pawns[slot];
        let mut passers = std::mem::take(&mut self.passers);
        passers.iter_mut().for_each(Vec::clear);
        let center;
        if !T::ON && entry.key == key {
            pass.total = entry.score;
            center = entry.center.map(|c| c.offset(2 * origin.x, 2 * origin.y));
            for (list, short) in passers.iter_mut().zip(&entry.passers) {
                let squares = short.iter();
                list.extend(squares.map(|&(x, y)| origin.offset(x.into(), y.into())));
            }
        } else {
            for (side, list) in Color::PLAYERS.into_iter().zip(&mut passers) {
                pass.pawn_structure(side, list);
            }
            center = pawns::center(pos);
            if let Some(e) = PawnEntry::new(key, pass.total, &passers, center, origin) {
                self.pawns[slot] = e;
            }
        }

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
        self.passers = passers;
        (score, tracer)
    }
}

/// How many pawns `side` can do without and still mate the enemy's lone king in the
/// end. Negative if it cannot even if all of them promote. `None` if mating a lone
/// king is not what the game is about.
fn pawns_to_spare(pos: &Position, side: Color) -> Option<i32> {
    let needed = pos.promotions_needed_to_mate(side)? as i32;
    let distance = |id: &Id| pawns::promotion_distance(pos, side, pos.node(*id).at.y);
    let pawns = pos.list(side, Class::Pawn).iter().filter_map(distance);
    Some(pawns.count() as i32 - needed)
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
    let pawns = pos.list(ahead, Class::Pawn).len();
    if own >= PLENTY || pawns > 3 {
        return FULL_SCALE;
    }
    let Some(spare) = pawns_to_spare(pos, ahead) else {
        return FULL_SCALE;
    };
    let theirs = officers[ahead.other().index()];
    // Compare the table at the end of what `lab texel` prints.
    let near = pos.rules.border.is_near();
    match spare {
        ..0 => 4,
        // Nobody is left who could offer an exchange.
        _ if theirs == 0 && pawns == 0 => FULL_SCALE,
        // Enough to mate a lone king, but the last pieces will be exchanged.
        _ if pawns == 0 => {
            let (enough, most) = if near { (900, 48) } else { (PLENTY, 40) };
            (FULL_SCALE * (own - theirs) / enough).clamp(12, most)
        }
        0 => 34,
        1 if !near => 52,
        _ => FULL_SCALE,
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

/// Which part of a line lies within the block of nine squares around a king: first
/// and last position along the line, relative to the king's. Indexed by axis and by
/// the difference of the line's key from the king's, plus three. Nothing if the
/// first is greater than the last.
const AROUND_KING: [[(i8, i8); 7]; AXES] = {
    let mut table = [[(1, -1); 7]; AXES];
    let mut axis = 0;
    while axis < AXES {
        let mut i = 0;
        while i < 9 {
            let s = Square::new(i / 3 - 1, i % 3 - 1);
            let entry = &mut table[axis][(line_key(axis, s) + 3) as usize];
            let t = along(axis, s) as i8;
            if entry.0 > entry.1 {
                *entry = (t, t);
            } else if t < entry.0 {
                entry.0 = t;
            } else if t > entry.1 {
                entry.1 = t;
            }
            i += 1;
        }
        axis += 1;
    }
    table
};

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
    fn pawn_structure(&mut self, us: Color, passers: &mut Vec<Square>) {
        let pos = self.pos;
        let can_promote =
            !pos.promotions(us).is_empty() && !pos.rules.promotion[us.index()].ranks.is_empty();
        let map = PawnMap::new(pos, us);
        for &id in pos.list(us, Class::Pawn) {
            self.add(us, offset::material + Kind::Pawn.index(), 1);
            let at = pos.node(id).at;
            let distance = pawns::promotion_distance(pos, us, at.y);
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
                passers.push(at);
            } else if f.candidate {
                self.add(us, offset::candidate + coarse(distance), 1);
            }
        }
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
                        mark.attackers = mark.attackers.saturating_add(1);
                        mark.by_pawn = true;
                        mark.cheapest = nominal(Kind::Pawn);
                    } else {
                        mark.defenders = mark.defenders.saturating_add(1);
                    }
                }
            }
            // It attacks a square next to the king.
            if let Some(k) = royal
                && (at.x - k.x).abs() <= 2
                && (at.y + us.forward() - k.y).abs() <= 1
            {
                self.units[us.other().index()] += attack_units(Kind::Pawn);
            }
        }
        for (what, n) in blocked.into_iter().enumerate() {
            self.add(us, offset::blocked_pawn + what, n);
        }
    }

    fn passers(&mut self, us: Color, passers: &[Square]) {
        let pos = self.pos;
        let ahead = 2 * COLUMNS + (us.forward() < 0) as usize;
        for &at in passers {
            let Some(distance) = pawns::promotion_distance(pos, us, at.y) else {
                continue;
            };
            let front = pos.node(pos.graph.at(at)).link[ahead];
            let free = match front {
                NONE => Coord::MAX,
                n => (pos.node(n).at.y - at.y).abs() - 1,
            };
            let goal = at.offset(0, us.forward() * distance);
            if free >= distance {
                self.add(us, offset::clear_way + coarse(distance), 1);
                if self.runs_away(us, goal, distance) {
                    self.add(us, offset::runaway, 1);
                }
            } else if free == 0 && !pos.node(front).piece.is(us) {
                self.add(us, offset::blocked_passer, 1);
            }
            for (i, side) in [us, us.other()].into_iter().enumerate() {
                if let Some(k) = self.king_square(side) {
                    let d = k.chebyshev(goal).min(8);
                    self.add(us, offset::passer_king + i, d as i32);
                }
            }
        }
    }

    /// Whether a passed pawn with a clear way promotes before any enemy piece
    /// can get there. Only decided if they all have to walk: what slides, or jumps
    /// at great distances, needs no time to arrive.
    fn runs_away(&self, us: Color, goal: Square, distance: Coord) -> bool {
        let pos = self.pos;
        let them = us.other();
        let quick = |&id: &Id| {
            let kind = pos.kind(id);
            kind.slides() != 0 || matches!(kind, Kind::Huygen | Kind::Rose)
        };
        if !pos.list(them, Class::Slider).is_empty()
            || pos.list(them, Class::Leaper).iter().any(quick)
            || pos.list(them, Class::Royal).iter().any(quick)
        {
            return false;
        }
        let moves = distance + (pos.turn() == them) as Coord;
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
            (None, None) => self.corners(),
        };
        Square::new(a.x + b.x, a.y + b.y)
    }

    /// Two opposite corners of the box around all pieces, in doubled coordinates.
    #[cold]
    fn corners(&self) -> (Square, Square) {
        let pos = self.pos;
        let mut all = pos.on_board().map(|id| pos.node(id).at);
        let first = all.next().unwrap_or(Square::new(0, 0));
        let (low, high) = all.fold((first, first), |(low, high), at| {
            (
                Square::new(low.x.min(at.x), low.y.min(at.y)),
                Square::new(high.x.max(at.x), high.y.max(at.y)),
            )
        });
        (
            Square::new(2 * low.x, 2 * low.y),
            Square::new(2 * high.x, 2 * high.y),
        )
    }

    #[inline(always)]
    fn mark(&mut self, target: Id, us: Color, value: i32) {
        let piece = self.pos.node(target).piece;
        let mark = &mut self.marks[target as usize];
        if piece.is(us) {
            mark.defenders = mark.defenders.saturating_add(1);
        } else {
            if mark.attackers == 0 || value < mark.cheapest {
                mark.cheapest = value;
            }
            mark.attackers = mark.attackers.saturating_add(1);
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
                    bears_on_king = royal.is_some_and(|k| self.reaches_king(id, k));
                }
                // Compare with the scene of action in its finer coordinates.
                let at = Square::new(4 * node.at.x, 4 * node.at.y);
                if class == Class::Leaper && kind != Kind::Huygen {
                    remote += (at.chebyshev(focus) / 4 - 5).clamp(0, 14);
                } else if class == Class::Slider {
                    let far = |d: Coord| d.clamp(-1000, 1000);
                    let away = Square::new(far(at.x - focus.x), far(at.y - focus.y));
                    let mut nearest = Coord::MAX;
                    for axis in 0..AXES {
                        if slides >> axis & 1 == 1 {
                            nearest = nearest.min(line_key(axis, away).abs());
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
        let aside = line_key(axis, node.at) - line_key(axis, king);
        if aside.abs() > 3 {
            return false;
        }
        let (first, last) = AROUND_KING[axis][(aside + 3) as usize];
        if first > last {
            return false;
        }
        let from = along(axis, node.at) - along(axis, king);
        let nearest = from.clamp(first.into(), last.into());
        let distance = (nearest - from).abs();
        let n = node.link[2 * axis + (nearest < from) as usize];
        distance == 0
            || n == NONE
            || (along(axis, self.pos.node(n).at) - along(axis, node.at)).abs() >= distance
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
                let piece = pos.node(target).piece;
                free += (!piece.is(us) && piece.kind() != Kind::Void) as i32;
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

    /// Whether a huygen or rose attacks a square next to the king.
    #[cold]
    fn reaches_king(&self, id: Id, king: Square) -> bool {
        (-1..=1).any(|dx| (-1..=1).any(|dy| self.pos.attacks(id, king.offset(dx, dy), NONE)))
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

/// Convenience for tests and tools.
pub fn evaluate(pos: &Position) -> i32 {
    Evaluator::new().evaluate(pos)
}
