//! Positions that are drawn because nobody can force mate.
//!
//! On a board without edges a lone king is hard to catch: king and queen, or
//! king and rook, cannot do it. infinitechess.org ends a game as soon as a
//! capture or promotion leads to material from a fixed list, so the engine has
//! to know that list exactly. It is stored here as *maximal* drawn sets: a
//! position is drawn if its material fits inside one of them.
//!
//! In the tables, bishops are given as (number on one square colour, number on
//! the other); it does not matter which colour is which.

use crate::piece::{Color, Kind};
use crate::position::Position;
use crate::rules::Wins;

const MANY: u8 = u8::MAX;

/// Upper limits for the pieces of one side, kings not included.
#[derive(Clone, Copy)]
struct Limit {
    pieces: &'static [(Kind, u8)],
    /// Bishops on one square colour and on the other.
    bishops: (u8, u8),
}

const fn only(pieces: &'static [(Kind, u8)]) -> Limit {
    Limit {
        pieces,
        bishops: (0, 0),
    }
}

const fn with(bishops: (u8, u8), pieces: &'static [(Kind, u8)]) -> Limit {
    Limit { pieces, bishops }
}

use Kind::{
    Amazon as AM, Archbishop as AR, Chancellor as CH, Guard as GU, Hawk as HA, Huygen as HU,
    Knight as N, Knightrider as NR, Pawn as P, Queen as Q, Rook as R,
};

const NOTHING: Limit = only(&[]);

/// Unbounded board, each side has at most one king.
const KINGS: &[(Limit, Limit)] = &[
    (only(&[(Q, 1)]), only(&[(Q, 1)])),
    (only(&[(Q, 1)]), only(&[(R, 1)])),
    (only(&[(Q, 1)]), with((1, 0), &[(N, 1)])),
    (only(&[(Q, 1)]), with((1, 1), &[])),
    (only(&[(Q, 1)]), only(&[(N, 2)])),
    (only(&[(Q, 1)]), only(&[(P, 1)])),
    (with((1, 0), &[(R, 1)]), only(&[(N, 1)])),
    (only(&[(R, 1), (N, 1)]), only(&[(N, 1)])),
    (only(&[(R, 1)]), only(&[(R, 1)])),
    (only(&[(R, 1)]), with((1, 1), &[])),
    (only(&[(R, 1)]), with((1, 0), &[(N, 1)])),
    (only(&[(R, 1)]), only(&[(N, 2)])),
    (only(&[(R, 1)]), only(&[(P, 1)])),
    (only(&[(CH, 1)]), NOTHING),
    (with((1, 0), &[(AR, 1)]), NOTHING),
    (only(&[(AR, 1), (N, 1)]), NOTHING),
    (only(&[(NR, 2)]), NOTHING),
    (only(&[(HA, 2)]), NOTHING),
    (only(&[(GU, 1)]), NOTHING),
    (with((MANY, 1), &[]), NOTHING),
    (with((MANY, 0), &[(N, 1)]), NOTHING),
    (with((MANY, 0), &[]), only(&[(P, 1)])),
    (with((1, 1), &[(N, 1)]), NOTHING),
    (with((1, 1), &[]), with((1, 0), &[])),
    (with((1, 1), &[]), only(&[(N, 1)])),
    (with((1, 1), &[]), only(&[(P, 1)])),
    (with((1, 0), &[(N, 2)]), NOTHING),
    (with((1, 0), &[(N, 1)]), with((1, 0), &[])),
    (with((1, 0), &[(N, 1)]), only(&[(N, 1)])),
    (with((1, 0), &[(N, 1)]), only(&[(P, 1)])),
    (with((1, 0), &[]), only(&[(N, 2)])),
    (only(&[(N, 3)]), NOTHING),
    (only(&[(N, 2)]), only(&[(N, 1)])),
    (only(&[(N, 2)]), only(&[(P, 1)])),
    (only(&[(P, 3)]), only(&[(P, 1)])),
    (with((1, 0), &[(HA, 1)]), NOTHING),
    (only(&[(HU, 2)]), only(&[(HU, 1)])),
];

/// Unbounded board, the stronger side has no royal and faces a bare king.
const NO_KING: &[Limit] = &[
    only(&[(Q, 1), (R, 1)]),
    only(&[(Q, 1), (N, 1)]),
    with((1, 0), &[(Q, 1)]),
    only(&[(Q, 1), (P, 1)]),
    with((1, 0), &[(R, 2)]),
    only(&[(R, 2), (N, 1)]),
    only(&[(R, 2), (P, 1)]),
    with((1, 0), &[(R, 1), (N, 1)]),
    only(&[(R, 1), (N, 2)]),
    only(&[(R, 1), (N, 1), (P, 1)]),
    with((MANY, 0), &[(N, 2)]),
    with((2, 2), &[]),
    with((2, 1), &[(N, 1)]),
    with((1, 1), &[(N, 2)]),
    only(&[(N, 4)]),
    only(&[(P, 6)]),
    only(&[(AM, 1)]),
    only(&[(CH, 1), (R, 1)]),
    only(&[(CH, 1), (N, 1)]),
    only(&[(AR, 2)]),
    with((2, 0), &[(AR, 1)]),
    with((1, 1), &[(AR, 1)]),
    only(&[(AR, 1), (N, 2)]),
    only(&[(NR, 3)]),
    only(&[(HU, 4)]),
];

/// Above this many pieces nothing is ever declared drawn.
pub const MAX_COUNTED_PIECES: usize = 10;
const MAX_PROMOTABLE_PAWNS: usize = 2;

/// Material of one side: how many of each kind, and bishops by square colour.
#[derive(Clone, Copy, Default)]
struct Army {
    count: [u8; crate::piece::KINDS],
    bishops: [u8; 2],
    total: u8,
}

impl Army {
    fn add(&mut self, kind: Kind, shade: usize, delta: i8) {
        let c = if kind == Kind::Bishop {
            &mut self.bishops[shade]
        } else {
            &mut self.count[kind.index()]
        };
        *c = c.wrapping_add_signed(delta);
        self.total = self.total.wrapping_add_signed(delta);
    }

    fn has(&self, kind: Kind) -> u8 {
        self.count[kind.index()]
    }

    /// Only pieces of the given kinds.
    fn consists_of(&self, kinds: &[Kind]) -> bool {
        kinds.iter().map(|&k| self.has(k)).sum::<u8>() == self.total
    }

    /// Whether everything except `kings` royal kings fits into the limit.
    fn fits(&self, limit: &Limit, kings: u8) -> bool {
        let [a, b] = self.bishops;
        let (x, y) = limit.bishops;
        if !(a <= x && b <= y || b <= x && a <= y) {
            return false;
        }
        let mut covered = a + b + kings;
        for &(kind, max) in limit.pieces {
            let n = self.has(kind);
            if n > max {
                return false;
            }
            covered += n;
        }
        covered == self.total
    }
}

fn drawn_on_open_board(white: &Army, black: &Army) -> bool {
    const ROYAL_WALKERS: [Kind; 2] = [Kind::King, Kind::RoyalCentaur];
    if white.consists_of(&ROYAL_WALKERS) && black.consists_of(&ROYAL_WALKERS) {
        return true;
    }
    for (strong, weak) in [(white, black), (black, white)] {
        let (sk, wk) = (strong.has(Kind::King), weak.has(Kind::King));
        if sk <= 1
            && wk <= 1
            && KINGS
                .iter()
                .any(|(s, w)| strong.fits(s, sk) && weak.fits(w, wk))
        {
            return true;
        }
        if sk == 0 && wk == 1 && weak.total == 1 && NO_KING.iter().any(|s| strong.fits(s, 0)) {
            return true;
        }
        if strong.total == 1
            && strong.has(Kind::Amazon) == 1
            && weak.total == 1
            && weak.has(Kind::RoyalCentaur) == 1
        {
            return true;
        }
    }
    false
}

fn drawn_near_border(white: &Army, black: &Army) -> bool {
    const ROYAL_WALKERS: [Kind; 2] = [Kind::King, Kind::RoyalCentaur];
    if white.consists_of(&ROYAL_WALKERS) && black.consists_of(&ROYAL_WALKERS) {
        return true;
    }
    let (wk, bk) = (white.has(Kind::King), black.has(Kind::King));
    if wk > 1 || bk > 1 {
        return false;
    }
    let bishops = [
        white.bishops[0] + black.bishops[0],
        white.bishops[1] + black.bishops[1],
    ];
    let only_bishops = white.bishops[0] + white.bishops[1] + wk == white.total
        && black.bishops[0] + black.bishops[1] + bk == black.total;
    if only_bishops && (bishops[0] == 0 || bishops[1] == 0) {
        return true;
    }
    let single_knight =
        |a: &Army, k: u8| a.has(Kind::Knight) <= 1 && a.has(Kind::Knight) + k == a.total;
    single_knight(white, wk) && black.total == bk || single_knight(black, bk) && white.total == wk
}

impl Position {
    /// How many pawns `side` would have to promote to have enough material for
    /// mating a lone king. `None` if the question does not apply: the enemy is
    /// something other than one king, or can lose in other ways.
    pub fn promotions_needed_to_mate(&self, side: Color) -> Option<usize> {
        let enemy = side.other();
        let lone_king = matches!(self.royals(enemy), [k] if self.kind(*k) == Kind::King);
        if !lone_king || self.rules.wins[side.index()] != Wins::CHECKMATE {
            return None;
        }
        let mut army = Army::default();
        for id in self.pieces(side) {
            let n = self.node(id);
            if n.piece.kind() != Kind::Pawn {
                army.add(n.piece.kind(), n.at.shade(), 1);
            }
        }
        let mut prey = Army::default();
        prey.add(Kind::King, 0, 1);
        let best = self
            .promotions(side)
            .iter()
            .copied()
            .max_by_key(|&k| crate::values::nominal(k));
        let mut needed = 0;
        while needed < 3 && self.drawn(&army, &prey) {
            needed += 1;
            army.add(best.unwrap_or(Kind::Pawn), 0, 1);
        }
        Some(needed)
    }

    fn drawn(&self, white: &Army, black: &Army) -> bool {
        if self.rules.border.is_near() {
            drawn_near_border(white, black)
        } else {
            drawn_on_open_board(white, black)
        }
    }

    /// Whether the material on the board is on the list of drawn endings.
    ///
    /// The rules only ask this question after a capture or promotion and in the
    /// initial position; the caller is responsible for that.
    pub fn is_material_drawn(&self) -> bool {
        if self.rules.wins != [Wins::CHECKMATE; 2] {
            return false;
        }
        let voids = self.count(Color::Neutral, Kind::Void);
        if voids > 0 {
            return false;
        }
        let total: usize = Color::PLAYERS.iter().map(|&c| self.pieces(c).count()).sum();
        if total > MAX_COUNTED_PIECES {
            return false;
        }

        let mut armies = [Army::default(); 2];
        let mut promotable: Vec<usize> = Vec::new();
        for color in Color::PLAYERS {
            let side = color.index();
            let promotion = &self.rules.promotion[side];
            for id in self.pieces(color) {
                let n = self.node(id);
                let kind = n.piece.kind();
                armies[side].add(kind, n.at.shade(), 1);
                if kind == Kind::Pawn && !promotion.ranks.is_empty() && !promotion.kinds.is_empty()
                {
                    promotable.push(side);
                }
            }
        }
        if promotable.len() > MAX_PROMOTABLE_PAWNS {
            return false;
        }
        self.drawn_whatever_promotes(&mut armies, &promotable)
    }

    /// A pawn that can still promote counts as whatever it might become, so the
    /// position is drawn only if every possible outcome is.
    fn drawn_whatever_promotes(&self, armies: &mut [Army; 2], pawns: &[usize]) -> bool {
        let Some((&side, rest)) = pawns.split_first() else {
            let [white, black] = &*armies;
            return self.drawn(white, black);
        };
        if !self.drawn_whatever_promotes(armies, rest) {
            return false;
        }
        armies[side].add(Kind::Pawn, 0, -1);
        let drawn = self.rules.promotion[side].kinds.iter().all(|&kind| {
            let shades = if kind == Kind::Bishop { 0..2 } else { 0..1 };
            shades.into_iter().all(|shade| {
                armies[side].add(kind, shade, 1);
                let drawn = self.drawn_whatever_promotes(armies, rest);
                armies[side].add(kind, shade, -1);
                drawn
            })
        });
        armies[side].add(Kind::Pawn, 0, 1);
        drawn
    }
}
