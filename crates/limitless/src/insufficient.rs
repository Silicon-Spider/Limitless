//! Positions that are drawn because nobody can force mate.
//!
//! On a board without edges a lone king is hard to catch: king and queen, or
//! king and rook, cannot do it. infinitechess.org ends a game as soon as a
//! capture or promotion leaves too little material, so the engine has to agree
//! with it exactly.
//!
//! What counts as too little was found out by asking: the website's rules code
//! gave its verdict on six million positions, and the tables below are the
//! shortest description of the answers. They contain the *maximal* drawn sets; a
//! position is drawn if its material fits inside one of them. (Taking a piece
//! away from a drawn set never ends the draw.) Kinds that are not mentioned
//! never occur in a drawn position, except for obstacles, which do not matter.
//!
//! Some of the verdicts are odd. On an open board two bishops of one colour
//! against a knight are not a draw, while two of different colours are.

use crate::piece::{Color, Kind};
use crate::position::Position;
use crate::rules::Wins;

const MANY: u8 = u8::MAX;

/// Upper limits for the pieces of one side, kings not included. Bishops are
/// given as numbers on one square colour and on the other; which is which does
/// not matter.
#[derive(Clone, Copy)]
struct Limit {
    pieces: &'static [(Kind, u8)],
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
    Amazon as AM, Archbishop as AR, Camel as CA, Centaur as CE, Chancellor as CH, Giraffe as GI,
    Guard as GU, Hawk as HA, Huygen as HU, Knight as N, Knightrider as NR, Pawn as P, Queen as Q,
    Rook as R, Rose as RO, Zebra as ZE,
};

const NOTHING: Limit = only(&[]);

/// Open board, each side has one king or no royal at all: what one side may have
/// against what the other has.
const DRAWN_PAIRS: &[(Limit, &[Limit])] = &[
    // One piece.
    (only(&[(GU, 1)]), &[NOTHING]),
    (only(&[(CH, 1)]), &[NOTHING]),
    (only(&[(R, 1)]), &[only(&[(P, 1)]), only(&[(R, 1)])]),
    (
        only(&[(Q, 1)]),
        &[
            only(&[(P, 1)]),
            only(&[(R, 1)]),
            only(&[(Q, 1)]),
            only(&[(N, 2)]),
            with((1, 0), &[(N, 1)]),
            with((1, 1), &[]),
        ],
    ),
    // Two pieces.
    (
        only(&[(N, 2)]),
        &[
            only(&[(P, 1)]),
            only(&[(N, 1)]),
            only(&[(R, 1)]),
            with((1, 0), &[]),
        ],
    ),
    (
        with((1, 0), &[(N, 1)]),
        &[
            only(&[(P, 1)]),
            only(&[(N, 1)]),
            only(&[(R, 1)]),
            with((1, 0), &[]),
        ],
    ),
    (
        with((1, 1), &[]),
        &[
            only(&[(P, 1)]),
            only(&[(N, 1)]),
            only(&[(R, 1)]),
            with((1, 0), &[]),
        ],
    ),
    (only(&[(N, 1), (R, 1)]), &[only(&[(N, 1)])]),
    (with((1, 0), &[(R, 1)]), &[only(&[(N, 1)])]),
    (only(&[(AR, 1), (N, 1)]), &[NOTHING]),
    (with((1, 0), &[(AR, 1)]), &[NOTHING]),
    (with((1, 0), &[(HA, 1)]), &[NOTHING]),
    (only(&[(HA, 2)]), &[NOTHING]),
    (only(&[(NR, 2)]), &[NOTHING]),
    (only(&[(HU, 2)]), &[only(&[(HU, 1)])]),
    // Three pieces.
    (only(&[(P, 3)]), &[only(&[(P, 1)])]),
    (only(&[(N, 3)]), &[NOTHING]),
    (with((1, 0), &[(N, 2)]), &[NOTHING]),
    (with((1, 1), &[(N, 1)]), &[NOTHING]),
    // Any number of bishops on one colour.
    (with((MANY, 0), &[]), &[only(&[(P, 1)])]),
    (with((MANY, 0), &[(N, 1)]), &[NOTHING]),
    (with((MANY, 1), &[]), &[NOTHING]),
];

/// Open board: what a side without any royal may have besides, against nothing
/// but perhaps a king. It is harder to mate without a king's help.
const DRAWN_WITHOUT_KING: &[Limit] = &[
    only(&[(AM, 1)]),
    only(&[(P, 1), (Q, 1)]),
    only(&[(N, 1), (Q, 1)]),
    with((1, 0), &[(Q, 1)]),
    only(&[(Q, 1), (R, 1)]),
    only(&[(CH, 1), (N, 1)]),
    only(&[(CH, 1), (R, 1)]),
    only(&[(AR, 2)]),
    only(&[(AR, 1), (N, 2)]),
    with((2, 0), &[(AR, 1)]),
    with((1, 1), &[(AR, 1)]),
    only(&[(N, 1), (P, 1), (R, 1)]),
    only(&[(N, 2), (R, 1)]),
    only(&[(N, 1), (R, 2)]),
    only(&[(P, 1), (R, 2)]),
    with((1, 0), &[(N, 1), (R, 1)]),
    with((1, 0), &[(R, 2)]),
    only(&[(NR, 3)]),
    only(&[(HU, 4)]),
    only(&[(N, 4)]),
    only(&[(P, 6)]),
    with((1, 1), &[(N, 2)]),
    with((2, 1), &[(N, 1)]),
    with((2, 2), &[]),
    with((MANY, 0), &[(N, 2)]),
];

/// Armies that cannot mate either, although no draw is declared. Together with
/// a king, each of these is helpless on an open board: no arrangement of the pieces
/// is mate. (`tests/eval.rs` tries them all.)
const HELPLESS_ALONE: &[Kind] = &[CA, GI, ZE, CE, RO];
const HELPLESS_WITH_ROOK: &[Kind] = &[HA, HU, NR, CA, GI, ZE, RO];
const HELPLESS_WITH_ARCHBISHOP: &[Kind] = &[NR, CA, GI, ZE, RO];
/// Any two of these or of bishops, or two of a kind.
const HELPLESS_IN_PAIRS: &[Kind] = &[N, NR, HA, HU, CA, GI, ZE, RO];

/// The same for boards with borders, where the king can be driven to a corner:
/// one of these is not enough even there, and neither are two knights. (Single
/// pieces were tried out by solving the endings on 6x6 and 8x8 squares.)
const HELPLESS_NEAR_BORDER: &[Kind] = &[NR, HU, CA, GI, ZE, RO];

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
        *c = c.saturating_add_signed(delta);
        self.total = self.total.saturating_add_signed(delta);
    }

    fn has(&self, kind: Kind) -> u8 {
        self.count[kind.index()]
    }

    /// Nothing but kings and royal centaurs.
    fn is_bare(&self) -> bool {
        self.has(Kind::King) + self.has(Kind::RoyalCentaur) == self.total
    }

    fn is_just(&self, kind: Kind) -> bool {
        self.total == 1 && self.has(kind) == 1
    }

    /// The number of kings, if that is none or one and there are no other
    /// royals.
    fn single_king(&self) -> Option<u8> {
        let kings = self.has(Kind::King);
        let others = self.has(Kind::RoyalCentaur) + self.has(Kind::RoyalQueen);
        (kings <= 1 && others == 0).then_some(kings)
    }

    /// A king with one or two pieces that cannot mate a lone king, whatever the
    /// rules say about it.
    fn is_helpless(&self, near_border: bool) -> bool {
        if self.single_king() != Some(1) || self.total > 3 {
            return false;
        }
        let some = |kinds: &[Kind]| kinds.iter().map(|&k| self.has(k)).sum::<u8>();
        match self.total - 1 {
            1 if near_border => some(HELPLESS_NEAR_BORDER) == 1,
            2 if near_border => self.has(N) == 2,
            1 => some(HELPLESS_ALONE) == 1,
            2 => {
                some(HELPLESS_IN_PAIRS) + self.bishops[0] + self.bishops[1] == 2
                    || self.has(R) == 1 && some(HELPLESS_WITH_ROOK) == 1
                    || self.has(AR) == 1 && some(HELPLESS_WITH_ARCHBISHOP) == 1
            }
            _ => false,
        }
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
    if white.is_bare() && black.is_bare() {
        return true;
    }
    [(white, black), (black, white)].into_iter().any(|(a, b)| {
        let (Some(ka), Some(kb)) = (a.single_king(), b.single_king()) else {
            // Exactly one other case is drawn.
            return a.is_just(Kind::Amazon) && b.is_just(Kind::RoyalCentaur);
        };
        DRAWN_PAIRS
            .iter()
            .any(|(x, ys)| a.fits(x, ka) && ys.iter().any(|y| b.fits(y, kb)))
            || ka == 0 && b.fits(&NOTHING, kb) && DRAWN_WITHOUT_KING.iter().any(|x| a.fits(x, 0))
    })
}

/// With an edge to help, only a single knight and bishops that all stand on one
/// colour are too little.
fn drawn_near_border(white: &Army, black: &Army) -> bool {
    if white.is_bare() && black.is_bare() {
        return true;
    }
    let (Some(kw), Some(kb)) = (white.single_king(), black.single_king()) else {
        return false;
    };
    let one_colour = with((MANY, 0), &[]);
    let knight = only(&[(N, 1)]);
    white.fits(&knight, kw) && black.fits(&NOTHING, kb)
        || white.fits(&NOTHING, kw) && black.fits(&knight, kb)
        || white.fits(&one_colour, kw)
            && black.fits(&one_colour, kb)
            && (0..2).any(|shade| white.bishops[shade] + black.bishops[shade] == 0)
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
        let near = self.rules.border.is_near();
        while needed < 3 && (self.drawn(&army, &prey) || army.is_helpless(near)) {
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
