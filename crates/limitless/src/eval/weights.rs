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
        s(88, 120),    // pawn
        s(265, 250),   // knight
        s(420, 400),   // bishop
        s(610, 640),   // rook
        s(1290, 1330), // queen
        s(0, 0),       // king
        s(230, 260),   // guard
        s(480, 460),   // hawk
        s(960, 960),   // chancellor
        s(770, 740),   // archbishop
        s(1680, 1700), // amazon
        s(235, 215),   // camel
        s(220, 200),   // giraffe
        s(220, 205),   // zebra
        s(620, 600),   // knightrider
        s(400, 430),   // huygen
        s(450, 430),   // rose
        s(530, 560),   // centaur
        s(0, 0),       // royal queen
        s(0, 0),       // royal centaur
        s(0, 0),       // obstacle
        s(0, 0),       // void
    ];
    /// Bishops (or archbishops) on both square colours.
    bishop_pair[1] = [s(32, 52)];
    /// Bonus for being on the move.
    tempo[1] = [s(22, 12)];

    /// Attacked and unprotected, indexed by class of the victim: pawn, minor,
    /// rook-like, queen-like.
    hanging[4] = [s(-10, -26), s(-42, -46), s(-58, -48), s(-70, -50)];
    /// Officers attacked by something cheaper although protected, by class of
    /// the victim: minor, rook-like, queen-like.
    outclassed[3] = [s(-34, -30), s(-48, -40), s(-62, -46)];
    /// Attacked by a pawn, by class of the victim.
    pawn_attack[4] = [s(-2, -4), s(-46, -40), s(-56, -46), s(-62, -40)];
    /// Officers that nothing protects, attacked or not.
    loose[1] = [s(-8, -10)];
    /// Attacked and protected, by nothing cheaper than itself.
    contested[1] = [s(-3, -3)];
    /// Pinned to a royal.
    pinned[1] = [s(-24, -18)];

    /// Directions in which a slider sees no piece at all.
    open_ray[1] = [s(3, 5)];
    /// What a slider meets first in each of its directions: an own pawn, another
    /// own piece, an enemy pawn, another enemy piece, or an obstacle; one, two
    /// to three, four to seven, or more steps away.
    ray[20] = [
        s(-7, -4), s(-2, -2), s(-1, 0), s(0, 0),
        s(-7, -4), s(-2, -1), s(0, 0), s(1, 1),
        s(-1, 1), s(1, 2), s(2, 3), s(2, 3),
        s(3, 3), s(4, 4), s(4, 4), s(3, 3),
        s(-5, -3), s(-2, -1), s(0, 0), s(0, 0),
    ];
    /// Unhindered jumps of a leaper.
    leaps[1] = [s(4, 4)];
    /// Squares of distance between a leaper and the scene of action, beyond the
    /// first few.
    remote[1] = [s(-6, -5)];
    /// The same for sliders, measured from the nearest of their lines.
    aside[1] = [s(-2, -1)];
    /// Closeness to the enemy king and to the own king, more for stronger pieces.
    near_enemy[1] = [s(4, 3)];
    near_own[1] = [s(1, 0)];

    /// Directions from the king along which an enemy slider could attack, by
    /// what stands there first: nothing; next to the king a pawn, another own
    /// piece; an own piece two or three squares away, or further; a harmless
    /// enemy piece or obstacle up to three squares away, or further.
    king_ray[7] = [s(-8, 0), s(3, 0), s(2, 0), s(-1, 0), s(-3, 0), s(0, 0), s(-4, 0)];
    /// Own pieces right next to the king.
    king_guard[1] = [s(7, 2)];
    /// Distance of the king from the pawns, beyond the first few squares.
    king_remote[1] = [s(0, -4)];
    /// Danger to the king as a function of accumulated attack units: one group
    /// for each value up to 15, then coarser.
    king_danger[20] = [
        s(0, 0), s(-4, 0), s(-10, -2), s(-19, -4), s(-31, -8), s(-47, -12), s(-66, -18), s(-88, -25),
        s(-113, -33), s(-141, -42), s(-171, -52), s(-203, -63), s(-236, -75), s(-270, -88), s(-305, -102), s(-335, -115),
        s(-370, -128), s(-410, -142), s(-450, -160), s(-500, -180),
    ];

    /// Pawns by distance to promotion: 1 to 7 squares, 8 to 10, 11 to 15, more.
    pawn_distance[10] = [
        s(62, 110), s(34, 62), s(16, 34), s(7, 18), s(2, 9), s(-2, 3), s(-5, -2), s(-9, -8), s(-10, -12), s(-12, -16),
    ];
    /// Additional value of passed pawns, by distance.
    passed[10] = [
        s(70, 150), s(44, 104), s(26, 70), s(15, 46), s(9, 30), s(5, 20), s(3, 13), s(1, 9), s(0, 6), s(0, 3),
    ];
    /// Passed pawns with nothing at all on their way, by distance: up to 2, 4, 6,
    /// 10 squares, more.
    clear_way[5] = [s(20, 40), s(10, 24), s(5, 14), s(2, 8), s(0, 4)];
    /// Pawns that could become passed with the help of their neighbours, by
    /// distance in the same groups.
    candidate[5] = [s(20, 34), s(12, 20), s(6, 10), s(2, 5), s(0, 2)];
    /// Passed pawns that no enemy piece can catch.
    runaway[1] = [s(150, 420)];
    /// Pawns that are beyond their last promotion rank.
    spent[1] = [s(-46, -80)];
    /// Pawn protected by a pawn.
    chained[1] = [s(11, 10)];
    /// Pawn beside a pawn.
    phalanx[1] = [s(6, 6)];
    /// No own pawn on the neighbouring files anywhere near.
    isolated[1] = [s(-9, -12)];
    /// Own pawn in front.
    doubled[1] = [s(-9, -16)];
    /// Pawns that cannot step forward because of an own piece, an enemy pawn, or
    /// something else.
    blocked_pawn[3] = [s(-3, -3), s(-2, -2), s(-6, -8)];
    /// Passed pawn that is blocked by an enemy piece.
    blocked_passer[1] = [s(-12, -30)];
    /// King distance to passed pawns in the endgame: own and enemy king, per
    /// square up to eight.
    passer_king[2] = [s(0, -5), s(0, 8)];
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
