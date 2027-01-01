//! How games end.
//!
//! The order in which endings are tested, the exact meaning of repetition and
//! the moment at which material is judged insufficient all follow
//! infinitechess.org, so that games stop on the same move there and here.

use crate::geometry::Square;
use crate::piece::{Color, Kind};
use crate::position::Position;
use crate::rules::Wins;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Reason {
    Checkmate,
    RoyalCapture,
    AllRoyalsCaptured,
    AllPiecesCaptured,
    KingOfTheHill,
    Stalemate,
    Repetition,
    MoveRule,
    InsufficientMaterial,
}

/// Result of a finished game; `winner` is `None` for a draw.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Outcome {
    pub winner: Option<Color>,
    pub reason: Reason,
}

impl Outcome {
    fn win(winner: Color, reason: Reason) -> Option<Outcome> {
        Some(Outcome {
            winner: Some(winner),
            reason,
        })
    }

    fn draw(reason: Reason) -> Option<Outcome> {
        Some(Outcome {
            winner: None,
            reason,
        })
    }

    /// `1-0`, `0-1` or `1/2-1/2`.
    pub fn result(&self) -> &'static str {
        match self.winner {
            Some(Color::White) => "1-0",
            Some(_) => "0-1",
            None => "1/2-1/2",
        }
    }
}

impl Reason {
    /// Text of the `Termination` tag as infinitechess.org writes it.
    pub fn termination(self, move_rule: Option<u32>) -> String {
        match self {
            Reason::Checkmate => "Checkmate".into(),
            Reason::RoyalCapture => "Royal capture".into(),
            Reason::AllRoyalsCaptured => "All royals captured".into(),
            Reason::AllPiecesCaptured => "All pieces captured".into(),
            Reason::KingOfTheHill => "King of the hill".into(),
            Reason::Stalemate => "Stalemate".into(),
            Reason::Repetition => "Threefold repetition".into(),
            Reason::MoveRule => format!("{}-move rule", move_rule.unwrap_or(100) as f64 / 2.0),
            Reason::InsufficientMaterial => "Insufficient material".into(),
        }
    }
}

const HILL: [Square; 4] = [
    Square::new(4, 4),
    Square::new(5, 4),
    Square::new(4, 5),
    Square::new(5, 5),
];

impl Position {
    /// Whether the side that just moved has won by something other than mate.
    /// Cheap enough to call at every node.
    #[inline]
    pub fn has_just_won(&self) -> Option<Reason> {
        let winner = self.turn().other();
        let wins = self.rules.wins[winner.index()];
        if wins == Wins::CHECKMATE {
            return None;
        }
        let loser = self.turn();
        if wins.has(Wins::ALL_PIECES_CAPTURED) && self.pieces(loser).next().is_none() {
            return Some(Reason::AllPiecesCaptured);
        }
        let last = self.state().last;
        if last.captured.is_some_and(|k| k.is_royal()) {
            if wins.has(Wins::ROYAL_CAPTURE) {
                return Some(Reason::RoyalCapture);
            }
            if wins.has(Wins::ALL_ROYALS_CAPTURED) && self.royals(loser).is_empty() {
                return Some(Reason::AllRoyalsCaptured);
            }
        }
        if wins.has(Wins::KING_OF_THE_HILL)
            && last.moved == Some(Kind::King)
            && self.royals(winner).iter().any(|&k| {
                let n = self.node(k);
                n.piece.kind() == Kind::King && HILL.contains(&n.at)
            })
        {
            return Some(Reason::KingOfTheHill);
        }
        None
    }

    /// Whether the last move led to material on the list of drawn endings. The
    /// rules look at material only after a capture or promotion, or before the
    /// first move.
    #[inline]
    pub fn is_dead_draw(&self) -> bool {
        let last = self.state().last;
        (last.captured.is_some() || last.promoted || last.moved.is_none())
            && self.is_material_drawn()
    }

    /// Whether the game is over, and how.
    pub fn outcome(&mut self) -> Option<Outcome> {
        let to_move = self.turn();
        if let Some(reason) = self.has_just_won() {
            return Outcome::win(to_move.other(), reason);
        }
        if self.repetitions() >= 2 {
            return Outcome::draw(Reason::Repetition);
        }
        if !self.has_legal_move() {
            return if self.rules.must_avoid_check(to_move) && self.in_check(to_move) {
                Outcome::win(to_move.other(), Reason::Checkmate)
            } else {
                Outcome::draw(Reason::Stalemate)
            };
        }
        if self.is_move_rule_draw() {
            return Outcome::draw(Reason::MoveRule);
        }
        if self.is_dead_draw() {
            return Outcome::draw(Reason::InsufficientMaterial);
        }
        None
    }

    #[inline(always)]
    pub fn is_move_rule_draw(&self) -> bool {
        self.rules
            .move_rule
            .is_some_and(|limit| self.state().clock >= limit)
    }
}
