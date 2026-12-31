//! Weights of the evaluation.
//!
//! The evaluation is a sum of `weight x feature count` terms, each with one
//! value for the middlegame and one for the endgame. All weights live in one
//! struct, so the Texel tuner can treat them as a flat vector and knows each by
//! name. In a normal build they are compile-time constants; with the `tune`
//! feature they can be changed through engine options.

use std::ops::{Add, AddAssign, Mul, Neg, Sub, SubAssign};

/// A (middlegame, endgame) pair in centipawns.
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
#[repr(C)]
pub struct S {
    pub mg: i32,
    pub eg: i32,
}

pub const fn s(mg: i32, eg: i32) -> S {
    S { mg, eg }
}

impl Add for S {
    type Output = S;
    #[inline(always)]
    fn add(self, o: S) -> S {
        s(self.mg + o.mg, self.eg + o.eg)
    }
}
impl Sub for S {
    type Output = S;
    #[inline(always)]
    fn sub(self, o: S) -> S {
        s(self.mg - o.mg, self.eg - o.eg)
    }
}
impl Neg for S {
    type Output = S;
    #[inline(always)]
    fn neg(self) -> S {
        s(-self.mg, -self.eg)
    }
}
impl Mul<i32> for S {
    type Output = S;
    #[inline(always)]
    fn mul(self, n: i32) -> S {
        s(self.mg * n, self.eg * n)
    }
}
impl AddAssign for S {
    #[inline(always)]
    fn add_assign(&mut self, o: S) {
        *self = *self + o;
    }
}
impl SubAssign for S {
    #[inline(always)]
    fn sub_assign(&mut self, o: S) {
        *self = *self - o;
    }
}

macro_rules! weights {
    ($( $(#[$doc:meta])* $name:ident [$len:literal] = [$($value:expr),* $(,)?]; )*) => {
        /// All evaluation weights. Every field is an array, possibly of length one.
        #[derive(Clone, Copy, PartialEq, Debug)]
        #[repr(C)]
        pub struct Weights {
            $( $(#[$doc])* pub $name: [S; $len], )*
        }

        pub const DEFAULT: Weights = Weights {
            $( $name: [$($value),*], )*
        };

        /// Position of each field in the flat vector of weights.
        #[allow(non_upper_case_globals)]
        pub mod offset {
            $( pub const $name: usize =
                std::mem::offset_of!(super::Weights, $name) / std::mem::size_of::<super::S>(); )*
        }

        /// Name and length of each field, in order.
        pub const FIELDS: &[(&str, usize)] = &[ $( (stringify!($name), $len) ),* ];
    };
}

/// Total number of (middlegame, endgame) pairs.
pub const COUNT: usize = std::mem::size_of::<Weights>() / std::mem::size_of::<S>();

weights! {
    /// Material, indexed by `Kind`.
    material[22] = [
        s(70, 126),    // pawn
        s(238, 325),   // knight
        s(342, 416),   // bishop
        s(462, 765),   // rook
        s(1140, 1577), // queen
        s(0, 0),       // king
        s(152, 238),   // guard
        s(389, 469),   // hawk
        s(858, 1334),   // chancellor
        s(727, 860),   // archbishop
        s(1523, 1707), // amazon
        s(235, 215),   // camel
        s(220, 200),   // giraffe
        s(220, 205),   // zebra
        s(594, 578),   // knightrider
        s(253, 424),   // huygen
        s(526, 449),   // rose
        s(538, 552),   // centaur
        s(0, 0),       // royal queen
        s(0, 0),       // royal centaur
        s(0, 0),       // obstacle
        s(0, 0),       // void
    ];
    /// Bishops (or archbishops) on both square colours.
    bishop_pair[1] = [s(51, 65)];
    /// Bonus for being on the move.
    tempo[1] = [s(34, 7)];

    /// Attacked and unprotected, indexed by class of the victim: pawn, minor,
    /// rook-like, queen-like.
    hanging[4] = [s(-24, -58), s(-52, -55), s(-53, -46), s(-55, -44)];
    /// Officers attacked by something cheaper although protected, by class of
    /// the victim: minor, rook-like, queen-like.
    outclassed[3] = [s(-44, -31), s(-56, -41), s(-65, -46)];
    /// Attacked by a pawn, by class of the victim.
    pawn_attack[4] = [s(-5, -6), s(-61, -33), s(-48, -44), s(-61, -40)];
    /// Officers that nothing protects, attacked or not.
    loose[1] = [s(-9, 4)];
    /// Attacked and protected, by nothing cheaper than itself.
    contested[1] = [s(0, -8)];
    /// Pinned to a royal.
    pinned[1] = [s(-19, -21)];

    /// Directions in which a slider sees no piece at all.
    open_ray[1] = [s(1, 17)];
    /// What a slider meets first in each of its directions: an own pawn, another
    /// own piece, an enemy pawn, another enemy piece, or an obstacle; one, two
    /// to three, four to seven, or more steps away.
    ray[20] = [
        s(-13, -6), s(-5, -13), s(-9, -2), s(3, 2),
        s(-13, -2), s(-6, -2), s(-7, 3), s(-6, 4),
        s(-2, -1), s(-1, 2), s(0, 6), s(5, 4),
        s(2, -2), s(5, 5), s(4, 6), s(16, 6),
        s(-3, -3), s(-3, 0), s(-2, 3), s(-2, 1),
    ];
    /// Unhindered jumps of a leaper.
    leaps[1] = [s(0, 7)];
    /// Squares of distance between a leaper and the scene of action, beyond the
    /// first few.
    remote[1] = [s(-8, 2)];
    /// The same for sliders, measured from the nearest of their lines.
    aside[1] = [s(-3, 0)];
    /// Closeness to the enemy king and to the own king, more for stronger pieces.
    near_enemy[1] = [s(14, 14)];
    near_own[1] = [s(2, -4)];

    /// Directions from the king along which an enemy slider could attack, by
    /// what stands there first: nothing; next to the king a pawn, another own
    /// piece; an own piece two or three squares away, or further; a harmless
    /// enemy piece or obstacle up to three squares away, or further.
    king_ray[7] = [s(-20, -1), s(3, 5), s(13, -7), s(3, -13), s(-10, -12), s(11, 0), s(-14, 5)];
    /// Own pieces right next to the king.
    king_guard[1] = [s(12, 4)];
    /// Distance of the king from the pawns, beyond the first few squares.
    king_remote[1] = [s(-9, -1)];
    /// Danger to the king as a function of accumulated attack units: one group
    /// for each value up to 15, then coarser.
    king_danger[20] = [
        s(4, -16), s(-8, 14), s(-13, 8), s(-27, -2), s(-23, -1), s(-61, -11), s(-63, -10), s(-80, -53),
        s(-103, -36), s(-149, -43), s(-196, -53), s(-201, -60), s(-207, -75), s(-265, -89), s(-306, -102), s(-324, -116),
        s(-381, -127), s(-445, -142), s(-415, -160), s(-501, -180),
    ];

    /// Pawns by distance to promotion: 1 to 7 squares, 8 to 10, 11 to 15, more.
    pawn_distance[10] = [
        s(97, 108), s(44, 79), s(16, 48), s(-2, 26), s(-1, 5), s(1, 11), s(-7, -7), s(13, -15), s(-23, -19), s(-32, -15),
    ];
    /// Additional value of passed pawns, by distance.
    passed[10] = [
        s(83, 153), s(87, 132), s(81, 110), s(43, 60), s(14, 33), s(2, 22), s(0, 11), s(-3, -4), s(-9, 2), s(-13, 3),
    ];
    /// Passed pawns with nothing at all on their way, by distance: up to 2, 4, 6,
    /// 10 squares, more.
    clear_way[5] = [s(27, 59), s(-4, 41), s(2, 10), s(-3, -2), s(1, 2)];
    /// Pawns that could become passed with the help of their neighbours, by
    /// distance in the same groups.
    candidate[5] = [s(37, 33), s(18, 18), s(-3, 11), s(-15, 3), s(11, -6)];
    /// Passed pawns that no enemy piece can catch.
    runaway[1] = [s(153, 449)];
    /// Pawns that are beyond their last promotion rank.
    spent[1] = [s(-46, -80)];
    /// Pawn protected by a pawn.
    chained[1] = [s(10, 11)];
    /// Pawn beside a pawn.
    phalanx[1] = [s(-1, 9)];
    /// No own pawn on the neighbouring files anywhere near.
    isolated[1] = [s(0, -7)];
    /// Own pawn in front.
    doubled[1] = [s(6, -43)];
    /// Pawns that cannot step forward because of an own piece, or because of
    /// something other than a pawn. (Pawns that block each other cancel out.)
    blocked_pawn[2] = [s(-5, 3), s(-7, -19)];
    /// Passed pawn that is blocked by an enemy piece.
    blocked_passer[1] = [s(10, -33)];
    /// King distance to passed pawns in the endgame: own and enemy king, per
    /// square up to eight.
    passer_king[2] = [s(0, -4), s(-1, 12)];
}

impl Weights {
    pub fn as_slice(&self) -> &[S; COUNT] {
        // SAFETY: Weights is repr(C) and consists of nothing but arrays of S,
        // so it has the layout of one array of COUNT elements.
        unsafe { &*(self as *const Weights as *const [S; COUNT]) }
    }

    pub fn as_mut_slice(&mut self) -> &mut [S; COUNT] {
        // SAFETY: as above.
        unsafe { &mut *(self as *mut Weights as *mut [S; COUNT]) }
    }
}

/// Name of a weight given its position in the flat vector, e.g. `passed[2]`.
pub fn name(index: usize) -> String {
    let mut i = index;
    for &(field, len) in FIELDS {
        if i < len {
            return if len == 1 {
                field.to_string()
            } else {
                format!("{field}[{i}]")
            };
        }
        i -= len;
    }
    panic!("weight index {index} out of range")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flat_view_matches_the_fields() {
        let flat = DEFAULT.as_slice();
        assert_eq!(FIELDS.iter().map(|f| f.1).sum::<usize>(), COUNT);
        assert_eq!(flat[offset::material], DEFAULT.material[0]);
        assert_eq!(flat[offset::passed + 2], DEFAULT.passed[2]);
        assert_eq!(flat[offset::tempo], DEFAULT.tempo[0]);
        assert_eq!(name(offset::passed + 2), "passed[2]");
        assert_eq!(name(offset::tempo), "tempo");
        let mut w = DEFAULT;
        w.as_mut_slice()[offset::doubled] = s(1, 2);
        assert_eq!(w.doubled[0], s(1, 2));
    }
}
