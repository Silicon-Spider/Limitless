//! Geometry of the unbounded board: squares, lines and directions.
//!
//! Sliding pieces move along *lines*. There are eight families of parallel
//! lines ("axes") that matter in infinite chess: the four of orthodox chess and
//! the four a knightrider uses. Within one axis a line is identified by a single
//! integer `key`, and a square on that line by a single integer `t` (its
//! position along the line, one unit per step). So "are these two squares on a
//! common file?" is an integer comparison and "how many steps apart are they?"
//! is a subtraction, no matter how far away the squares are.
//!
//! | axis | step    | key      | t  | used by                |
//! |------|---------|----------|----|------------------------|
//! | 0    | (1, 0)  | y        | x  | rook, queen            |
//! | 1    | (0, 1)  | x        | y  | rook, queen            |
//! | 2    | (1, 1)  | x - y    | x  | bishop, queen          |
//! | 3    | (1, -1) | x + y    | x  | bishop, queen          |
//! | 4    | (1, 2)  | 2x - y   | x  | knightrider            |
//! | 5    | (2, 1)  | x - 2y   | y  | knightrider            |
//! | 6    | (1, -2) | 2x + y   | x  | knightrider            |
//! | 7    | (-2, 1) | x + 2y   | y  | knightrider            |

/// A board coordinate.
pub type Coord = i64;

/// Largest absolute coordinate the engine accepts. Line keys are at most three
/// times as large and differences of keys six times, so all arithmetic stays
/// comfortably inside `i64`.
pub const COORD_LIMIT: Coord = 1 << 59;

#[derive(Clone, Copy, PartialEq, Eq, Hash, Default, PartialOrd, Ord)]
pub struct Square {
    pub x: Coord,
    pub y: Coord,
}

impl Square {
    #[inline(always)]
    pub const fn new(x: Coord, y: Coord) -> Square {
        Square { x, y }
    }

    #[inline(always)]
    pub const fn offset(self, dx: Coord, dy: Coord) -> Square {
        Square {
            x: self.x + dx,
            y: self.y + dy,
        }
    }

    /// King-move distance.
    #[inline(always)]
    pub fn chebyshev(self, other: Square) -> Coord {
        (self.x - other.x).abs().max((self.y - other.y).abs())
    }

    /// Bishops never leave the colour complex this returns.
    #[inline(always)]
    pub fn shade(self) -> usize {
        ((self.x ^ self.y) & 1) as usize
    }
}

impl std::fmt::Debug for Square {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{},{}", self.x, self.y)
    }
}

impl std::fmt::Display for Square {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{},{}", self.x, self.y)
    }
}

/// Number of line families.
pub const AXES: usize = 8;
/// The first four axes are those of rook, bishop and queen.
pub const ORTHODOX_AXES: usize = 4;

/// Unit step along each axis in the direction of increasing `t`.
pub const STEP: [(Coord, Coord); AXES] = [
    (1, 0),
    (0, 1),
    (1, 1),
    (1, -1),
    (1, 2),
    (2, 1),
    (1, -2),
    (-2, 1),
];

/// Coefficients `(a, b)` such that the line through (x, y) has key `a*x + b*y`.
const KEY_COEF: [(Coord, Coord); AXES] = [
    (0, 1),
    (1, 0),
    (1, -1),
    (1, 1),
    (2, -1),
    (1, -2),
    (2, 1),
    (1, 2),
];

/// Whether `t` is the x coordinate (otherwise it is y).
const T_IS_X: [bool; AXES] = [true, false, true, true, true, false, true, false];

/// Identifies the line of family `axis` through a square.
#[inline(always)]
pub const fn line_key(axis: usize, s: Square) -> Coord {
    let (a, b) = KEY_COEF[axis];
    a * s.x + b * s.y
}

/// Position of a square along its line of family `axis`.
#[inline(always)]
pub const fn along(axis: usize, s: Square) -> Coord {
    if T_IS_X[axis] { s.x } else { s.y }
}

/// Inverse of ([`line_key`], [`along`]).
#[inline(always)]
pub fn square_on(axis: usize, key: Coord, t: Coord) -> Square {
    match axis {
        0 => Square::new(t, key),
        1 => Square::new(key, t),
        2 => Square::new(t, t - key),
        3 => Square::new(t, key - t),
        4 => Square::new(t, 2 * t - key),
        5 => Square::new(key + 2 * t, t),
        6 => Square::new(t, key - 2 * t),
        _ => Square::new(key - 2 * t, t),
    }
}

/// Intersection of two lines from different axes, if it is a square of the
/// board. (Two diagonals, for example, may cross at a corner between squares.)
#[inline]
pub fn intersection(axis_a: usize, key_a: Coord, axis_b: usize, key_b: Coord) -> Option<Square> {
    debug_assert_ne!(axis_a, axis_b);
    let (a1, b1) = KEY_COEF[axis_a];
    let (a2, b2) = KEY_COEF[axis_b];
    let det = a1 * b2 - a2 * b1;
    let nx = key_a * b2 - key_b * b1;
    let ny = a1 * key_b - a2 * key_a;
    match det {
        1 => Some(Square::new(nx, ny)),
        -1 => Some(Square::new(-nx, -ny)),
        _ => (nx % det == 0 && ny % det == 0).then(|| Square::new(nx / det, ny / det)),
    }
}

/// Where a piece travelling along one line meets the parallel lines of another
/// family, prepared so that many of them can be tried quickly.
///
/// For a fixed line of travel, the meeting point depends linearly on the key of
/// the other line: `t = (a * key + b) / d`, and the position `v` along the other
/// line depends linearly on `t`.
#[derive(Clone, Copy, Debug)]
pub struct Crossing {
    a: Coord,
    b: Coord,
    d: Coord,
    v_slope: Coord,
    v_base: Coord,
}

impl Crossing {
    /// Travel along `axis` through `from`, meeting lines of family `other`.
    #[inline(always)]
    pub fn new(from: Square, axis: usize, other: usize) -> Crossing {
        let own = line_key(axis, from);
        let (a1, b1) = KEY_COEF[axis];
        let (a2, b2) = KEY_COEF[other];
        let det = a1 * b2 - a2 * b1;
        let sign = det.signum();
        let (a, b) = if T_IS_X[axis] {
            (-b1, own * b2)
        } else {
            (a1, -a2 * own)
        };
        let v_base = along(other, square_on(axis, own, 0));
        Crossing {
            a: a * sign,
            b: b * sign,
            d: det * sign,
            v_base,
            v_slope: along(other, square_on(axis, own, 1)) - v_base,
        }
    }

    /// Positions along the line of travel and along the other line, if the two
    /// meet on a square.
    #[inline(always)]
    pub fn at(&self, key: Coord) -> Option<(Coord, Coord)> {
        let n = self.a * key + self.b;
        let t = match self.d {
            1 => n,
            2 if n & 1 == 0 => n >> 1,
            2 => return None,
            d if n % d == 0 => n / d,
            _ => return None,
        };
        Some((t, self.v_slope * t + self.v_base))
    }
}

/// The orthodox axis that joins two distinct squares, if any.
#[inline(always)]
pub fn orthodox_axis_between(a: Square, b: Square) -> Option<usize> {
    let (dx, dy) = (b.x - a.x, b.y - a.y);
    if dy == 0 {
        Some(0)
    } else if dx == 0 {
        Some(1)
    } else if dx == dy {
        Some(2)
    } else if dx == -dy {
        Some(3)
    } else {
        None
    }
}

/// The axis (of all eight) that joins two distinct squares, if any.
#[inline]
pub fn axis_between(a: Square, b: Square) -> Option<usize> {
    let (dx, dy) = (b.x - a.x, b.y - a.y);
    if let Some(axis) = orthodox_axis_between(a, b) {
        return Some(axis);
    }
    if dy == 2 * dx {
        Some(4)
    } else if dx == 2 * dy {
        Some(5)
    } else if dy == -2 * dx {
        Some(6)
    } else if dx == -2 * dy {
        Some(7)
    } else {
        None
    }
}

/// Primality for distances, used by the huygen. Deterministic for all `i64`.
pub fn is_prime(n: Coord) -> bool {
    if n < 2 {
        return false;
    }
    if n < SMALL_PRIME_LIMIT as Coord {
        return SMALL_PRIMES[n as usize / 64] >> (n as usize % 64) & 1 == 1;
    }
    is_large_prime(n as u64)
}

const SMALL_PRIME_LIMIT: usize = 4096;

static SMALL_PRIMES: [u64; SMALL_PRIME_LIMIT / 64] = sieve();

const fn sieve() -> [u64; SMALL_PRIME_LIMIT / 64] {
    let mut bits = [!0u64; SMALL_PRIME_LIMIT / 64];
    bits[0] &= !3; // 0 and 1 are not prime
    let mut i = 2;
    while i * i < SMALL_PRIME_LIMIT {
        if bits[i / 64] >> (i % 64) & 1 == 1 {
            let mut j = i * i;
            while j < SMALL_PRIME_LIMIT {
                bits[j / 64] &= !(1 << (j % 64));
                j += i;
            }
        }
        i += 1;
    }
    bits
}

/// Miller-Rabin with a base set that is known to be exact for 64-bit integers.
#[cold]
fn is_large_prime(n: u64) -> bool {
    const BASES: [u64; 12] = [2, 3, 5, 7, 11, 13, 17, 19, 23, 29, 31, 37];
    for p in BASES {
        if n.is_multiple_of(p) {
            return n == p;
        }
    }
    let mul = |a: u64, b: u64| (a as u128 * b as u128 % n as u128) as u64;
    let pow = |mut base: u64, mut exp: u64| {
        let mut acc = 1;
        while exp > 0 {
            if exp & 1 == 1 {
                acc = mul(acc, base);
            }
            base = mul(base, base);
            exp >>= 1;
        }
        acc
    };
    let twos = (n - 1).trailing_zeros();
    let odd = (n - 1) >> twos;
    'witness: for a in BASES {
        let mut x = pow(a, odd);
        if x == 1 || x == n - 1 {
            continue;
        }
        for _ in 1..twos {
            x = mul(x, x);
            if x == n - 1 {
                continue 'witness;
            }
        }
        return false;
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn some_squares() -> Vec<Square> {
        let c = [
            -1_000_000_007,
            -17,
            -3,
            -2,
            -1,
            0,
            1,
            2,
            5,
            12,
            999_999_999_999,
        ];
        c.iter()
            .flat_map(|&x| c.iter().map(move |&y| Square::new(x, y)))
            .collect()
    }

    #[test]
    fn line_coordinates_round_trip() {
        for s in some_squares() {
            for axis in 0..AXES {
                assert_eq!(square_on(axis, line_key(axis, s), along(axis, s)), s);
            }
        }
    }

    #[test]
    fn stepping_keeps_the_key_and_advances_t_by_one() {
        for s in some_squares() {
            for axis in 0..AXES {
                let (dx, dy) = STEP[axis];
                let n = s.offset(dx, dy);
                assert_eq!(line_key(axis, n), line_key(axis, s), "axis {axis}");
                assert_eq!(along(axis, n), along(axis, s) + 1, "axis {axis}");
            }
        }
    }

    #[test]
    fn intersections_lie_on_both_lines() {
        let squares = some_squares();
        for a in 0..AXES {
            for b in 0..AXES {
                if a == b {
                    continue;
                }
                for &s in squares.iter().step_by(7) {
                    // Two lines through s must meet exactly at s.
                    assert_eq!(intersection(a, line_key(a, s), b, line_key(b, s)), Some(s));
                    for &q in squares.iter().step_by(11) {
                        let (ka, kb) = (line_key(a, s), line_key(b, q));
                        if let Some(p) = intersection(a, ka, b, kb) {
                            assert_eq!(line_key(a, p), ka);
                            assert_eq!(line_key(b, p), kb);
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn prepared_crossings_equal_general_ones() {
        for from in some_squares().into_iter().step_by(3) {
            for axis in 0..AXES {
                for other in (0..AXES).filter(|&o| o != axis) {
                    let c = Crossing::new(from, axis, other);
                    for q in some_squares().into_iter().step_by(4) {
                        let key = line_key(other, q);
                        let expected = intersection(axis, line_key(axis, from), other, key)
                            .map(|p| (along(axis, p), along(other, p)));
                        assert_eq!(c.at(key), expected, "{from} {axis} {other} {q}");
                    }
                }
            }
        }
    }

    #[test]
    fn diagonals_can_cross_between_squares() {
        assert_eq!(intersection(2, 0, 3, 1), None);
        assert_eq!(intersection(2, 0, 3, 4), Some(Square::new(2, 2)));
    }

    #[test]
    fn axis_between_matches_line_keys() {
        for &a in &some_squares() {
            for &b in some_squares().iter().step_by(5) {
                if a == b {
                    continue;
                }
                let expected = (0..AXES).find(|&i| line_key(i, a) == line_key(i, b));
                assert_eq!(axis_between(a, b), expected, "{a} {b}");
            }
        }
    }

    #[test]
    fn primes() {
        let naive = |n: i64| n >= 2 && (2..).take_while(|d| d * d <= n).all(|d| n % d != 0);
        for n in -5..20_000 {
            assert_eq!(is_prime(n), naive(n), "{n}");
        }
        assert!(is_prime(1_000_000_007));
        assert!(!is_prime(1_000_000_007 * 3));
        assert!(is_prime(2_305_843_009_213_693_951)); // 2^61 - 1
        assert!(!is_prime(3_215_031_751)); // strong pseudoprime to 2, 3, 5, 7
    }
}
