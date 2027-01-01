//! Choosing quiet destinations for sliding pieces.
//!
//! See [`crate::movegen`] for the idea: of the infinitely many squares on an open
//! ray, those matter from which the slider would *see* another piece along a
//! different line, with nothing in between.
//!
//! Both sides of that question are answered from links alone. The slider can
//! travel until it meets its neighbour, and a target can be seen from as far as
//! *its* neighbour in that direction. What remains is to compute where the two
//! lines cross and compare four numbers.

use crate::geometry::{
    AXES, Coord, Crossing, ORTHODOX_AXES, Square, along, line_key, orthodox_axis_between, square_on,
};
use crate::graph::{Id, NONE};
use crate::movegen::{Breadth, Candidate, MoveList, axes_of};
use crate::piece::Kind;
use crate::position::{Class, Move, Position};
use crate::search::params::sp;
use crate::values::nominal;

/// A piece worth attacking or protecting, with the lines through it. Or an empty
/// square worth guarding; then the id is [`NONE`].
pub(crate) struct Target {
    pub id: Id,
    pub at: Square,
    value: i32,
    /// Not protected (enemy) or in need of protection (own).
    loose: bool,
    key: [Coord; AXES],
    /// Open interval along each line from which the piece can be seen.
    low: [Coord; AXES],
    high: [Coord; AXES],
}

impl Target {
    /// What attacking (or protecting) the piece achieves for an attacker of a
    /// given price.
    #[inline(always)]
    pub fn merit(&self, price: i32) -> i32 {
        if self.loose {
            self.value
        } else {
            (self.value - price).max(0)
        }
    }
}

/// The squares between one of our pieces and a slider that attacks it.
pub(crate) struct Attack {
    axis: usize,
    key: Coord,
    /// Open interval along the line.
    low: Coord,
    high: Coord,
}

/// What sliders can achieve by going somewhere.
#[derive(Default)]
pub(crate) struct Aims {
    pub targets: Vec<Target>,
    pub attacks: Vec<Attack>,
}

/// Squares already chosen on one line of travel. Indexed by the low bits of the
/// position along the line; clashes are resolved by searching.
struct Chosen {
    start: usize,
    slots: [u16; 64],
}

impl Chosen {
    /// Adds a slide to position `t` unless the square is already on the list, in
    /// which case the merits add up: attacking two pieces at once is a fork.
    #[inline(always)]
    fn add(&mut self, id: Id, axis: usize, key: Coord, t: Coord, merit: i32, out: &mut MoveList) {
        let slot = t as usize % self.slots.len();
        let i = self.slots[slot] as usize;
        let list = &mut out.0;
        if i != 0 {
            let c = &mut list[self.start + i - 1];
            if along(axis, c.mv.to) == t {
                c.merit += merit;
                return;
            }
            if let Some(c) = list[self.start..]
                .iter_mut()
                .find(|c| along(axis, c.mv.to) == t)
            {
                c.merit += merit;
                return;
            }
        } else {
            self.slots[slot] = (list.len() - self.start + 1) as u16;
        }
        list.push(Candidate {
            mv: Move::new(id, square_on(axis, key, t), NONE),
            merit,
        });
    }
}

impl Position {
    /// Pieces that the side to move may want to attack or protect, squares that it
    /// may want to guard, and attacks that it may want to block.
    pub(crate) fn aims(&self, breadth: Breadth) -> Aims {
        let us = self.turn();
        let them = us.other();
        if breadth == Breadth::Complete {
            return Aims::default(); // everything is generated already
        }
        let mut targets = Vec::with_capacity(48);
        let mut attacks = Vec::new();
        for id in self.officers(them) {
            let kind = self.kind(id);
            // A royal is worth attacking whether protected or not.
            if kind.is_royal() {
                targets.push(self.piece_as_target(id, sp::check_merit(), true));
            } else {
                let loose = !self.is_piece_attacked(id, them);
                targets.push(self.piece_as_target(id, nominal(kind), loose));
            }
        }
        for &id in self.list(them, Class::Pawn) {
            // Attacking a protected pawn from afar achieves nothing.
            let loose = !self.is_piece_attacked(id, them);
            if loose || breadth == Breadth::Root {
                targets.push(self.piece_as_target(id, nominal(Kind::Pawn), loose));
            }
            if breadth != Breadth::Narrow {
                self.guard_promotion(id, &mut targets);
            }
        }
        for id in self.pieces(us) {
            let kind = self.kind(id);
            let attacked = !kind.is_royal() && self.is_piece_attacked(id, them);
            let value = if attacked { nominal(kind) / 4 } else { 0 };
            let wanted = match breadth {
                Breadth::Narrow => attacked,
                Breadth::Wide => attacked || kind != Kind::Pawn && !self.is_piece_attacked(id, us),
                _ => true,
            };
            if wanted {
                targets.push(self.piece_as_target(id, value, true));
            }
            if breadth == Breadth::Narrow {
                continue;
            }
            if kind == Kind::Pawn {
                self.guard_promotion(id, &mut targets);
            } else if attacked {
                self.find_attacks(id, &mut attacks);
            }
        }
        Aims { targets, attacks }
    }

    fn piece_as_target(&self, id: Id, value: i32, loose: bool) -> Target {
        let at = self.node(id).at;
        let mut t = Target {
            id,
            at,
            value,
            loose,
            key: [0; AXES],
            low: [0; AXES],
            high: [0; AXES],
        };
        for axis in 0..self.graph.axes() {
            t.key[axis] = line_key(axis, at);
            (t.low[axis], t.high[axis]) = self.free_range(id, axis);
        }
        t
    }

    /// If a pawn is about to promote, the squares in front of it are worth guarding
    /// for both sides. How much is hard to tell, so nothing is said about it.
    #[inline(always)]
    fn guard_promotion(&self, id: Id, targets: &mut Vec<Target>) {
        let node = self.node(id);
        let side = node.piece.color();
        let forward = side.forward();
        for steps in 1..=2 {
            if self.promotes(side, node.at.y + steps * forward) {
                for d in 1..=steps {
                    let at = node.at.offset(0, d * forward);
                    if self.graph.at(at) != NONE {
                        break;
                    }
                    targets.push(self.square_as_target(at));
                }
                break;
            }
        }
    }

    #[cold]
    fn square_as_target(&self, at: Square) -> Target {
        let mut t = Target {
            id: NONE,
            at,
            value: 0,
            loose: true,
            key: [0; AXES],
            low: [0; AXES],
            high: [0; AXES],
        };
        for axis in 0..self.graph.axes() {
            let (up, down) = self.graph.neighbours(axis, at);
            let place = |id: Id, none: Coord| match id {
                NONE => none,
                _ => along(axis, self.node(id).at),
            };
            t.key[axis] = line_key(axis, at);
            (t.low[axis], t.high[axis]) = (place(down, Coord::MIN), place(up, Coord::MAX));
        }
        t
    }

    /// Lines on which an enemy slider attacks a piece from a distance.
    fn find_attacks(&self, id: Id, attacks: &mut Vec<Attack>) {
        let node = self.node(id);
        let them = node.piece.color().other();
        for dir in 0..2 * self.graph.axes() {
            let (axis, n) = (dir / 2, node.link[dir]);
            if n == NONE {
                continue;
            }
            let attacker = self.node(n);
            if !attacker.piece.is(them) || attacker.piece.kind().slides() >> axis & 1 == 0 {
                continue;
            }
            let (a, b) = (along(axis, node.at), along(axis, attacker.at));
            if (a - b).abs() > 1 {
                attacks.push(Attack {
                    axis,
                    key: line_key(axis, node.at),
                    low: a.min(b),
                    high: a.max(b),
                });
            }
        }
    }

    /// Candidate squares for the sliding part of all pieces of the side to move.
    pub(crate) fn slider_quiets(&self, breadth: Breadth, aims: &Aims, out: &mut MoveList) {
        let us = self.turn();
        let royals: Vec<Square> = self
            .royals(us.other())
            .iter()
            .map(|&r| self.node(r).at)
            .collect();
        let mut worthwhile: Vec<(&Target, i32)> = Vec::with_capacity(aims.targets.len());
        for class in [Class::Slider, Class::Leaper, Class::Royal] {
            for &id in self.list(us, class) {
                let kind = self.kind(id);
                let slides = kind.slides();
                if slides == 0 {
                    continue;
                }
                if class == Class::Royal {
                    self.royal_slides(id, slides, breadth, out);
                    continue;
                }
                let price = nominal(kind);
                worthwhile.clear();
                worthwhile.extend(aims.targets.iter().filter_map(|t| {
                    let merit = t.merit(price);
                    (t.id != id && (merit > 0 || breadth != Breadth::Narrow)).then_some((t, merit))
                }));
                for axis in axes_of(slides) {
                    let attacks = &aims.attacks;
                    self.slides_along(id, kind, axis, breadth, &worthwhile, attacks, &royals, out);
                }
            }
        }
    }

    /// Destinations of one slider on one line, both ways.
    #[inline(always)]
    #[allow(clippy::too_many_arguments)]
    fn slides_along(
        &self,
        id: Id,
        kind: Kind,
        axis: usize,
        breadth: Breadth,
        targets: &[(&Target, i32)],
        attacks: &[Attack],
        royals: &[Square],
        out: &mut MoveList,
    ) {
        let node = self.node(id);
        let from = node.at;
        let (key, here) = (line_key(axis, from), along(axis, from));
        let mut chosen = Chosen {
            start: out.len(),
            slots: [0; 64],
        };

        // Short rays completely; on long ones the first few squares and the one
        // in front of the next piece.
        let rooms = [self.room(id, 2 * axis), self.room(id, 2 * axis + 1)];
        for (i, &room) in rooms.iter().enumerate() {
            let sign = 1 - 2 * i as Coord;
            let n = node.link[2 * axis + i];
            let steps = if room <= breadth.full_ray() {
                room
            } else {
                breadth.steps()
            };
            for d in 1..=steps {
                chosen.add(id, axis, key, here + sign * d, 0, out);
            }
            if room > steps && n != NONE {
                chosen.add(id, axis, key, here + sign * room, 0, out);
            }
        }
        // Squares between these two (exclusive) can be reached.
        let high = here.saturating_add(rooms[0]).saturating_add(1);
        let low = here.saturating_sub(rooms[1]).saturating_sub(1);
        let longest = rooms[0].max(rooms[1]);
        if longest > breadth.full_ray() {
            for view in axes_of(kind.slides()) {
                if view == axis {
                    continue;
                }
                let crossing = Crossing::new(from, axis, view);
                for &(target, merit) in targets {
                    if let Some((t, v)) = crossing.at(target.key[view])
                        && low < t
                        && t < high
                        && t != here
                        && target.low[view] < v
                        && v < target.high[view]
                    {
                        chosen.add(id, axis, key, t, merit, out);
                    }
                }
                // Lines next to an enemy royal: they fence it in.
                if view < ORTHODOX_AXES {
                    let reach = if breadth == Breadth::Narrow { 1 } else { 2 };
                    for &royal in royals {
                        let k = line_key(view, royal);
                        for offset in 1..=reach {
                            for k in [k - offset, k + offset] {
                                if let Some((t, _)) = crossing.at(k)
                                    && low < t
                                    && t < high
                                    && t != here
                                {
                                    chosen.add(id, axis, key, t, 0, out);
                                }
                            }
                        }
                    }
                }
            }
        } else {
            // All squares are there already; only the merits are missing.
            for view in axes_of(kind.slides()) {
                if view == axis {
                    continue;
                }
                let crossing = Crossing::new(from, axis, view);
                for &(target, merit) in targets.iter().filter(|t| t.1 > 0) {
                    if let Some((t, v)) = crossing.at(target.key[view])
                        && low < t
                        && t < high
                        && t != here
                        && target.low[view] < v
                        && v < target.high[view]
                    {
                        chosen.add(id, axis, key, t, merit, out);
                    }
                }
            }
        }
        // Squares where the slider would stand in the way of an attack, on lines that
        // are not its own. (On its own lines it protects the piece from there.)
        for attack in attacks {
            if attack.axis != axis
                && kind.slides() >> attack.axis & 1 == 0
                && let Some((t, v)) = Crossing::new(from, axis, attack.axis).at(attack.key)
                && low < t
                && t < high
                && t != here
                && attack.low < v
                && v < attack.high
            {
                chosen.add(id, axis, key, t, 0, out);
            }
        }
        // Compound pieces also attack by leaping from where they land.
        for &(dx, dy) in kind.leaps() {
            for &(target, merit) in targets.iter().filter(|t| t.1 > 0) {
                let s = target.at.offset(dx as Coord, dy as Coord);
                let t = along(axis, s);
                if line_key(axis, s) == key && low < t && t < high && t != here {
                    debug_assert_eq!(orthodox_axis_between(from, s), Some(axis));
                    chosen.add(id, axis, key, t, merit, out);
                }
            }
        }

        // Obstacles can be taken, which counts as a quiet move.
        for n in [node.link[2 * axis], node.link[2 * axis + 1]] {
            if n != NONE && self.is_obstacle(n) {
                out.push(Move::new(id, self.node(n).at, n));
            }
        }
    }
}
