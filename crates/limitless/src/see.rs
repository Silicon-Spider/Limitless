//! Static exchange evaluation: who wins if everybody captures on one square?
//!
//! The pieces that slide onto a square are the nearest ones in each line
//! direction, and those behind them (x-rays) are simply the next links. For a
//! capture, the links of the victim are exactly what is needed, so no search
//! for attackers takes place at all.

use crate::few::Few;
use crate::geometry::{Square, axis_between};
use crate::graph::{DIRS, Dir, Id, NONE};
use crate::piece::{Color, Kind};
use crate::position::{Class, Move, MoveKind, Position};
use crate::values::nominal;

/// Pieces that can still join the exchange.
struct Exchange<'a> {
    pos: &'a Position,
    to: Square,
    /// Nearest piece in each direction, seen from the square.
    heads: [Id; DIRS],
    /// Pieces that reach the square by a leap; `NONE` once used.
    leapers: Few<Id, 32>,
    used: u32,
    /// Pieces to look through: the moving piece and an en passant victim.
    gone: [Id; 2],
}

impl Exchange<'_> {
    #[inline(always)]
    fn skip_gone(&self, mut id: Id, dir: Dir) -> Id {
        while id != NONE && (self.gone.contains(&id) || self.used != 0 && self.has_leapt(id)) {
            id = self.pos.graph.next(id, dir);
        }
        id
    }

    /// Whether a piece has left its place by leaping onto the square.
    fn has_leapt(&self, id: Id) -> bool {
        let mut leapers = self.leapers.iter().enumerate();
        leapers.any(|(i, &l)| l == id && self.used >> i & 1 == 1)
    }

    /// Finds the cheapest piece of `side` that can capture. Returns its
    /// nominal value, or `None`. With `take`, removes it from the exchange.
    #[inline]
    fn cheapest(&mut self, side: Color, take: bool) -> Option<i32> {
        let mut best = i32::MAX;
        let mut source = usize::MAX;
        for dir in 0..2 * self.pos.graph.axes() {
            let id = self.heads[dir];
            if id == NONE {
                continue;
            }
            let node = self.pos.node(id);
            if !node.piece.is(side) {
                continue;
            }
            let kind = node.piece.kind();
            let hits = if kind == Kind::Pawn {
                self.to.y - node.at.y == side.forward() && (self.to.x - node.at.x).abs() == 1
            } else {
                kind.slides() >> (dir / 2) & 1 == 1
            };
            let value = nominal(kind);
            if hits && value < best {
                best = value;
                source = dir;
            }
        }
        for (i, &id) in self.leapers.iter().enumerate() {
            if self.used >> i & 1 == 0 {
                let piece = self.pos.node(id).piece;
                let value = nominal(piece.kind());
                if piece.is(side) && value < best {
                    best = value;
                    source = DIRS + i;
                }
            }
        }
        if source == usize::MAX {
            return None;
        }
        if take {
            if source < DIRS {
                let next = self.pos.graph.next(self.heads[source], source);
                self.heads[source] = self.skip_gone(next, source);
            } else {
                let i = source - DIRS;
                self.used |= 1 << i;
                // A leaper may have been blocking a line at the same time.
                let id = self.leapers[i];
                if let Some(axis) = axis_between(self.to, self.pos.node(id).at)
                    && axis < self.pos.graph.axes()
                {
                    for dir in [2 * axis, 2 * axis + 1] {
                        if self.heads[dir] == id {
                            let next = self.pos.graph.next(id, dir);
                            self.heads[dir] = self.skip_gone(next, dir);
                        }
                    }
                }
            }
        }
        Some(best)
    }
}

impl Position {
    /// Whether the exchange that starts with `mv` wins at least `threshold`
    /// centipawns, if both sides capture with their cheapest piece first and
    /// stop when it suits them. Pins are ignored, and huygens and roses that
    /// are blocked at the start are taken to stay blocked.
    pub fn see_at_least(&self, mv: Move, threshold: i32) -> bool {
        if mv.kind == MoveKind::Castle {
            return threshold <= 0;
        }
        let us = self.turn();
        let them = us.other();
        let mover = self.kind(mv.id);
        let mut gain = -threshold;
        if mv.other != NONE {
            gain += nominal(self.kind(mv.other));
        }
        let mut on_square = nominal(mover);
        if let Some(kind) = mv.promo {
            on_square = nominal(kind);
            gain += on_square - nominal(Kind::Pawn);
        }
        // From here on `gain` is our result, relative to the threshold, if the
        // exchange stops now.
        if gain < 0 {
            return false; // the opponent can simply not recapture
        }
        if gain >= on_square {
            return true; // good enough even if the piece is lost for nothing
        }

        let mut ex = Exchange {
            pos: self,
            to: mv.to,
            heads: [NONE; DIRS],
            leapers: Few::default(),
            used: 0,
            gone: [mv.id, NONE],
        };
        if mv.other != NONE && mv.kind == MoveKind::Normal {
            ex.heads = self.node(mv.other).link;
        } else {
            ex.gone[1] = mv.other;
            for axis in 0..self.graph.axes() {
                let (up, down) = self.graph.neighbours(axis, mv.to);
                ex.heads[2 * axis] = up;
                ex.heads[2 * axis + 1] = down;
            }
        }
        for dir in 0..2 * self.graph.axes() {
            ex.heads[dir] = ex.skip_gone(ex.heads[dir], dir);
        }
        for side in Color::PLAYERS {
            for class in [Class::Leaper, Class::Royal] {
                for &id in self.list(side, class) {
                    let n = self.node(id);
                    let kind = n.piece.kind();
                    let leaps = kind.leaps_by(mv.to.x - n.at.x, mv.to.y - n.at.y);
                    if id != mv.id
                        && (leaps
                            || matches!(kind, Kind::Huygen | Kind::Rose)
                                && self.attacks(id, mv.to, mv.id))
                        && !ex.leapers.push(id)
                    {
                        break;
                    }
                }
            }
        }

        let royal = |value: i32| value >= crate::values::ROYAL;
        loop {
            // The opponent takes the piece on the square.
            let Some(value) = ex.cheapest(them, true) else {
                return true;
            };
            if royal(value) && ex.cheapest(us, false).is_some() {
                return true; // a king cannot capture a protected piece
            }
            gain -= on_square;
            on_square = value;
            // We have to take back to get above the threshold again.
            let Some(value) = ex.cheapest(us, true) else {
                return false;
            };
            if royal(value) && ex.cheapest(them, false).is_some() {
                return false;
            }
            gain += on_square;
            on_square = value;
            if gain < 0 {
                return false;
            }
            if gain >= on_square {
                return true;
            }
        }
    }

    /// Exact value of an exchange. Slow; for tests and display.
    pub fn see(&self, mv: Move) -> i32 {
        let (mut lo, mut hi) = (-4 * crate::values::ROYAL, 4 * crate::values::ROYAL);
        while lo < hi {
            let mid = (lo + hi + 1).div_euclid(2);
            if self.see_at_least(mv, mid) {
                lo = mid;
            } else {
                hi = mid - 1;
            }
        }
        lo
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::icn::parse_move;

    /// Exchange value of a move, in terms of piece values.
    fn see(icn: &str, mv: &str) -> i32 {
        let mut pos = Position::from_icn(icn).unwrap();
        let mv = pos.find_move(parse_move(mv).unwrap()).expect("legal move");
        pos.see(mv)
    }

    fn v(kind: Kind) -> i32 {
        nominal(kind)
    }

    #[test]
    fn simple_captures() {
        use Kind::*;
        // Undefended and defended pawn.
        assert_eq!(see("w K0,0|R5,5|p5,9|k20,20", "5,5>5,9"), v(Pawn));
        assert_eq!(
            see("w K0,0|R5,5|p5,9|p4,10|k20,20", "5,5>5,9"),
            v(Pawn) - v(Rook)
        );
        // Pawn takes a defended knight.
        assert_eq!(
            see("w K0,0|P4,8|n5,9|p4,10|k20,20", "4,8>5,9"),
            v(Knight) - v(Pawn)
        );
        // Distances do not matter.
        assert_eq!(
            see(
                "w K0,0|R5,-1000000|p5,9|b1000,1004|k20,20",
                "5,-1000000>5,9"
            ),
            v(Pawn) - v(Rook)
        );
    }

    /// A leaper that has captured no longer blocks the line it stood on.
    #[test]
    fn a_line_opens_when_a_leaper_joins_in() {
        // Hawk, rook and queen on one file; the hawk jumps over the rook.
        let icn = "w K0,-9|k20,20|P4,4|R5,1|R5,0|p5,5|r5,7|ha5,8|q5,9";
        assert_eq!(see(icn, "4,4>5,5"), 0);
        assert_eq!(see(&icn.replace("|q5,9", ""), "4,4>5,5"), v(Kind::Pawn));
    }

    #[test]
    fn x_rays_join_in() {
        use Kind::*;
        // Rook behind rook against one defender: win the pawn, trade rooks.
        assert_eq!(see("w K0,0|R5,5|R5,2|p5,9|r9,9|k20,20", "5,5>5,9"), v(Pawn));
        // Two defenders: the second attacker is lost as well.
        assert_eq!(
            see("w K0,0|R5,5|R5,2|p5,9|r9,9|r12,9|k20,20", "5,5>5,9"),
            v(Pawn) - v(Rook)
        );
        // Queen behind a bishop, bishop behind a pawn.
        assert_eq!(
            see("w K0,0|P4,8|B2,6|p5,9|q5,30|k20,20", "4,8>5,9"),
            v(Pawn)
        );
        // A knight that is taken with was also blocking a rook.
        assert_eq!(
            see("w K0,0|N4,7|p5,9|r5,20|k20,20", "4,7>5,9"),
            v(Pawn) - v(Knight)
        );
    }

    #[test]
    fn quiet_moves_and_safety() {
        use Kind::*;
        assert_eq!(see("w K0,0|R5,5|k20,20", "5,5>5,9"), 0);
        // Moving into a pawn's reach loses the piece.
        assert_eq!(see("w K0,0|R5,5|p6,10|k20,20", "5,5>5,9"), -v(Rook));
        // Unless it is protected, then the pawn is won back.
        assert_eq!(
            see("w K0,0|R5,5|R5,1|p6,10|k20,20", "5,5>5,9"),
            v(Pawn) - v(Rook)
        );
    }

    #[test]
    fn kings_do_not_capture_protected_pieces() {
        use Kind::*;
        assert_eq!(see("w K0,0|R5,5|p5,9|k5,10", "5,5>5,9"), v(Pawn) - v(Rook));
        assert_eq!(see("w K0,0|R5,5|R5,2|p5,9|k5,10", "5,5>5,9"), v(Pawn));
        assert_eq!(see("w K0,0|R5,5|B1,5|p5,9|k5,10", "5,5>5,9"), v(Pawn));
    }

    #[test]
    fn fairy_attackers() {
        use Kind::*;
        // Knightrider from afar protects along its own line.
        assert_eq!(
            see("w K0,0|R5,5|p5,9|nr15,29|k30,20", "5,5>5,9"),
            v(Pawn) - v(Rook)
        );
        // A blocked one does not.
        assert_eq!(
            see("w K0,0|R5,5|p5,9|nr15,29|P10,19|k30,20", "5,5>5,9"),
            v(Pawn)
        );
        // Huygen at distance 7 protects, at distance 8 it does not.
        assert_eq!(
            see("w K0,0|R5,5|p5,9|hu12,9|k30,20", "5,5>5,9"),
            v(Pawn) - v(Rook)
        );
        assert_eq!(see("w K0,0|R5,5|p5,9|hu13,9|k30,20", "5,5>5,9"), v(Pawn));
        // Hawk two squares away, camel and rose.
        assert_eq!(
            see("w K0,0|R5,5|p5,9|ha7,11|k30,20", "5,5>5,9"),
            v(Pawn) - v(Rook)
        );
        assert_eq!(
            see("w K0,0|R5,5|p5,9|ca8,10|k30,20", "5,5>5,9"),
            v(Pawn) - v(Rook)
        );
        assert_eq!(
            see("w K0,0|R5,5|p5,9|ro8,12|k30,20", "5,5>5,9"),
            v(Pawn) - v(Rook)
        );
    }

    #[test]
    fn promotions_and_en_passant() {
        use Kind::*;
        let gain = v(Queen) - v(Pawn);
        assert_eq!(see("w (8|1) K0,0|P5,7|k20,20", "5,7>5,8=Q"), gain);
        assert_eq!(see("w (8|1) K0,0|P5,7|r9,8|k20,20", "5,7>5,8=Q"), -v(Pawn));
        assert_eq!(
            see("w (8|1) K0,0|P5,7|n6,8|k20,20", "5,7>6,8=Q"),
            v(Knight) + gain
        );
        assert_eq!(see("w 6,6 K0,0|P5,5|p6,5|k20,20", "5,5>6,6"), v(Pawn));
        // The captured pawn opens the file for the defender.
        assert_eq!(see("w 6,6 K0,0|P5,5|p6,5|r6,-3|k20,20", "5,5>6,6"), 0);
    }

    /// Compares with a plain recursive exchange search on random positions.
    #[test]
    fn agrees_with_exhaustive_exchange_search() {
        fn exchange(pos: &mut Position, to: Square, floor: i32) -> i32 {
            // Best result for the side to move of capturing on `to`, or not.
            let us = pos.turn();
            let target = pos.graph.at(to);
            let mut attackers = Vec::new();
            pos.attackers_of(to, us, NONE, &mut attackers);
            let mut defenders = Vec::new();
            pos.attackers_of(to, us.other(), NONE, &mut defenders);
            attackers.sort_by_key(|&id| nominal(pos.kind(id)));
            let Some(&id) = attackers.first() else {
                return floor;
            };
            let won = nominal(pos.kind(target));
            pos.make(Move::new(id, to, target));
            // A king must not capture what is protected.
            let mut again = Vec::new();
            pos.attackers_of(to, pos.turn(), NONE, &mut again);
            let legal = !(pos.kind(id).is_royal() && !again.is_empty());
            let result = if legal {
                won - exchange(pos, to, 0)
            } else {
                i32::MIN
            };
            pos.unmake();
            result.max(floor)
        }
        let data = include_str!("../tests/data/site_moves.txt");
        let mut compared = 0;
        for line in data
            .lines()
            .filter(|l| !l.starts_with('#') && !l.contains("capt"))
        {
            let icn = line.split('\t').next().unwrap();
            // Promotions during an exchange are not modelled.
            let mut pos = Position::from_icn(&icn.replace("(5;q,n|-3;q,n)", "")).unwrap();
            if icn.contains(';')
                || pos
                    .pieces(Color::White)
                    .chain(pos.pieces(Color::Black))
                    .any(|id| matches!(pos.kind(id), Kind::Huygen | Kind::Rose))
                || Color::PLAYERS.iter().any(|&c| pos.royals(c).len() > 1)
            {
                continue;
            }
            let info = pos.check_info();
            for mv in pos.legal_candidates(crate::movegen::Breadth::Narrow) {
                if mv.kind != MoveKind::Normal || pos.kind(mv.id).is_royal() || info.in_check() {
                    continue;
                }
                let first = if mv.other == NONE {
                    0
                } else {
                    nominal(pos.kind(mv.other))
                };
                pos.make(mv);
                let expected = first - exchange(&mut pos, mv.to, 0);
                pos.unmake();
                assert_eq!(
                    pos.see(mv),
                    expected,
                    "{icn}: {}",
                    crate::icn::write_move(&pos, mv)
                );
                compared += 1;
            }
        }
        assert!(compared > 1000, "{compared}");
    }
}
