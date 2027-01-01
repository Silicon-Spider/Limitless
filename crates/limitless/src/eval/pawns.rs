//! Pawn structure: how pawns relate to each other.
//!
//! All of this depends on nothing but the pawns, so the evaluation computes it
//! once per structure and keeps the result.

use crate::geometry::{Coord, Square};
use crate::piece::Color;
use crate::position::{Class, Position};

/// How a pawn relates to the other pawns.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) struct PawnFeatures {
    /// Protected by a pawn.
    pub chained: bool,
    /// A pawn stands to its right on the same rank.
    pub phalanx: bool,
    /// No own pawn on a neighbouring file within a few ranks.
    pub isolated: bool,
    /// Another own pawn is close in front.
    pub doubled: bool,
    /// An enemy pawn stands on the way to promotion or guards a square of it.
    pub stopped: bool,
    /// Only guarded, and by no more enemy pawns than there are own pawns on the
    /// neighbouring files to help.
    pub candidate: bool,
}

const NEIGHBOUR_REACH: Coord = 5;
const DOUBLED_REACH: Coord = 4;

/// Distances to promotion in ten groups.
#[inline(always)]
pub(super) const fn fine(distance: Coord) -> usize {
    match distance {
        ..=7 => distance as usize - 1,
        8..=10 => 7,
        11..=15 => 8,
        _ => 9,
    }
}

/// Distances to promotion in five groups.
#[inline(always)]
pub(super) const fn coarse(distance: Coord) -> usize {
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
pub(super) fn center(pos: &Position) -> Option<Square> {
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

/// Squares to the nearest promotion rank ahead.
#[inline(always)]
pub(super) fn promotion_distance(pos: &Position, side: Color, y: Coord) -> Option<Coord> {
    pos.rules.promotion[side.index()]
        .ranks
        .iter()
        .map(|r| (r - y) * side.forward())
        .filter(|&d| d > 0)
        .min()
}

impl PawnFeatures {
    /// Compares with every other pawn. Works for pawns anywhere.
    pub fn by_comparison(pos: &Position, us: Color, at: Square, distance: Coord) -> PawnFeatures {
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
                helpers += (-NEIGHBOUR_REACH..=0).contains(&dy) as u32;
            } else if dx == 0 {
                doubled |= 0 < dy && dy <= DOUBLED_REACH;
            }
        }
        for &e in pos.list(us.other(), Class::Pawn) {
            let other = pos.node(e).at;
            let dy = (other.y - at.y) * forward;
            if 0 < dy {
                match other.x - at.x {
                    -1 | 1 => guards += (dy <= distance + 1) as u32,
                    0 => blocked |= dy <= distance,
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
pub(super) struct PawnMap {
    left: Coord,
    /// Rank from which advancement is counted, seen from the side in question.
    base: Coord,
    forward: Coord,
    /// Own and enemy pawns, with an empty file on either side.
    own: [u64; 66],
    enemy: [u64; 66],
}

impl PawnMap {
    pub fn new(pos: &Position, us: Color) -> Option<PawnMap> {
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
    pub fn features(&self, at: Square, distance: Coord) -> PawnFeatures {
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
        let distance = distance.min(64);
        let blocked = self.enemy[file] & ranks(1, distance) != 0;
        // The square of promotion is guarded from the rank beyond it.
        let ahead = ranks(1, distance + 1);
        let guards = (self.enemy[file - 1] & ahead).count_ones()
            + (self.enemy[file + 1] & ahead).count_ones();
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
        crate::eval::evaluate(&pos);
    }
}
