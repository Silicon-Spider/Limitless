//! What a king can be seen from: the geometry of checks that are possible on the
//! next move.

use crate::geometry::{
    Coord, ORTHODOX_AXES, Square, along, line_key, orthodox_axis_between, square_on,
};
use crate::graph::Id;
use crate::piece::RIDER_AXES;
use crate::position::Position;

/// A king with the lines through it, and from how far away it can be seen along
/// each.
pub(super) struct KingView {
    id: Id,
    pub at: Square,
    low: [Coord; ORTHODOX_AXES],
    high: [Coord; ORTHODOX_AXES],
}

impl KingView {
    pub fn new(pos: &Position, id: Id) -> KingView {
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

    /// Whether a piece on `s` would see the king along one of its lines, perhaps
    /// after capturing the piece that stands there.
    #[inline(always)]
    pub fn is_seen_from(&self, s: Square, slides: u8) -> bool {
        s != self.at
            && orthodox_axis_between(s, self.at).is_some_and(|axis| {
                let t = along(axis, s);
                slides >> axis & 1 == 1 && self.low[axis] <= t && t <= self.high[axis]
            })
    }

    /// Whether a slider can go to a square, or capture on it, from which it would
    /// check the king along a line, and which satisfies `accept`.
    #[inline(always)]
    pub fn check_by_slide(
        &self,
        pos: &Position,
        id: Id,
        slides: u8,
        accept: impl Fn(Square) -> bool,
    ) -> bool {
        if slides & RIDER_AXES != 0 {
            return pos.any_crossing(id, slides, self.id, accept);
        }
        let node = pos.node(id);
        let (from, side) = (node.at, node.piece.color());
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
                if t < lo || t > hi {
                    continue;
                }
                let s = square_on(axis, line_key(axis, from), t);
                let v = along(view, s);
                if self.low[view] <= v
                    && v <= self.high[view]
                    && s != from
                    && pos.may_land(s, side)
                    && accept(s)
                {
                    return true;
                }
            }
        }
        false
    }
}
