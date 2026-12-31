//! Hunting a lone king.

use crate::geometry::{Coord, Square};
use crate::graph::{Id, NONE};
use crate::piece::{Color, KING_LEAPS, Kind};
use crate::position::{Class, Position};
use crate::values::nominal;

/// Measures how much room a lone king has, and rewards the hunters for taking
/// it away.
///
/// There is no edge to drive the king to, so a mating net has to be built in the
/// open. What all nets have in common is that the king runs out of squares.
/// The measure used here is literally that: starting from the king, how many
/// squares of the surrounding window can it still walk to without stepping into
/// an attack? A rook standing on the next rank cuts the window in half, a
/// second one on the other side leaves a corridor, a world border acts as a
/// wall by itself, and bishops, hawks or anything else count for exactly what
/// they take away.
#[derive(Default)]
pub(super) struct Roam {
    seen: Vec<bool>,
    queue: Vec<(i8, i8)>,
}

const WINDOW: i64 = 6;
const SIDE: usize = 2 * WINDOW as usize + 1;
/// Below this many squares each one taken away counts [`CLOSING_IN`] times more.
const CLOSE: i32 = 40;
const CLOSING_IN: i32 = 6;
/// What every square counts by which a hunter is closer to the prey than
/// [`FAR`]. It has to be a bonus for being near, not a penalty for being far,
/// or else an army that is far away would rather give up a piece for a draw.
/// The king has to walk the whole way himself and is needed for almost every
/// mate; sliders help from afar. The values were found with `lab mates`: with
/// less, armies enjoy the space they control and never get around to the mate.
const FAR: Coord = 40;
const PULL_KING: i32 = 15;
const PULL_LEAPER: i32 = 8;
const PULL_SLIDER: i32 = 1;
/// The same for the distance of the prey from a corner in which it can be mated,
/// where that decides everything. Room must not count then: the king has to be
/// let out of the wrong corner to be driven to the right one.
const PULL_CORNER: i32 = 30;

/// Bishops that all stand on one colour, helped only by leapers, can mate a king
/// at the edge of the board in the corners of their colour only. Returns how far
/// the king is from the nearest one, if that is the situation.
fn distance_to_mating_corner(pos: &Position, hunter: Color, king: Square) -> Option<Coord> {
    let border = &pos.rules.border;
    if !border.is_near() {
        return None;
    }
    let compound = |&id: &Id| pos.kind(id).slides() != 0;
    if pos.list(hunter, Class::Leaper).iter().any(compound) {
        return None;
    }
    let mut shades = [false; 2];
    for &id in pos.list(hunter, Class::Slider) {
        if pos.kind(id) != Kind::Bishop {
            return None;
        }
        shades[pos.node(id).at.shade()] = true;
    }
    let shade = match shades {
        [true, false] => 0,
        [false, true] => 1,
        _ => return None,
    };
    [border.left, border.right]
        .into_iter()
        .flat_map(|x| [border.bottom, border.top].map(|y| Square::new(x, y)))
        .filter(|c| c.shade() == shade)
        // Walking along the edge takes as many steps as the king has files (or
        // ranks) to go, so both count.
        .map(|c| (c.x - king.x).abs() + (c.y - king.y).abs())
        .min()
}

impl Roam {
    /// Bonus for the side that hunts a lone king, from White's point of view.
    pub fn hunt(&mut self, pos: &Position, officers: &[i32; 2]) -> i32 {
        for prey in Color::PLAYERS {
            let hunter = prey.other();
            let [king] = pos.royals(prey) else { continue };
            if officers[prey.index()] > 0 || officers[hunter.index()] < nominal(Kind::Rook) {
                continue;
            }
            if !pos.rules.must_avoid_check(prey) {
                continue;
            }
            // Whoever cannot mate gains nothing by chasing the king, and must not
            // believe that a piece is worth the last pawn.
            if super::pawns_to_spare(pos, hunter).is_some_and(|n| n < 0) {
                continue;
            }
            let k = pos.node(*king).at;
            let mut bonus = match distance_to_mating_corner(pos, hunter, k) {
                Some(distance) => PULL_CORNER * (FAR - distance).max(0) as i32,
                None => {
                    let room = self.room(pos, *king, prey);
                    let area = (SIDE * SIDE) as i32;
                    area - room + CLOSING_IN * (CLOSE - room).max(0)
                }
            };
            for id in pos.officers(hunter) {
                let node = pos.node(id);
                let kind = node.piece.kind();
                let pull = if kind.is_royal() {
                    PULL_KING
                } else if kind.slides() == 0 {
                    PULL_LEAPER
                } else {
                    PULL_SLIDER
                };
                bonus += pull * (FAR - node.at.chebyshev(k)).max(0) as i32;
            }
            return if hunter == Color::White {
                bonus
            } else {
                -bonus
            };
        }
        0
    }

    fn room(&mut self, pos: &Position, king: Id, prey: Color) -> i32 {
        let hunter = prey.other();
        let node = pos.node(king);
        let k = node.at;
        self.seen.clear();
        self.seen.resize(SIDE * SIDE, false);
        self.queue.clear();
        self.queue.push((0, 0));
        self.seen[SIDE * SIDE / 2] = true;
        let mut count = 0;
        let mut head = 0;
        while head < self.queue.len() {
            let (x, y) = self.queue[head];
            head += 1;
            count += 1;
            for &(dx, dy) in &KING_LEAPS {
                let (nx, ny) = (x + dx, y + dy);
                if (nx as i64).abs() > WINDOW || (ny as i64).abs() > WINDOW {
                    continue;
                }
                let i = (ny as i64 + WINDOW) as usize * SIDE + (nx as i64 + WINDOW) as usize;
                if self.seen[i] {
                    continue;
                }
                self.seen[i] = true;
                let s = k.offset(nx as Coord, ny as Coord);
                let occupant = pos.graph.at(s);
                let blocked = occupant != NONE && !pos.node(occupant).piece.is(hunter);
                if !blocked
                    && pos.rules.border.contains(s)
                    && !pos.is_square_attacked(s, hunter, king)
                {
                    self.queue.push((nx, ny));
                }
            }
        }
        count
    }
}
