//! The adjustable rules of a game.

use crate::geometry::{COORD_LIMIT, Coord, Square};
use crate::piece::{Color, Kind};

/// Inclusive limits of the playable area. A side without a limit is represented
/// by [`COORD_LIMIT`], so far out that it might as well not exist.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Border {
    pub left: Coord,
    pub right: Coord,
    pub bottom: Coord,
    pub top: Coord,
}

impl Border {
    pub const NONE: Border = Border {
        left: -COORD_LIMIT,
        right: COORD_LIMIT,
        bottom: -COORD_LIMIT,
        top: COORD_LIMIT,
    };

    #[inline(always)]
    pub fn contains(&self, s: Square) -> bool {
        self.left <= s.x && s.x <= self.right && self.bottom <= s.y && s.y <= self.top
    }

    /// Whether the playable area is finite, and no more than `most` squares wide
    /// and high.
    pub fn is_within(&self, most: Coord) -> bool {
        self.right - self.left < most && self.top - self.bottom < most
    }

    /// Whether some side is close enough to help with giving mate. Within this
    /// distance the rules use a different notion of insufficient material.
    pub fn is_near(&self) -> bool {
        const NEAR: Coord = 1_000_000;
        -self.left <= NEAR || self.right <= NEAR || -self.bottom <= NEAR || self.top <= NEAR
    }
}

/// Where a side's pawns promote, and to what.
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct Promotion {
    pub ranks: Vec<Coord>,
    pub kinds: Vec<Kind>,
}

/// The ways in which one side can win, as a set.
///
/// A condition belongs to the player who wins *by* it: if White has
/// `CHECKMATE`, White wins by mating Black, and so it is Black who has to keep
/// the king out of check.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Wins(u8);

impl Wins {
    pub const CHECKMATE: Wins = Wins(1);
    /// Capture any one royal piece.
    pub const ROYAL_CAPTURE: Wins = Wins(2);
    pub const ALL_ROYALS_CAPTURED: Wins = Wins(4);
    /// Leave the opponent without a single piece.
    pub const ALL_PIECES_CAPTURED: Wins = Wins(8);
    /// Move the king to (4,4), (5,4), (4,5) or (5,5).
    pub const KING_OF_THE_HILL: Wins = Wins(16);

    pub const NAMES: [(&'static str, Wins); 5] = [
        ("checkmate", Wins::CHECKMATE),
        ("royalcapture", Wins::ROYAL_CAPTURE),
        ("allroyalscaptured", Wins::ALL_ROYALS_CAPTURED),
        ("allpiecescaptured", Wins::ALL_PIECES_CAPTURED),
        ("koth", Wins::KING_OF_THE_HILL),
    ];

    #[inline(always)]
    pub const fn has(self, other: Wins) -> bool {
        self.0 & other.0 == other.0
    }

    #[inline(always)]
    pub const fn any(self, other: Wins) -> bool {
        self.0 & other.0 != 0
    }

    pub const fn with(self, other: Wins) -> Wins {
        Wins(self.0 | other.0)
    }

    pub const fn without(self, other: Wins) -> Wins {
        Wins(self.0 & !other.0)
    }

    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }

    pub fn from_name(name: &str) -> Option<Wins> {
        Wins::NAMES
            .iter()
            .find(|(n, _)| *n == name)
            .map(|(_, w)| *w)
    }

    pub fn names(self) -> impl Iterator<Item = &'static str> {
        Wins::NAMES
            .into_iter()
            .filter(move |(_, w)| self.has(*w))
            .map(|(n, _)| n)
    }
}

#[derive(Clone, PartialEq, Debug)]
pub struct Rules {
    /// How each side can win, indexed by the winner.
    pub wins: [Wins; 2],
    pub promotion: [Promotion; 2],
    /// Half-moves without capture or pawn move after which the game is drawn.
    pub move_rule: Option<u32>,
    pub border: Border,
}

impl Default for Rules {
    fn default() -> Rules {
        Rules {
            wins: [Wins::CHECKMATE; 2],
            promotion: Default::default(),
            move_rule: None,
            border: Border::NONE,
        }
    }
}

impl Rules {
    /// The same rules for a position that is moved to another place.
    pub fn shifted(&self, dx: Coord, dy: Coord) -> Rules {
        let mut out = self.clone();
        for p in &mut out.promotion {
            p.ranks.iter_mut().for_each(|r| *r += dy);
        }
        let b = &mut out.border;
        for (edge, d) in [
            (&mut b.left, dx),
            (&mut b.right, dx),
            (&mut b.bottom, dy),
            (&mut b.top, dy),
        ] {
            if edge.abs() < COORD_LIMIT {
                *edge += d;
            }
        }
        out
    }

    /// Whether `side` must keep its royals out of check, i.e. the opponent can
    /// win by checkmate.
    #[inline(always)]
    pub fn must_avoid_check(&self, side: Color) -> bool {
        self.wins[side.other().index()].has(Wins::CHECKMATE)
    }

    #[inline(always)]
    pub fn is_promotion_rank(&self, side: Color, y: Coord) -> bool {
        self.promotion[side.index()].ranks.contains(&y)
    }
}
