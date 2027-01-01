//! What the search remembers about moves and evaluations.
//!
//! All tables are indexed by piece and destination, the latter relative to the
//! centre of the initial position. Destinations are wrapped
//! onto a small torus, so squares sixteen (or eight) apart share an entry. That
//! sounds crude, but nearly all play happens in one small region, and small
//! tables fill with useful data quickly.

use super::params::sp;
use crate::geometry::Square;
use crate::piece::{Color, KINDS, Kind, Piece};
use crate::position::{Position, Setup};

/// Bound on the absolute value of any history entry.
pub const LIMIT: i32 = 16_384;

const BUCKETS: usize = 256;
const SMALL_BUCKETS: usize = 64;
const PIECES: usize = 64;
const PAWN_STRUCTURES: usize = 512;
const CORRECTIONS: usize = 1 << 14;
/// Correction entries are in 1/`GRAIN` centipawns.
const GRAIN: i32 = 128;

#[inline(always)]
fn bucket(s: Square) -> usize {
    (s.x & 15 | (s.y & 15) << 4) as usize
}

#[inline(always)]
fn small_bucket(s: Square) -> usize {
    (s.x & 7 | (s.y & 7) << 3) as usize
}

/// Moves an entry towards the sign of `bonus`, with diminishing returns so that
/// it can never leave ±[`LIMIT`].
#[inline(always)]
fn nudge(entry: &mut i16, bonus: i32) {
    let b = bonus.clamp(-LIMIT, LIMIT);
    *entry += (b - *entry as i32 * b.abs() / LIMIT) as i16;
}

/// Identifies "piece moved to square" as context for later moves. The default
/// value stands for "no move" and selects a table nobody ever writes to.
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub struct Context(u32);

pub struct Histories {
    quiet: Vec<[i16; BUCKETS]>,
    capture: Vec<[[i16; KINDS]; SMALL_BUCKETS]>,
    pawn: Vec<[[i16; SMALL_BUCKETS]; PIECES]>,
    /// Rows are contexts, columns are moves.
    continuation: Vec<i16>,
    /// Compact numbering of the pieces that can occur in the current game, so
    /// that the continuation table does not reserve room for absent ones.
    slots: [u8; 96],
    slot_count: usize,
    correction: [Vec<i16>; 3],
}

impl Histories {
    pub fn new() -> Histories {
        Histories {
            quiet: vec![[0; BUCKETS]; PIECES],
            capture: vec![[[0; KINDS]; SMALL_BUCKETS]; PIECES],
            pawn: vec![[[0; SMALL_BUCKETS]; PIECES]; PAWN_STRUCTURES],
            continuation: Vec::new(),
            slots: [u8::MAX; 96],
            slot_count: 0,
            correction: std::array::from_fn(|_| vec![0; 2 * CORRECTIONS]),
        }
    }

    /// Makes room for all pieces that can occur in a game starting from this
    /// position. Learned values survive unless new kinds of pieces appear.
    pub fn prepare(&mut self, setup: &Setup) {
        let mut wanted = [false; 96];
        for p in &setup.pieces {
            wanted[p.piece.index()] = true;
        }
        for color in Color::PLAYERS {
            for &kind in &setup.rules.promotion[color.index()].kinds {
                wanted[Piece::new(kind, color).index()] = true;
            }
        }
        for kind in [Kind::Obstacle, Kind::Void] {
            wanted[Piece::new(kind, Color::Neutral).index()] = false;
        }
        if (0..96).all(|i| !wanted[i] || self.slots[i] != u8::MAX) && self.slot_count > 0 {
            return;
        }
        self.slots = [u8::MAX; 96];
        self.slot_count = 0;
        for i in 0..96 {
            if wanted[i] {
                self.slots[i] = self.slot_count as u8;
                self.slot_count += 1;
            }
        }
        let row = self.slot_count * SMALL_BUCKETS;
        self.continuation = vec![0; (row + 1) * row];
    }

    pub fn clear(&mut self) {
        let slots = self.slots;
        let count = self.slot_count;
        *self = Histories::new();
        self.slots = slots;
        self.slot_count = count;
        let row = count * SMALL_BUCKETS;
        self.continuation = vec![0; (row + 1) * row];
    }

    /// Lets old knowledge fade between moves of a game.
    pub fn age(&mut self) {
        self.quiet
            .iter_mut()
            .flatten()
            .for_each(|v| *v = (*v as i32 * 3 / 4) as i16);
        self.capture
            .iter_mut()
            .flatten()
            .flatten()
            .for_each(|v| *v = (*v as i32 * 3 / 4) as i16);
    }

    #[inline(always)]
    fn column(&self, piece: Piece, to: Square) -> usize {
        self.slots[piece.index()] as usize * SMALL_BUCKETS + small_bucket(to)
    }

    pub fn context(&self, pos: &Position, piece: Piece, to: Square) -> Context {
        Context(self.column(piece, pos.relative(to)) as u32 + 1)
    }

    #[inline(always)]
    fn continuation_index(&self, context: Context, piece: Piece, to: Square) -> usize {
        context.0 as usize * self.slot_count * SMALL_BUCKETS + self.column(piece, to)
    }

    /// Combined history of a quiet move, about ±4 x [`LIMIT`].
    #[inline]
    pub fn quiet(&self, pos: &Position, piece: Piece, to: Square, contexts: &[Context; 3]) -> i32 {
        let to = pos.relative(to);
        let main = self.quiet[piece.index()][bucket(to)] as i32;
        let pawns = pos.state().pawn_key as usize % PAWN_STRUCTURES;
        let pawn = self.pawn[pawns][piece.index()][small_bucket(to)] as i32;
        let c =
            |i: usize| self.continuation[self.continuation_index(contexts[i], piece, to)] as i32;
        main + pawn + c(0) + c(1) + c(2) / 2
    }

    #[inline]
    pub fn update_quiet(
        &mut self,
        pos: &Position,
        piece: Piece,
        to: Square,
        contexts: &[Context; 3],
        bonus: i32,
    ) {
        let to = pos.relative(to);
        nudge(&mut self.quiet[piece.index()][bucket(to)], bonus);
        let pawns = pos.state().pawn_key as usize % PAWN_STRUCTURES;
        nudge(
            &mut self.pawn[pawns][piece.index()][small_bucket(to)],
            bonus,
        );
        for &c in contexts {
            if c != Context::default() {
                let i = self.continuation_index(c, piece, to);
                nudge(&mut self.continuation[i], bonus);
            }
        }
    }

    #[inline(always)]
    pub fn capture(&self, pos: &Position, piece: Piece, to: Square, victim: Kind) -> i32 {
        self.capture[piece.index()][small_bucket(pos.relative(to))][victim.index()] as i32
    }

    #[inline(always)]
    pub fn update_capture(
        &mut self,
        pos: &Position,
        piece: Piece,
        to: Square,
        victim: Kind,
        bonus: i32,
    ) {
        nudge(
            &mut self.capture[piece.index()][small_bucket(pos.relative(to))][victim.index()],
            bonus,
        );
    }

    // -- correction of the static evaluation -----------------------------------

    fn correction_slots(pos: &Position) -> [usize; 3] {
        let side = pos.turn().index() * CORRECTIONS;
        let s = pos.state();
        [s.pawn_key, s.piece_key[0], s.piece_key[1]].map(|k| side + k as usize % CORRECTIONS)
    }

    /// How far off, in centipawns, the static evaluation has been in positions
    /// that share the pawn structure or one side's pieces with this one.
    #[inline]
    pub fn correction(&self, pos: &Position) -> i32 {
        let [p, w, b] = Self::correction_slots(pos);
        let sum = self.correction[0][p] as i32 * sp::corr_pawn()
            + (self.correction[1][w] as i32 + self.correction[2][b] as i32) * sp::corr_pieces();
        sum / (128 * GRAIN)
    }

    /// Learns from the difference between search result and static evaluation.
    pub fn update_correction(&mut self, pos: &Position, difference: i32, depth: i32) {
        const CAP: i32 = LIMIT / 4;
        let bonus = (difference * GRAIN * depth.min(12) / 24).clamp(-CAP, CAP);
        for (table, slot) in self.correction.iter_mut().zip(Self::correction_slots(pos)) {
            nudge(&mut table[slot], bonus);
        }
    }
}

impl Default for Histories {
    fn default() -> Self {
        Self::new()
    }
}

/// Reward for a move that caused a cutoff at this depth.
#[inline(always)]
pub fn bonus(depth: i32) -> i32 {
    (sp::bonus_slope() * depth - 80).clamp(0, sp::bonus_max())
}

/// Penalty for a move that was tried before and did not.
#[inline(always)]
pub fn malus(depth: i32) -> i32 {
    (sp::malus_slope() * depth - 80).clamp(0, sp::malus_max())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn entries_stay_within_bounds_and_forget() {
        let mut e = 0i16;
        for _ in 0..1000 {
            nudge(&mut e, 2000);
        }
        assert!(e as i32 > LIMIT * 9 / 10 && e as i32 <= LIMIT);
        nudge(&mut e, -2000);
        assert!(
            (e as i32) < LIMIT - 1500,
            "a full entry reacts strongly to bad news"
        );
        for _ in 0..1000 {
            nudge(&mut e, -LIMIT * 5);
        }
        assert!(e as i32 >= -LIMIT);
    }

    #[test]
    fn sides_and_contexts_do_not_mix() {
        let pos = Position::new(&crate::variants::find("Classical").unwrap().setup()).unwrap();
        let mut h = Histories::new();
        h.prepare(&pos.setup());
        let white = Piece::new(Kind::Knight, Color::White);
        let black = Piece::new(Kind::Knight, Color::Black);
        let to = Square::new(3, 3);
        let ctx = [
            h.context(&pos, black, to),
            Context::default(),
            Context::default(),
        ];
        h.update_quiet(&pos, white, to, &ctx, 1000);
        assert!(h.quiet(&pos, white, to, &ctx) > 2500);
        assert!(h.quiet(&pos, white, to, &[Context::default(); 3]) < 2100);
        assert_eq!(h.quiet(&pos, black, to, &ctx), 0);
        assert_eq!(h.quiet(&pos, white, Square::new(4, 3), &ctx), 0);
        h.update_capture(&pos, white, to, Kind::Rook, 500);
        assert_eq!(h.capture(&pos, black, to, Kind::Rook), 0);
        assert_eq!(h.capture(&pos, white, to, Kind::Queen), 0);
        assert!(h.capture(&pos, white, to, Kind::Rook) > 0);
    }

    #[test]
    fn corrections_converge_to_the_observed_error() {
        let pos = Position::new(&crate::variants::find("Core").unwrap().setup()).unwrap();
        let mut h = Histories::new();
        for _ in 0..200 {
            let left = 60 - h.correction(&pos);
            h.update_correction(&pos, left, 8);
        }
        assert!(
            (h.correction(&pos) - 60).abs() <= 8,
            "{}",
            h.correction(&pos)
        );
    }
}
