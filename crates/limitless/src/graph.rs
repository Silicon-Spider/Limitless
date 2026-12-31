//! The board as a graph of mutual neighbours.
//!
//! An unbounded board cannot be an array, and stepping along a ray square by
//! square is hopeless when the next piece may be a million squares away. What
//! sliding pieces need to know is only ever *who is next in this direction*, so
//! that is what the board stores: every piece is a [`Node`] holding a link to
//! its nearest neighbour in each line direction.
//!
//! * The first blocker of a slider is one memory read.
//! * Checks, pins, x-rays, attackers and defenders of a piece are short walks
//!   along links starting at that piece.
//! * Lifting a piece off the board joins its two neighbours on every line. The
//!   lifted node keeps its own links, so putting it back is the same handful of
//!   writes in reverse and needs no search ("dancing links").
//! * A capture needs no search either: the capturing piece takes over the links
//!   of its victim.
//!
//! Only a quiet move onto an empty square has to look anything up. For that
//! there is one small table with two regions. The *line* region maps a line to
//! some piece standing on it, from which the neighbours are found by walking;
//! the *square* region maps a square to the piece on it. Both are indexed by the
//! low bits of the coordinates, which wraps the infinite board onto a torus:
//! pieces within one window never collide and distant strays are resolved by
//! probing. Entries are bare piece ids, so the whole table stays in cache.
//!
//! Every write to that table is journalled. Undoing a move rolls the journal
//! back, which restores the table bit for bit and makes ordinary deletion
//! markers sufficient.

use crate::geometry::{AXES, ORTHODOX_AXES, Square, along, line_key};
use crate::piece::Piece;

/// Index of a piece. Ids are stable for the lifetime of a position, including
/// across captures and their undoing.
pub type Id = u16;

/// "No piece". Also the index of a sentinel node that absorbs writes.
pub const NONE: Id = 0;
/// Marks a table entry whose occupant has left; probing continues past it.
const TOMB: Id = Id::MAX;
/// Moves that may be made on top of each other before the graph is rebuilt.
pub const MAX_NESTING: usize = 512;
/// Upper limit for the number of pieces on the board.
pub const MAX_PIECES: usize = 60_000;

/// A direction is `2 * axis` for increasing `t`, `2 * axis + 1` for decreasing.
pub type Dir = usize;
pub const DIRS: usize = 2 * AXES;

#[inline(always)]
pub const fn opposite(dir: Dir) -> Dir {
    dir ^ 1
}

/// Everything about one piece, in exactly one cache line.
#[derive(Clone, Copy)]
#[repr(C, align(64))]
pub struct Node {
    /// Nearest neighbour in each direction, or [`NONE`].
    pub link: [Id; DIRS],
    pub at: Square,
    /// Hash of (piece, square), see `zobrist`.
    pub hash: u64,
    pub piece: Piece,
    /// May still double-step (pawns) or take part in castling (others).
    pub special: bool,
    /// Position in the owner's piece list.
    pub slot: u16,
}

const _: () = assert!(std::mem::size_of::<Node>() == 64);

#[derive(Clone)]
pub struct Graph {
    nodes: Vec<Node>,
    table: Vec<Id>,
    /// Previous values of overwritten table entries.
    journal: Vec<(u32, Id)>,
    /// Lines per axis region, minus one. Always `2^k - 1`.
    line_mask: usize,
    /// Squares per side of the torus, minus one. Always `2^k - 1`.
    side_mask: usize,
    side_bits: u32,
    /// Number of axes that are maintained: all eight only if a knightrider can
    /// appear on the board.
    axes: usize,
}

impl Graph {
    /// An empty board with room for `capacity` pieces.
    pub fn new(capacity: usize, rider_axes: bool) -> Graph {
        assert!(capacity <= MAX_PIECES);
        // Keep the load factor low. Besides the pieces themselves, every ply of
        // search can leave one deletion marker behind, so there must be room
        // for the longest possible line of moves or probing would never end.
        let used = capacity + MAX_NESTING;
        let lines = (2 * used).next_power_of_two().max(1024);
        let mut side_bits = 6;
        while 1usize << (2 * side_bits) < 2 * used {
            side_bits += 1;
        }
        let side = 1usize << side_bits;
        let sentinel = Node {
            link: [NONE; DIRS],
            at: Square::new(i64::MIN / 4, i64::MIN / 4),
            hash: 0,
            piece: Piece::new(crate::piece::Kind::Void, crate::piece::Color::Neutral),
            special: false,
            slot: 0,
        };
        let mut nodes = Vec::with_capacity(capacity + 1);
        nodes.push(sentinel);
        Graph {
            nodes,
            table: vec![NONE; AXES * lines + side * side],
            journal: Vec::with_capacity(4096),
            line_mask: lines - 1,
            side_mask: side - 1,
            side_bits,
            axes: if rider_axes { AXES } else { ORTHODOX_AXES },
        }
    }

    #[inline(always)]
    pub fn axes(&self) -> usize {
        self.axes
    }

    /// Number of ids handed out, including captured pieces and the sentinel.
    #[inline(always)]
    pub fn id_bound(&self) -> usize {
        self.nodes.len()
    }

    #[inline(always)]
    pub fn node(&self, id: Id) -> &Node {
        debug_assert!((id as usize) < self.nodes.len());
        // SAFETY: ids are only created by `add`, which pushes a node for each,
        // and nodes are never removed. `NONE` refers to the sentinel.
        unsafe { self.nodes.get_unchecked(id as usize) }
    }

    #[inline(always)]
    pub fn node_mut(&mut self, id: Id) -> &mut Node {
        debug_assert!((id as usize) < self.nodes.len());
        // SAFETY: as in `node`.
        unsafe { self.nodes.get_unchecked_mut(id as usize) }
    }

    /// Neighbour of a piece in a direction, or [`NONE`].
    #[inline(always)]
    pub fn next(&self, id: Id, dir: Dir) -> Id {
        self.node(id).link[dir]
    }

    /// Steps between two pieces known to share a line of `axis`.
    #[inline(always)]
    pub fn steps(&self, axis: usize, a: Id, b: Id) -> i64 {
        (along(axis, self.node(a).at) - along(axis, self.node(b).at)).abs()
    }

    // -- table access -------------------------------------------------------

    #[inline(always)]
    fn entry(&self, index: usize) -> Id {
        debug_assert!(index < self.table.len());
        // SAFETY: every index is built from the masks chosen in `new`.
        unsafe { *self.table.get_unchecked(index) }
    }

    #[inline(always)]
    fn write_entry(&mut self, index: usize, value: Id) {
        debug_assert!(index < self.table.len());
        // SAFETY: as in `entry`.
        let slot = unsafe { self.table.get_unchecked_mut(index) };
        self.journal.push((index as u32, *slot));
        *slot = value;
    }

    /// Current journal position; pass it to [`Graph::rollback`] later.
    #[inline(always)]
    pub fn mark(&self) -> u32 {
        self.journal.len() as u32
    }

    /// Restores the lookup table to its state at `mark`. Links are not
    /// journalled; they are restored by [`Graph::reattach`] and friends.
    #[inline(always)]
    pub fn rollback(&mut self, mark: u32) {
        while self.journal.len() > mark as usize {
            let (index, old) = self.journal.pop().unwrap();
            self.table[index as usize] = old;
        }
    }

    #[inline(always)]
    fn square_home(&self, s: Square) -> usize {
        let x = s.x as usize & self.side_mask;
        let y = s.y as usize & self.side_mask;
        x | y << self.side_bits
    }

    #[inline(always)]
    fn square_base(&self) -> usize {
        AXES * (self.line_mask + 1)
    }

    /// Next slot to try in the square region. The odd stride visits every slot
    /// and leaves the immediate neighbourhood, where other pieces are likely.
    #[inline(always)]
    fn square_probe(&self, home: usize) -> usize {
        (home + 1021) & ((1 << (2 * self.side_bits)) - 1)
    }

    /// The piece standing on a square, or [`NONE`].
    #[inline(always)]
    pub fn at(&self, s: Square) -> Id {
        let base = self.square_base();
        let mut home = self.square_home(s);
        loop {
            let id = self.entry(base + home);
            if id == NONE {
                return NONE;
            }
            if id != TOMB && self.node(id).at == s {
                return id;
            }
            home = self.square_probe(home);
        }
    }

    /// Table index holding `id`, which must be on the board at `s`.
    #[inline(always)]
    fn square_index_of(&self, id: Id, s: Square) -> usize {
        let base = self.square_base();
        let mut home = self.square_home(s);
        while self.entry(base + home) != id {
            home = self.square_probe(home);
        }
        base + home
    }

    #[inline(always)]
    fn occupy(&mut self, id: Id, s: Square) {
        let base = self.square_base();
        let mut home = self.square_home(s);
        loop {
            let v = self.entry(base + home);
            if v == NONE || v == TOMB {
                break;
            }
            home = self.square_probe(home);
        }
        self.write_entry(base + home, id);
    }

    #[inline(always)]
    fn vacate(&mut self, id: Id, s: Square) {
        let index = self.square_index_of(id, s);
        self.write_entry(index, TOMB);
    }

    #[inline(always)]
    fn line_home(&self, axis: usize, key: i64) -> usize {
        axis * (self.line_mask + 1) + (key as usize & self.line_mask)
    }

    #[inline(always)]
    fn line_probe(&self, index: usize) -> usize {
        let axis_base = index & !self.line_mask;
        axis_base + ((index + 101) & self.line_mask)
    }

    // -- lines --------------------------------------------------------------

    /// Neighbours of the (empty) position `t` on a line, given any piece on it.
    #[inline(always)]
    fn walk(&self, axis: usize, start: Id, t: i64) -> (Id, Id) {
        let mut n = start;
        if along(axis, self.node(n).at) < t {
            loop {
                let up = self.node(n).link[2 * axis];
                if up == NONE || along(axis, self.node(up).at) > t {
                    return (up, n);
                }
                n = up;
            }
        } else {
            loop {
                let down = self.node(n).link[2 * axis + 1];
                if down == NONE || along(axis, self.node(down).at) < t {
                    return (n, down);
                }
                n = down;
            }
        }
    }

    /// Nearest pieces on the line of family `axis` through an *empty* square,
    /// as `(towards larger t, towards smaller t)`.
    pub fn neighbours(&self, axis: usize, s: Square) -> (Id, Id) {
        debug_assert!(axis < self.axes);
        let key = line_key(axis, s);
        let mut index = self.line_home(axis, key);
        loop {
            let v = self.entry(index);
            if v == NONE {
                return (NONE, NONE);
            }
            if v != TOMB && line_key(axis, self.node(v).at) == key {
                return self.walk(axis, v, along(axis, s));
            }
            index = self.line_probe(index);
        }
    }

    // -- moving pieces ------------------------------------------------------

    /// Adds a new piece to the board and returns its id.
    pub fn add(&mut self, piece: Piece, at: Square, special: bool, hash: u64) -> Id {
        assert!(
            self.nodes.len() < self.nodes.capacity(),
            "graph capacity exceeded"
        );
        let id = self.nodes.len() as Id;
        self.nodes.push(Node {
            link: [NONE; DIRS],
            at,
            hash,
            piece,
            special,
            slot: 0,
        });
        self.attach(id, at);
        id
    }

    /// Takes a piece off the board. Its node is left untouched, so
    /// [`Graph::reattach`] can undo this as long as operations nest properly.
    #[inline]
    pub fn detach(&mut self, id: Id) {
        if self.axes == ORTHODOX_AXES {
            self.detach_axes::<ORTHODOX_AXES>(id)
        } else {
            self.detach_axes::<AXES>(id)
        }
    }

    #[inline(always)]
    fn detach_axes<const N: usize>(&mut self, id: Id) {
        let node = *self.node(id);
        for axis in 0..N {
            let (up, down) = (node.link[2 * axis], node.link[2 * axis + 1]);
            self.node_mut(up).link[2 * axis + 1] = down;
            self.node_mut(down).link[2 * axis] = up;
            // If this piece represented the line, pass that on.
            let key = line_key(axis, node.at);
            let mut index = self.line_home(axis, key);
            loop {
                let v = self.entry(index);
                if v == id {
                    let heir = if up != NONE {
                        up
                    } else if down != NONE {
                        down
                    } else {
                        TOMB
                    };
                    self.write_entry(index, heir);
                    break;
                }
                debug_assert_ne!(v, NONE, "line lost its representative");
                if v != TOMB && line_key(axis, self.node(v).at) == key {
                    break;
                }
                index = self.line_probe(index);
            }
        }
        self.vacate(id, node.at);
    }

    /// Puts a detached piece on an empty square.
    #[inline]
    pub fn attach(&mut self, id: Id, at: Square) {
        if self.axes == ORTHODOX_AXES {
            self.attach_axes::<ORTHODOX_AXES>(id, at)
        } else {
            self.attach_axes::<AXES>(id, at)
        }
    }

    #[inline(always)]
    fn attach_axes<const N: usize>(&mut self, id: Id, at: Square) {
        debug_assert_eq!(self.at(at), NONE, "square {at} is occupied");
        let mut link = [NONE; DIRS];
        for axis in 0..N {
            let key = line_key(axis, at);
            let home = self.line_home(axis, key);
            let mut index = home;
            let mut free = usize::MAX;
            loop {
                let v = self.entry(index);
                if v == NONE {
                    // Nobody on this line yet: represent it.
                    let index = if free != usize::MAX { free } else { index };
                    self.write_entry(index, id);
                    break;
                }
                if v == TOMB {
                    if free == usize::MAX {
                        free = index;
                    }
                } else if line_key(axis, self.node(v).at) == key {
                    let (up, down) = self.walk(axis, v, along(axis, at));
                    link[2 * axis] = up;
                    link[2 * axis + 1] = down;
                    self.node_mut(up).link[2 * axis + 1] = id;
                    self.node_mut(down).link[2 * axis] = id;
                    break;
                }
                index = self.line_probe(index);
            }
        }
        let node = self.node_mut(id);
        node.link = link;
        node.at = at;
        self.occupy(id, at);
    }

    /// Puts the detached piece `id` in the place of `victim`, which leaves the
    /// board but keeps its node.
    #[inline]
    pub fn replace(&mut self, victim: Id, id: Id) {
        let v = *self.node(victim);
        for axis in 0..self.axes {
            let (up, down) = (v.link[2 * axis], v.link[2 * axis + 1]);
            self.node_mut(up).link[2 * axis + 1] = id;
            self.node_mut(down).link[2 * axis] = id;
            let key = line_key(axis, v.at);
            let mut index = self.line_home(axis, key);
            loop {
                let r = self.entry(index);
                if r == victim {
                    self.write_entry(index, id);
                    break;
                }
                debug_assert_ne!(r, NONE, "line lost its representative");
                if r != TOMB && line_key(axis, self.node(r).at) == key {
                    break;
                }
                index = self.line_probe(index);
            }
        }
        let index = self.square_index_of(victim, v.at);
        self.write_entry(index, id);
        let node = self.node_mut(id);
        node.link = v.link;
        node.at = v.at;
    }

    /// Rebuilds the lookup table from scratch, which drops all deletion markers
    /// and the journal. Links and ids do not change in any observable way.
    pub fn rebuild(&mut self, on_board: &[Id]) {
        self.table.fill(NONE);
        for &id in on_board {
            self.attach(id, self.node(id).at);
        }
        self.journal.clear();
    }

    // -- undoing (links only; combine with `rollback`) ------------------------

    /// Reverses the link changes of [`Graph::attach`].
    #[inline(always)]
    pub fn unattach(&mut self, id: Id) {
        let node = *self.node(id);
        for axis in 0..self.axes {
            let (up, down) = (node.link[2 * axis], node.link[2 * axis + 1]);
            self.node_mut(up).link[2 * axis + 1] = down;
            self.node_mut(down).link[2 * axis] = up;
        }
    }

    /// Reverses the link changes of [`Graph::detach`], or of
    /// [`Graph::replace`] when called with the victim. The node must hold the
    /// links it had back then.
    #[inline(always)]
    pub fn reattach(&mut self, id: Id) {
        let node = *self.node(id);
        for axis in 0..self.axes {
            let (up, down) = (node.link[2 * axis], node.link[2 * axis + 1]);
            self.node_mut(up).link[2 * axis + 1] = id;
            self.node_mut(down).link[2 * axis] = id;
        }
    }

    /// Checks every invariant from scratch. For tests and debugging.
    pub fn validate(&self, on_board: &[Id]) -> Result<(), String> {
        for &id in on_board {
            let n = self.node(id);
            if self.at(n.at) != id {
                return Err(format!("square table misses piece {id} at {}", n.at));
            }
            for axis in 0..self.axes {
                let (key, t) = (line_key(axis, n.at), along(axis, n.at));
                let (mut up, mut down) = (NONE, NONE);
                for &o in on_board {
                    let on = self.node(o).at;
                    if o == id || line_key(axis, on) != key {
                        continue;
                    }
                    let ot = along(axis, on);
                    if ot > t && (up == NONE || ot < along(axis, self.node(up).at)) {
                        up = o;
                    }
                    if ot < t && (down == NONE || ot > along(axis, self.node(down).at)) {
                        down = o;
                    }
                }
                if (n.link[2 * axis], n.link[2 * axis + 1]) != (up, down) {
                    return Err(format!(
                        "piece {id} at {} axis {axis}: links {:?}, expected {:?}",
                        n.at,
                        (n.link[2 * axis], n.link[2 * axis + 1]),
                        (up, down)
                    ));
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::piece::{Color, Kind};
    use crate::rng::Rng;

    fn piece() -> Piece {
        Piece::new(Kind::Queen, Color::White)
    }

    fn random_square(rng: &mut Rng, span: i64) -> Square {
        let c = |rng: &mut Rng| {
            let v = rng.below(2 * span as u64 + 1) as i64 - span;
            // Now and then, far away, and often aliasing the home window.
            if rng.below(6) == 0 {
                v + 64 * (rng.below(1 << 40) as i64 - (1 << 39))
            } else {
                v
            }
        };
        Square::new(c(rng), c(rng))
    }

    #[test]
    fn random_operations_and_rollback_preserve_every_link() {
        for seed in 0..60 {
            let mut rng = Rng::new(seed);
            let riders = seed % 2 == 0;
            let count = 3 + rng.below(40) as usize;
            let mut g = Graph::new(count, riders);
            let mut board = Vec::new();
            while board.len() < count {
                let s = random_square(&mut rng, 6);
                if g.at(s) == NONE {
                    board.push(g.add(piece(), s, false, 0));
                }
            }
            g.validate(&board).unwrap();
            let pristine_table = g.table.clone();
            let pristine: Vec<Node> = g.nodes.clone();

            // Make a long line of moves, then take all of them back.
            enum Op {
                Quiet(Node, Id),
                Capture(Node, Id, Id, usize),
            }
            let mut stack = Vec::new();
            for _ in 0..60 {
                let mark = g.mark();
                let id = board[rng.below(board.len() as u64) as usize];
                let saved = *g.node(id);
                let to = random_square(&mut rng, 6);
                let target = g.at(to);
                if target == id {
                    continue;
                }
                g.detach(id);
                if target == NONE {
                    g.attach(id, to);
                    stack.push((mark, Op::Quiet(saved, id)));
                } else {
                    g.replace(target, id);
                    let i = board.iter().position(|&b| b == target).unwrap();
                    board.swap_remove(i);
                    stack.push((mark, Op::Capture(saved, id, target, i)));
                }
                g.validate(&board).unwrap();
                if board.len() == 1 {
                    break;
                }
            }
            while let Some((mark, op)) = stack.pop() {
                match op {
                    Op::Quiet(saved, id) => {
                        g.unattach(id);
                        *g.node_mut(id) = saved;
                        g.reattach(id);
                    }
                    Op::Capture(saved, id, victim, i) => {
                        g.reattach(victim);
                        *g.node_mut(id) = saved;
                        g.reattach(id);
                        board.push(victim);
                        let last = board.len() - 1;
                        board.swap(i, last);
                    }
                }
                g.rollback(mark);
                g.validate(&board).unwrap();
            }
            assert!(g.table == pristine_table, "table not restored, seed {seed}");
            for &id in &board {
                assert_eq!(g.node(id).at, pristine[id as usize].at);
                assert_eq!(g.node(id).link, pristine[id as usize].link);
            }
        }
    }

    #[test]
    fn neighbours_of_empty_squares() {
        let mut rng = Rng::new(7);
        let mut g = Graph::new(30, true);
        let mut board = Vec::new();
        while board.len() < 30 {
            let s = random_square(&mut rng, 8);
            if g.at(s) == NONE {
                board.push(g.add(piece(), s, false, 0));
            }
        }
        for _ in 0..2000 {
            let s = random_square(&mut rng, 10);
            if g.at(s) != NONE {
                continue;
            }
            for axis in 0..AXES {
                let t = along(axis, s);
                let on_line = |id: &&Id| line_key(axis, g.node(**id).at) == line_key(axis, s);
                let at = |id: &&Id| along(axis, g.node(**id).at);
                let up = board
                    .iter()
                    .filter(on_line)
                    .filter(|i| at(i) > t)
                    .min_by_key(at);
                let down = board
                    .iter()
                    .filter(on_line)
                    .filter(|i| at(i) < t)
                    .max_by_key(at);
                assert_eq!(
                    g.neighbours(axis, s),
                    (up.copied().unwrap_or(NONE), down.copied().unwrap_or(NONE))
                );
            }
        }
    }
}
