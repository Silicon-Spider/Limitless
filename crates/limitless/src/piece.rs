//! Piece types and how they move.

use crate::geometry::Coord;

#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
#[repr(u8)]
pub enum Color {
    White = 0,
    Black = 1,
    /// Obstacles and voids belong to nobody.
    Neutral = 2,
}

impl Color {
    pub const PLAYERS: [Color; 2] = [Color::White, Color::Black];

    /// The opponent. Must not be called on [`Color::Neutral`].
    #[inline(always)]
    pub fn other(self) -> Color {
        match self {
            Color::White => Color::Black,
            Color::Black => Color::White,
            Color::Neutral => Color::Neutral,
        }
    }

    #[inline(always)]
    pub const fn index(self) -> usize {
        self as usize
    }

    /// The y direction in which this side's pawns advance.
    #[inline(always)]
    pub const fn forward(self) -> Coord {
        match self {
            Color::White => 1,
            _ => -1,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash, PartialOrd, Ord)]
#[repr(u8)]
pub enum Kind {
    Pawn = 0,
    Knight,
    Bishop,
    Rook,
    Queen,
    King,
    Guard,
    Hawk,
    Chancellor,
    Archbishop,
    Amazon,
    Camel,
    Giraffe,
    Zebra,
    Knightrider,
    Huygen,
    Rose,
    Centaur,
    RoyalQueen,
    RoyalCentaur,
    /// Neutral and immobile, but can be captured.
    Obstacle,
    /// Neutral, immobile and indestructible: a hole in the board.
    Void,
}

pub const KINDS: usize = 22;

impl Kind {
    pub const ALL: [Kind; KINDS] = [
        Kind::Pawn,
        Kind::Knight,
        Kind::Bishop,
        Kind::Rook,
        Kind::Queen,
        Kind::King,
        Kind::Guard,
        Kind::Hawk,
        Kind::Chancellor,
        Kind::Archbishop,
        Kind::Amazon,
        Kind::Camel,
        Kind::Giraffe,
        Kind::Zebra,
        Kind::Knightrider,
        Kind::Huygen,
        Kind::Rose,
        Kind::Centaur,
        Kind::RoyalQueen,
        Kind::RoyalCentaur,
        Kind::Obstacle,
        Kind::Void,
    ];

    #[inline(always)]
    pub const fn index(self) -> usize {
        self as usize
    }

    /// Axes (as a bit mask over [`crate::geometry`] axes) along which the piece
    /// slides until it is blocked.
    #[inline(always)]
    pub const fn slides(self) -> u8 {
        SLIDES[self as usize]
    }

    /// Single jumps of the piece. Empty for pawns, whose moves depend on
    /// colour, and for roses, whose moves can be blocked half way.
    #[inline(always)]
    pub const fn leaps(self) -> &'static [(i8, i8)] {
        LEAPS[self as usize]
    }

    /// Royal pieces are the ones that can be in check.
    #[inline(always)]
    pub const fn is_royal(self) -> bool {
        matches!(self, Kind::King | Kind::RoyalQueen | Kind::RoyalCentaur)
    }

    #[inline(always)]
    pub const fn is_neutral(self) -> bool {
        matches!(self, Kind::Obstacle | Kind::Void)
    }

    /// Lower-case abbreviation used in ICN.
    pub const fn code(self) -> &'static str {
        CODES[self as usize]
    }

    pub fn from_code(code: &str) -> Option<Kind> {
        Kind::ALL
            .into_iter()
            .find(|k| k.code().eq_ignore_ascii_case(code))
    }
}

const ROOK_AXES: u8 = 0b0000_0011;
const BISHOP_AXES: u8 = 0b0000_1100;
const QUEEN_AXES: u8 = 0b0000_1111;
/// Axes that only a knightrider uses.
pub const RIDER_AXES: u8 = 0b1111_0000;

const SLIDES: [u8; KINDS] = {
    let mut t = [0; KINDS];
    t[Kind::Bishop as usize] = BISHOP_AXES;
    t[Kind::Rook as usize] = ROOK_AXES;
    t[Kind::Queen as usize] = QUEEN_AXES;
    t[Kind::Chancellor as usize] = ROOK_AXES;
    t[Kind::Archbishop as usize] = BISHOP_AXES;
    t[Kind::Amazon as usize] = QUEEN_AXES;
    t[Kind::Knightrider as usize] = RIDER_AXES;
    t[Kind::RoyalQueen as usize] = QUEEN_AXES;
    t
};

/// All eight reflections of an (a, b) leap.
macro_rules! symmetric {
    ($a:expr, $b:expr) => {
        [
            ($a, $b),
            ($b, $a),
            ($b, -$a),
            ($a, -$b),
            (-$a, -$b),
            (-$b, -$a),
            (-$b, $a),
            (-$a, $b),
        ]
    };
}

pub const KNIGHT_LEAPS: [(i8, i8); 8] = symmetric!(1, 2);
pub const KING_LEAPS: [(i8, i8); 8] = [
    (1, 0),
    (1, 1),
    (0, 1),
    (-1, 1),
    (-1, 0),
    (-1, -1),
    (0, -1),
    (1, -1),
];
const CAMEL_LEAPS: [(i8, i8); 8] = symmetric!(1, 3);
const GIRAFFE_LEAPS: [(i8, i8); 8] = symmetric!(1, 4);
const ZEBRA_LEAPS: [(i8, i8); 8] = symmetric!(2, 3);
const HAWK_LEAPS: [(i8, i8); 16] = [
    (2, 0),
    (3, 0),
    (2, 2),
    (3, 3),
    (0, 2),
    (0, 3),
    (-2, 2),
    (-3, 3),
    (-2, 0),
    (-3, 0),
    (-2, -2),
    (-3, -3),
    (0, -2),
    (0, -3),
    (2, -2),
    (3, -3),
];
const CENTAUR_LEAPS: [(i8, i8); 16] = {
    let mut t = [(0, 0); 16];
    let mut i = 0;
    while i < 8 {
        t[i] = KING_LEAPS[i];
        t[8 + i] = KNIGHT_LEAPS[i];
        i += 1;
    }
    t
};

const LEAPS: [&[(i8, i8)]; KINDS] = {
    let mut t: [&[(i8, i8)]; KINDS] = [&[]; KINDS];
    t[Kind::Knight as usize] = &KNIGHT_LEAPS;
    t[Kind::King as usize] = &KING_LEAPS;
    t[Kind::Guard as usize] = &KING_LEAPS;
    t[Kind::Hawk as usize] = &HAWK_LEAPS;
    t[Kind::Chancellor as usize] = &KNIGHT_LEAPS;
    t[Kind::Archbishop as usize] = &KNIGHT_LEAPS;
    t[Kind::Amazon as usize] = &KNIGHT_LEAPS;
    t[Kind::Camel as usize] = &CAMEL_LEAPS;
    t[Kind::Giraffe as usize] = &GIRAFFE_LEAPS;
    t[Kind::Zebra as usize] = &ZEBRA_LEAPS;
    t[Kind::Centaur as usize] = &CENTAUR_LEAPS;
    t[Kind::RoyalCentaur as usize] = &CENTAUR_LEAPS;
    t
};

const CODES: [&str; KINDS] = [
    "p", "n", "b", "r", "q", "k", "gu", "ha", "ch", "ar", "am", "ca", "gi", "ze", "nr", "hu", "ro",
    "ce", "rq", "rc", "ob", "vo",
];

/// Longest leap of any piece along either coordinate.
pub const MAX_LEAP: Coord = 4;
const LEAP_SPAN: usize = 2 * MAX_LEAP as usize + 1;

/// `LEAPERS_BY_OFFSET[dy + 4][dx + 4]` has bit `kind` set if that kind can jump
/// by (dx, dy). Leap tables are symmetric, so the same entry answers "who can
/// reach me from there" and "whom can I reach there".
static LEAPERS_BY_OFFSET: [[u32; LEAP_SPAN]; LEAP_SPAN] = {
    let mut t = [[0u32; LEAP_SPAN]; LEAP_SPAN];
    let mut k = 0;
    while k < KINDS {
        let leaps = LEAPS[k];
        let mut i = 0;
        while i < leaps.len() {
            let (dx, dy) = leaps[i];
            t[(dy as i64 + MAX_LEAP) as usize][(dx as i64 + MAX_LEAP) as usize] |= 1 << k;
            i += 1;
        }
        k += 1;
    }
    t
};

impl Kind {
    /// Whether this kind can leap by (dx, dy).
    #[inline(always)]
    pub fn leaps_by(self, dx: Coord, dy: Coord) -> bool {
        leapers_by_offset(dx, dy) >> self.index() & 1 == 1
    }
}

/// Bit mask of the kinds that can leap by (dx, dy).
#[inline(always)]
pub fn leapers_by_offset(dx: Coord, dy: Coord) -> u32 {
    let (ix, iy) = (
        dx.wrapping_add(MAX_LEAP) as u64,
        dy.wrapping_add(MAX_LEAP) as u64,
    );
    if ix < LEAP_SPAN as u64 && iy < LEAP_SPAN as u64 {
        LEAPERS_BY_OFFSET[iy as usize][ix as usize]
    } else {
        0
    }
}

/// A kind together with its owner, packed into one byte.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
#[repr(transparent)]
pub struct Piece(u8);

impl Piece {
    #[inline(always)]
    pub const fn new(kind: Kind, color: Color) -> Piece {
        Piece(kind as u8 | (color as u8) << 5)
    }

    #[inline(always)]
    pub fn kind(self) -> Kind {
        // SAFETY: a Piece can only be built from a valid Kind, whose
        // discriminant occupies the low five bits.
        unsafe { std::mem::transmute::<u8, Kind>(self.0 & 31) }
    }

    #[inline(always)]
    pub fn color(self) -> Color {
        // SAFETY: as above, the high bits hold a valid Color discriminant.
        unsafe { std::mem::transmute::<u8, Color>(self.0 >> 5) }
    }

    #[inline(always)]
    pub fn is(self, color: Color) -> bool {
        self.0 >> 5 == color as u8
    }

    /// Dense index below `3 * 32`, for lookup tables.
    #[inline(always)]
    pub const fn index(self) -> usize {
        self.0 as usize
    }
}

impl std::fmt::Debug for Piece {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{:?} {:?}", self.color(), self.kind())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn all_is_in_discriminant_order() {
        for (i, k) in Kind::ALL.into_iter().enumerate() {
            assert_eq!(k.index(), i);
        }
    }

    #[test]
    fn codes_are_unique_and_parse_back() {
        let codes: HashSet<_> = Kind::ALL.iter().map(|k| k.code()).collect();
        assert_eq!(codes.len(), KINDS);
        for k in Kind::ALL {
            assert_eq!(Kind::from_code(k.code()), Some(k));
            assert_eq!(Kind::from_code(&k.code().to_uppercase()), Some(k));
        }
        assert_eq!(Kind::from_code("xx"), None);
    }

    #[test]
    fn packing_round_trips() {
        for k in Kind::ALL {
            for c in [Color::White, Color::Black, Color::Neutral] {
                let p = Piece::new(k, c);
                assert_eq!((p.kind(), p.color()), (k, c));
                assert!(p.is(c));
            }
        }
    }

    #[test]
    fn leap_tables_are_symmetric_and_free_of_duplicates() {
        for k in Kind::ALL {
            let set: HashSet<_> = k.leaps().iter().copied().collect();
            assert_eq!(set.len(), k.leaps().len(), "{k:?}");
            for &(dx, dy) in &set {
                assert!(set.contains(&(-dx, -dy)), "{k:?}");
                assert!(set.contains(&(dy, dx)), "{k:?}");
                assert!(leapers_by_offset(dx as Coord, dy as Coord) >> k.index() & 1 == 1);
            }
        }
        assert_eq!(leapers_by_offset(0, 0), 0);
        assert_eq!(leapers_by_offset(5, 0), 0);
        assert_eq!(leapers_by_offset(i64::MIN / 4, i64::MAX / 4), 0);
    }
}
