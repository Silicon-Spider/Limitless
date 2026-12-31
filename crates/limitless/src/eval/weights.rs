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
        s(79, 118),    // pawn
        s(269, 289),   // knight
        s(383, 383),   // bishop
        s(519, 684),   // rook
        s(1232, 1390), // queen
        s(0, 0),       // king
        s(180, 248),   // guard
        s(424, 467),   // hawk
        s(952, 1086),   // chancellor
        s(781, 748),   // archbishop
        s(1654, 1702), // amazon
        s(235, 215),   // camel
        s(220, 200),   // giraffe
        s(220, 205),   // zebra
        s(626, 583),   // knightrider
        s(305, 429),   // huygen
        s(533, 435),   // rose
        s(570, 559),   // centaur
        s(0, 0),       // royal queen
        s(0, 0),       // royal centaur
        s(0, 0),       // obstacle
        s(0, 0),       // void
    ];
    /// Bishops (or archbishops) on both square colours.
    bishop_pair[1] = [s(35, 56)];
    /// Bonus for being on the move.
    tempo[1] = [s(29, 7)];

    /// Attacked and unprotected, indexed by class of the victim: pawn, minor,
    /// rook-like, queen-like.
    hanging[4] = [s(-23, -38), s(-48, -47), s(-61, -47), s(-62, -49)];
    /// Officers attacked by something cheaper although protected, by class of
    /// the victim: minor, rook-like, queen-like.
    outclassed[3] = [s(-35, -30), s(-54, -40), s(-65, -46)];
    /// Attacked by a pawn, by class of the victim.
    pawn_attack[4] = [s(-3, -5), s(-49, -37), s(-54, -45), s(-63, -40)];
    /// Officers that nothing protects, attacked or not.
    loose[1] = [s(-11, -6)];
    /// Attacked and protected, by nothing cheaper than itself.
    contested[1] = [s(-4, -4)];
    /// Pinned to a royal.
    pinned[1] = [s(-18, -19)];

    /// Directions in which a slider sees no piece at all.
    open_ray[1] = [s(3, 7)];
    /// What a slider meets first in each of its directions: an own pawn, another
    /// own piece, an enemy pawn, another enemy piece, or an obstacle; one, two
    /// to three, four to seven, or more steps away.
    ray[20] = [
        s(-10, -4), s(-1, -5), s(-6, -1), s(3, 1),
        s(-10, -4), s(-3, -2), s(-3, 0), s(-6, 2),
        s(-2, 2), s(6, 3), s(1, 4), s(7, 3),
        s(6, 2), s(9, 4), s(4, 4), s(7, 3),
        s(-6, -3), s(-3, -1), s(0, 0), s(-1, 0),
    ];
    /// Unhindered jumps of a leaper.
    leaps[1] = [s(2, 5)];
    /// Squares of distance between a leaper and the scene of action, beyond the
    /// first few.
    remote[1] = [s(-7, -4)];
    /// The same for sliders, measured from the nearest of their lines.
    aside[1] = [s(-3, -1)];
    /// Closeness to the enemy king and to the own king, more for stronger pieces.
    near_enemy[1] = [s(8, 6)];
    near_own[1] = [s(2, -1)];

    /// Directions from the king along which an enemy slider could attack, by
    /// what stands there first: nothing; next to the king a pawn, another own
    /// piece; an own piece two or three squares away, or further; a harmless
    /// enemy piece or obstacle up to three squares away, or further.
    king_ray[7] = [s(-15, 2), s(4, 3), s(10, -2), s(4, -4), s(-7, -2), s(3, 1), s(-6, 3)];
    /// Own pieces right next to the king.
    king_guard[1] = [s(14, 6)];
    /// Distance of the king from the pawns, beyond the first few squares.
    king_remote[1] = [s(-4, -4)];
    /// Danger to the king as a function of accumulated attack units: one group
    /// for each value up to 15, then coarser.
    king_danger[20] = [
        s(9, -5), s(-4, 3), s(-11, 0), s(-20, -4), s(-24, -5), s(-59, -13), s(-63, -16), s(-84, -28),
        s(-112, -33), s(-138, -43), s(-200, -53), s(-210, -62), s(-238, -76), s(-278, -88), s(-311, -102), s(-336, -115),
        s(-389, -128), s(-424, -142), s(-433, -160), s(-500, -180),
    ];

    /// Pawns by distance to promotion: 1 to 7 squares, 8 to 10, 11 to 15, more.
    pawn_distance[10] = [
        s(74, 110), s(38, 71), s(18, 36), s(0, 18), s(-2, 6), s(2, 6), s(-8, -3), s(4, -9), s(-18, -14), s(-17, -16),
    ];
    /// Additional value of passed pawns, by distance.
    passed[10] = [
        s(79, 152), s(53, 113), s(45, 85), s(25, 52), s(5, 31), s(5, 22), s(4, 13), s(-3, 7), s(-5, 5), s(-2, 3),
    ];
    /// Passed pawns with nothing at all on their way, by distance: up to 2, 4, 6,
    /// 10 squares, more.
    clear_way[5] = [s(23, 44), s(13, 30), s(7, 14), s(0, 7), s(-5, 3)];
    /// Pawns that could become passed with the help of their neighbours, by
    /// distance in the same groups.
    candidate[5] = [s(20, 33), s(23, 21), s(-1, 7), s(-2, 4), s(3, 1)];
    /// Passed pawns that no enemy piece can catch.
    runaway[1] = [s(151, 428)];
    /// Pawns that are beyond their last promotion rank.
    spent[1] = [s(-46, -80)];
    /// Pawn protected by a pawn.
    chained[1] = [s(9, 7)];
    /// Pawn beside a pawn.
    phalanx[1] = [s(3, 8)];
    /// No own pawn on the neighbouring files anywhere near.
    isolated[1] = [s(-4, -9)];
    /// Own pawn in front.
    doubled[1] = [s(0, -24)];
    /// Pawns that cannot step forward because of an own piece, or because of
    /// something other than a pawn. (Pawns that block each other cancel out.)
    blocked_pawn[2] = [s(-7, -3), s(-2, -11)];
    /// Passed pawn that is blocked by an enemy piece.
    blocked_passer[1] = [s(-3, -29)];
    /// King distance to passed pawns in the endgame: own and enemy king, per
    /// square up to eight.
    passer_king[2] = [s(0, -4), s(0, 9)];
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
