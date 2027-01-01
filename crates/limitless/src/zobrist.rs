//! Position hashing without tables.
//!
//! Orthodox engines look piece-square keys up in a table of random numbers. On
//! an unbounded board there is no such table, so keys are computed: the
//! coordinates are combined with piece-specific constants by full-width
//! multiplication, folding the high half of the product back onto the low half.
//! Two rounds are needed because a position key is an XOR of piece keys, and
//! XOR is unforgiving about structure: with a single linear-ish mix, moving two
//! equal rooks to the opposite corners of a rectangle would cancel out.

use crate::geometry::Square;
use crate::piece::Piece;

#[inline(always)]
const fn fold(a: u64, b: u64) -> u64 {
    let m = a as u128 * b as u128;
    (m >> 64) as u64 ^ m as u64
}

/// Compile-time SplitMix64 step, used to derive independent constants.
const fn constant(n: u64) -> u64 {
    let mut z = (n + 1).wrapping_mul(0x9e37_79b9_7f4a_7c15);
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    (z ^ (z >> 31)) | 1
}

/// A constant to combine coordinates with. The upper two bits of a coordinate are
/// always equal, those of a salt never are, so the result cannot be zero. (Zero
/// times anything would be the same key for a whole file or rank.)
const fn salt(n: u64) -> u64 {
    constant(n) & !(1 << 63) | 1 << 62
}

/// Two constants per packed piece value.
static PIECE_SALT: [(u64, u64); 96] = {
    let mut t = [(0, 0); 96];
    let mut i = 0;
    while i < 96 {
        t[i] = (salt(2 * i as u64), salt(2 * i as u64 + 1));
        i += 1;
    }
    t
};

const FINAL: u64 = constant(1000);
const EP_SALT: (u64, u64) = (salt(1001), salt(1002));
const SPECIAL_SALT: u64 = constant(1003);
/// XORed into the key when Black is to move.
pub const BLACK_TO_MOVE: u64 = constant(1004);

/// Key of a piece standing on a square.
#[inline(always)]
pub fn piece_square(piece: Piece, s: Square) -> u64 {
    let (a, b) = PIECE_SALT[piece.index()];
    fold(fold(s.x as u64 ^ a, s.y as u64 ^ b), FINAL)
}

/// Additional key for a piece that still has its special right (double step or
/// castling), derived from its piece-square key.
#[inline(always)]
pub fn special_right(piece_square: u64) -> u64 {
    fold(piece_square ^ SPECIAL_SALT, FINAL)
}

/// Key of an en passant target square.
#[inline(always)]
pub fn en_passant(s: Square) -> u64 {
    fold(fold(s.x as u64 ^ EP_SALT.0, s.y as u64 ^ EP_SALT.1), FINAL)
}

/// Hash of a text.
pub fn text(s: &str) -> u64 {
    s.bytes()
        .fold(FINAL, |h, b| fold(h ^ b as u64, SPECIAL_SALT))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::piece::{Color, Kind};
    use std::collections::HashSet;

    #[test]
    fn keys_do_not_collide_in_a_large_window() {
        let mut seen = HashSet::new();
        for kind in [Kind::Pawn, Kind::Rook, Kind::Queen, Kind::Rose] {
            for color in Color::PLAYERS {
                let p = Piece::new(kind, color);
                for x in -150..150 {
                    for y in -150..150 {
                        let k = piece_square(p, Square::new(x, y));
                        assert!(seen.insert(k));
                        assert!(seen.insert(special_right(k)));
                    }
                }
            }
        }
        for x in -150..150 {
            for y in -150..150 {
                assert!(seen.insert(en_passant(Square::new(x, y))));
            }
        }
    }

    /// Even on the squares whose coordinates cancel out the salt as far as possible.
    #[test]
    fn no_file_or_rank_is_degenerate() {
        const RANGE: i64 = 1 << 60;
        for (a, b) in PIECE_SALT.into_iter().chain([EP_SALT]) {
            for s in [a, b] {
                assert!(!(-RANGE..RANGE).contains(&(s as i64)));
            }
        }
    }

    /// XORs of small structured groups of keys must look random. A rectangle of
    /// equal pieces is the classic failure of weak coordinate hashes.
    #[test]
    fn structured_combinations_do_not_cancel() {
        let p = Piece::new(Kind::Rook, Color::White);
        let key = |x, y| piece_square(p, Square::new(x, y));
        let mut seen = HashSet::new();
        for x in -12i64..12 {
            for y in -12i64..12 {
                for w in 1..12 {
                    for h in 1..12 {
                        let r = key(x, y) ^ key(x + w, y) ^ key(x, y + h) ^ key(x + w, y + h);
                        assert_ne!(r, 0);
                        assert!(seen.insert(r), "two rectangles share a key");
                    }
                }
            }
        }
        // Pairs related by a common translation.
        let mut pairs = HashSet::new();
        for x in -60i64..60 {
            for y in -60i64..60 {
                for (dx, dy) in [(1, 0), (0, 1), (1, 1), (7, 0), (0, 7), (3, -3)] {
                    assert!(pairs.insert(key(x, y) ^ key(x + dx, y + dy)));
                }
            }
        }
    }

    #[test]
    fn every_input_bit_affects_about_half_of_the_output() {
        let p = Piece::new(Kind::Knight, Color::Black);
        let mut rng = crate::rng::Rng::new(1);
        for bit in 0..60 {
            let (mut fx, mut fy) = (0, 0);
            let n = 400;
            for _ in 0..n {
                let (x, y) = (rng.next() as i64 >> 4, rng.next() as i64 >> 4);
                let base = piece_square(p, Square::new(x, y));
                fx += (base ^ piece_square(p, Square::new(x ^ 1 << bit, y))).count_ones();
                fy += (base ^ piece_square(p, Square::new(x, y ^ 1 << bit))).count_ones();
            }
            for flips in [fx, fy] {
                let mean = flips as f64 / n as f64;
                assert!((28.0..36.0).contains(&mean), "bit {bit}: {mean}");
            }
        }
    }
}
