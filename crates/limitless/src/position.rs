//! Game state: pieces, side to move, rights, clocks, and making moves.

use crate::geometry::{COORD_LIMIT, Coord, Square};
use crate::graph::{Graph, Id, MAX_PIECES, NONE, Node};
use crate::piece::{Color, KINDS, Kind, Piece, RIDER_AXES};
use crate::rules::{Rules, Wins};
use crate::values::sensible_promotions;
use crate::zobrist;

/// What a move does besides carrying a piece to its destination.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u8)]
pub enum MoveKind {
    /// Quiet move, capture or promotion.
    Normal,
    /// Pawn double step; leaves an en passant target behind.
    DoubleStep,
    EnPassant,
    /// The king moves two squares towards `Move::other`, which jumps over it.
    Castle,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Move {
    pub to: Square,
    /// The moving piece.
    pub id: Id,
    /// The captured piece, or the partner in castling, or [`NONE`].
    pub other: Id,
    pub kind: MoveKind,
    /// What a pawn promotes to.
    pub promo: Option<Kind>,
}

const _: () = assert!(std::mem::size_of::<Move>() == 24);

impl Move {
    /// Placeholder that is not a legal move in any position.
    pub const NULL: Move = Move {
        to: Square::new(0, 0),
        id: NONE,
        other: NONE,
        kind: MoveKind::Normal,
        promo: None,
    };

    #[inline(always)]
    pub fn new(id: Id, to: Square, captured: Id) -> Move {
        Move {
            to,
            id,
            other: captured,
            kind: MoveKind::Normal,
            promo: None,
        }
    }

    #[inline(always)]
    pub fn is_null(self) -> bool {
        self.id == NONE
    }

    #[inline(always)]
    pub fn is_capture(self) -> bool {
        self.other != NONE && self.kind != MoveKind::Castle
    }

    /// Captured piece or [`NONE`].
    #[inline(always)]
    pub fn captured(self) -> Id {
        if self.kind == MoveKind::Castle {
            NONE
        } else {
            self.other
        }
    }

    /// Neither captures nor promotes.
    #[inline(always)]
    pub fn is_quiet(self) -> bool {
        !self.is_capture() && self.promo.is_none()
    }
}

/// En passant opportunity created by the previous move.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct EnPassant {
    /// Square that was jumped over.
    pub target: Square,
    /// The pawn that can be taken.
    pub pawn: Id,
}

/// What the previous move did, as far as the rules care.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct LastMove {
    /// Kind of the piece that moved (before promotion); `None` if no move has
    /// been made yet.
    pub moved: Option<Kind>,
    pub captured: Option<Kind>,
    pub promoted: bool,
}

/// The part of the position that is saved and restored wholesale.
#[derive(Clone, Copy)]
pub struct State {
    /// Hash of everything that distinguishes positions.
    pub key: u64,
    /// Hash of the pawns alone (and of the rules).
    pub pawn_key: u64,
    /// Hash of all other pieces, per side.
    pub piece_key: [u64; 2],
    /// Half-moves since the last capture or pawn move.
    pub clock: u32,
    pub ep: Option<EnPassant>,
    pub last: LastMove,
    /// Plies since the last null move (or since the start), which bounds how
    /// far back repetitions can lie.
    pub plies_since_null: u32,
}

#[derive(Clone)]
struct Undo {
    state: State,
    mv: Move,
    /// Journal position of the graph before the move.
    mark: u32,
    /// Length of `Position::lost_rights` before the move.
    rights_mark: u32,
    /// The moving piece's node before the move.
    saved: Node,
}

/// Piece lists are split by how a piece attacks, because attack queries treat
/// the classes differently.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u8)]
pub enum Class {
    Pawn = 0,
    /// Moves only along lines, so attacks can be read off the graph.
    Slider = 1,
    /// Leaps, or combines leaps and slides, or moves in some other odd way.
    Leaper = 2,
    Royal = 3,
}

const CLASSES: usize = 4;

/// Games that start with more royals than this are not played for checkmate.
const MAX_CHECKMATE_ROYALS: usize = 6;

/// Castling partners must be at least this many squares apart.
pub const MIN_CASTLING_DISTANCE: Coord = 3;

impl Kind {
    /// Whether the piece takes the king's part in castling. Any other piece
    /// except a pawn may take the rook's part.
    #[inline(always)]
    pub const fn can_castle(self) -> bool {
        matches!(self, Kind::King | Kind::RoyalCentaur)
    }

    #[inline(always)]
    pub const fn class(self) -> Class {
        match self {
            Kind::Pawn => Class::Pawn,
            Kind::Bishop | Kind::Rook | Kind::Queen | Kind::Knightrider => Class::Slider,
            Kind::King | Kind::RoyalQueen | Kind::RoyalCentaur => Class::Royal,
            _ => Class::Leaper,
        }
    }
}

/// A piece in a position description.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Placement {
    pub piece: Piece,
    pub at: Square,
    pub special: bool,
}

/// A position as plain data, for setup and output.
#[derive(Clone, PartialEq, Debug)]
pub struct Setup {
    pub rules: Rules,
    pub turn: Color,
    pub pieces: Vec<Placement>,
    pub en_passant: Option<Square>,
    pub clock: u32,
    pub fullmove: u32,
}

impl Setup {
    fn map(&self, square: impl Fn(Square) -> Square) -> Setup {
        let mut out = self.clone();
        for p in &mut out.pieces {
            p.at = square(p.at);
        }
        out.en_passant = self.en_passant.map(&square);
        out
    }

    /// The same position somewhere else on the plane.
    pub fn shifted(&self, dx: Coord, dy: Coord) -> Setup {
        Setup {
            rules: self.rules.shifted(dx, dy),
            ..self.map(|s| s.offset(dx, dy))
        }
    }

    /// The same position seen in a mirror, left and right exchanged.
    pub fn mirrored(&self) -> Setup {
        let mut out = self.map(|s| Square::new(-s.x, s.y));
        let b = self.rules.border;
        out.rules.border.left = -b.right;
        out.rules.border.right = -b.left;
        out
    }

    /// The same position with the players exchanged: colours swapped and the
    /// board turned upside down.
    pub fn exchanged(&self) -> Setup {
        let mut out = self.map(|s| Square::new(s.x, -s.y));
        for p in &mut out.pieces {
            p.piece = Piece::new(p.piece.kind(), p.piece.color().other());
        }
        out.turn = self.turn.other();
        out.rules.wins.swap(0, 1);
        out.rules.promotion.swap(0, 1);
        for p in &mut out.rules.promotion {
            p.ranks.iter_mut().for_each(|r| *r = -*r);
        }
        let b = self.rules.border;
        out.rules.border.bottom = -b.top;
        out.rules.border.top = -b.bottom;
        out
    }
}

/// Rounded average location of the players' pieces.
fn center_of_mass(pieces: &[Placement]) -> Square {
    let (mut x, mut y, mut n) = (0i128, 0i128, 0i128);
    for p in pieces.iter().filter(|p| p.piece.color() != Color::Neutral) {
        x += p.at.x as i128;
        y += p.at.y as i128;
        n += 1;
    }
    let n = n.max(1);
    // Rounding down, not towards zero, so that the centre moves with the pieces.
    Square::new(x.div_euclid(n) as Coord, y.div_euclid(n) as Coord)
}

#[derive(Clone)]
pub struct Position {
    pub graph: Graph,
    pub rules: Rules,
    turn: Color,
    state: State,
    lists: [[Vec<Id>; CLASSES]; 3],
    count: [[u16; KINDS]; 3],
    undo: Vec<Undo>,
    /// Nodes of castling partners, which `Undo` has no room for.
    castle_undo: Vec<Node>,
    /// Keys of all earlier positions of the game, including the search path.
    keys: Vec<u64>,
    /// Full-move number at setup and half-moves made since then.
    first_fullmove: u32,
    game_plies: u32,
    /// Pieces that lost their castling right because the last possible partner
    /// moved away or was captured.
    lost_rights: Vec<Id>,
    /// Promotions worth considering per side, best first.
    promotions: [Vec<Kind>; 2],
    /// Hash of the rules, for caches that outlive a game.
    /// The border is not just a formality.
    bounded: bool,
    /// How many times in a row each side has been in check when it was to move,
    /// up to and including its latest turn. Counted for moves actually played.
    check_runs: [u16; 2],
    /// Centre of the initial position. Hashes and stored moves are relative to
    /// it, so that play does not depend on where on the plane the game is.
    origin: Square,
}

/// Largest value of the clock and of the move number that a position can start with.
const MAX_COUNTER: u32 = 1 << 30;

/// Hash of the rules. It is part of every key, because the same arrangement of
/// pieces means something else with a border nearby or without promotion. Like the
/// squares of the pieces, those of the rules are measured from `origin`: a game has
/// the same keys wherever on the plane it is played.
fn rules_key(rules: &Rules, origin: Square) -> u64 {
    // Only the hill does not move.
    let hill = rules.wins.iter().any(|w| w.has(Wins::KING_OF_THE_HILL));
    let fixed = hill.then_some(origin);
    let rules = rules.shifted(-origin.x, -origin.y);
    zobrist::text(&format!("{rules:?} {fixed:?}"))
}

impl Position {
    pub fn new(setup: &Setup) -> Result<Position, String> {
        Position::around(setup, center_of_mass(&setup.pieces))
    }

    fn around(setup: &Setup, origin: Square) -> Result<Position, String> {
        if setup.pieces.len() > MAX_PIECES {
            return Err(format!("more than {MAX_PIECES} pieces"));
        }
        if setup.turn == Color::Neutral {
            return Err("side to move must be White or Black".into());
        }
        if setup.clock.max(setup.fullmove) > MAX_COUNTER {
            return Err("a move counter is too large".into());
        }
        let too_far = |v: Coord| v.abs() > COORD_LIMIT;
        if setup
            .rules
            .promotion
            .iter()
            .any(|p| p.ranks.iter().any(|&r| too_far(r)))
        {
            return Err("a promotion rank is too far away".into());
        }
        let rider = |k: Kind| k.slides() & RIDER_AXES != 0;
        let rider_axes = setup.pieces.iter().any(|p| rider(p.piece.kind()))
            || setup.pieces.iter().any(|p| p.piece.kind() == Kind::Pawn)
                && setup
                    .rules
                    .promotion
                    .iter()
                    .any(|p| p.kinds.iter().any(|&k| rider(k)));
        let mut rules = setup.rules.clone();
        let royals = setup
            .pieces
            .iter()
            .filter(|p| p.piece.kind().is_royal())
            .count();
        if royals > MAX_CHECKMATE_ROYALS {
            // With this many royals, checkmate is replaced by royal capture.
            for w in &mut rules.wins {
                if w.has(Wins::CHECKMATE) {
                    *w = w.without(Wins::CHECKMATE).with(Wins::ROYAL_CAPTURE);
                }
            }
        }
        let rules_key = rules_key(&rules, origin);
        let mut pos = Position {
            graph: Graph::new(setup.pieces.len(), rider_axes),
            rules,
            turn: setup.turn,
            state: State {
                key: rules_key,
                pawn_key: rules_key,
                piece_key: [0; 2],
                clock: setup.clock,
                ep: None,
                last: LastMove::default(),
                plies_since_null: 0,
            },
            lists: Default::default(),
            count: [[0; KINDS]; 3],
            undo: Vec::with_capacity(crate::graph::MAX_NESTING),
            castle_undo: Vec::new(),
            keys: Vec::with_capacity(1024),
            first_fullmove: setup.fullmove,
            game_plies: 0,
            lost_rights: Vec::new(),
            promotions: [0, 1].map(|c| sensible_promotions(&setup.rules.promotion[c].kinds)),
            bounded: setup.rules.border != crate::rules::Border::NONE,
            check_runs: [0; 2],
            origin,
        };
        for p in &setup.pieces {
            let (kind, color) = (p.piece.kind(), p.piece.color());
            if too_far(p.at.x) || too_far(p.at.y) {
                return Err(format!(
                    "coordinates of {:?} at {} are too large",
                    p.piece, p.at
                ));
            }
            if kind.is_neutral() != (color == Color::Neutral) {
                return Err(format!("{kind:?} cannot belong to {color:?}"));
            }
            if pos.graph.at(p.at) != NONE {
                return Err(format!("two pieces on {}", p.at));
            }
            if !setup.rules.border.contains(p.at) {
                return Err(format!(
                    "{:?} at {} is outside the world border",
                    p.piece, p.at
                ));
            }
            let special = p.special && !kind.is_neutral();
            let hash = pos.hash_of(p.piece, p.at);
            let id = pos.graph.add(p.piece, p.at, special, hash);
            pos.list_add(id);
            pos.count[color.index()][kind.index()] += 1;
            pos.toggle(p.piece, hash);
            if special {
                pos.state.key ^= zobrist::special_right(hash);
            }
        }
        if let Some(target) = setup.en_passant {
            // The pawn that just double-stepped stands one step beyond the
            // target square, seen from its own side. It may have promoted.
            let mover = setup.turn.other();
            if pos.graph.at(target) != NONE || !setup.rules.border.contains(target) {
                return Err(format!("en passant target {target} is not an empty square"));
            }
            let pawn = pos.graph.at(target.offset(0, mover.forward()));
            if pawn == NONE || !pos.graph.node(pawn).piece.is(mover) {
                return Err(format!("nothing to capture en passant for target {target}"));
            }
            pos.set_en_passant(target, pawn);
        }
        if pos.turn == Color::Black {
            pos.state.key ^= zobrist::BLACK_TO_MOVE;
        }
        Ok(pos)
    }

    /// The position as plain data.
    pub fn setup(&self) -> Setup {
        let mut ids: Vec<Id> = self.on_board().collect();
        ids.sort_unstable();
        Setup {
            rules: self.rules.clone(),
            turn: self.turn,
            pieces: ids
                .iter()
                .map(|&id| {
                    let n = self.graph.node(id);
                    Placement {
                        piece: n.piece,
                        at: n.at,
                        special: n.special,
                    }
                })
                .collect(),
            en_passant: self.state.ep.map(|e| e.target),
            clock: self.state.clock,
            fullmove: self.fullmove(),
        }
    }

    // -- simple accessors ----------------------------------------------------

    #[inline(always)]
    pub fn turn(&self) -> Color {
        self.turn
    }

    #[inline(always)]
    pub fn state(&self) -> &State {
        &self.state
    }

    #[inline(always)]
    pub fn key(&self) -> u64 {
        self.state.key
    }

    /// Whether some side of the board has an edge.
    #[inline(always)]
    pub fn is_bounded(&self) -> bool {
        self.bounded
    }

    /// Whether a square belongs to the board.
    #[inline(always)]
    pub fn in_bounds(&self, s: Square) -> bool {
        !self.bounded || self.rules.border.contains(s)
    }

    /// Whether a piece of `side` could stand on a square: it belongs to the board
    /// and is empty or holds something that can be captured.
    #[inline(always)]
    pub fn may_land(&self, s: Square, side: Color) -> bool {
        let id = self.graph.at(s);
        self.in_bounds(s)
            && (id == NONE || !self.node(id).piece.is(side) && self.kind(id) != Kind::Void)
    }

    /// Full-move number. A full move is complete when both sides have moved
    /// since setup, whoever started.
    #[inline(always)]
    pub fn fullmove(&self) -> u32 {
        self.first_fullmove + self.game_plies / 2
    }

    #[inline(always)]
    pub fn node(&self, id: Id) -> &Node {
        self.graph.node(id)
    }

    #[inline(always)]
    pub fn kind(&self, id: Id) -> Kind {
        self.graph.node(id).piece.kind()
    }

    #[inline(always)]
    pub fn list(&self, color: Color, class: Class) -> &[Id] {
        &self.lists[color.index()][class as usize]
    }

    #[inline(always)]
    pub fn royals(&self, color: Color) -> &[Id] {
        self.list(color, Class::Royal)
    }

    #[inline(always)]
    pub fn count(&self, color: Color, kind: Kind) -> usize {
        self.count[color.index()][kind.index()] as usize
    }

    /// Promotions worth considering for a side, best first.
    #[inline(always)]
    pub fn promotions(&self, color: Color) -> &[Kind] {
        &self.promotions[color.index()]
    }

    /// All pieces of a player except pawns.
    #[inline(always)]
    pub fn officers(&self, color: Color) -> impl Iterator<Item = Id> + '_ {
        let l = &self.lists[color.index()];
        l[1].iter().chain(&l[2]).chain(&l[3]).copied()
    }

    /// All pieces of a player.
    #[inline(always)]
    pub fn pieces(&self, color: Color) -> impl Iterator<Item = Id> + '_ {
        self.lists[color.index()].iter().flatten().copied()
    }

    /// Everything on the board, including neutral pieces.
    pub fn on_board(&self) -> impl Iterator<Item = Id> + '_ {
        self.lists.iter().flatten().flatten().copied()
    }

    /// Whether the side has anything besides pawns and royals, which makes
    /// zugzwang unlikely.
    #[inline(always)]
    pub fn has_officers(&self, color: Color) -> bool {
        let l = &self.lists[color.index()];
        !(l[1].is_empty() && l[2].is_empty())
    }

    /// Number of moves made since setup or the last [`Position::play`].
    #[inline(always)]
    pub fn ply(&self) -> usize {
        self.undo.len()
    }

    /// The most recent move, if it can still be undone.
    pub fn last_move(&self) -> Option<Move> {
        self.undo.last().map(|u| u.mv)
    }

    /// The centre of the initial position, from which hashing measures squares.
    #[inline(always)]
    pub fn origin(&self) -> Square {
        self.origin
    }

    /// A square relative to the centre of the initial position.
    #[inline(always)]
    pub fn relative(&self, s: Square) -> Square {
        Square::new(s.x - self.origin.x, s.y - self.origin.y)
    }

    #[inline(always)]
    fn hash_of(&self, piece: Piece, at: Square) -> u64 {
        zobrist::piece_square(piece, self.relative(at))
    }

    // -- bookkeeping -----------------------------------------------------------

    #[inline(always)]
    fn list_add(&mut self, id: Id) {
        let piece = self.graph.node(id).piece;
        let list = &mut self.lists[piece.color().index()][piece.kind().class() as usize];
        self.graph.node_mut(id).slot = list.len() as u16;
        list.push(id);
    }

    #[inline(always)]
    fn list_remove(&mut self, id: Id) {
        let node = self.graph.node(id);
        let slot = node.slot;
        let list = &mut self.lists[node.piece.color().index()][node.piece.kind().class() as usize];
        let last = list.pop().unwrap();
        if last != id {
            list[slot as usize] = last;
            self.graph.node_mut(last).slot = slot;
        }
    }

    /// Exact inverse of [`Position::list_remove`].
    #[inline(always)]
    fn list_restore(&mut self, id: Id) {
        let node = self.graph.node(id);
        let slot = node.slot as usize;
        let list = &mut self.lists[node.piece.color().index()][node.piece.kind().class() as usize];
        if slot == list.len() {
            list.push(id);
        } else {
            let moved = std::mem::replace(&mut list[slot], id);
            let end = list.len() as u16;
            list.push(moved);
            self.graph.node_mut(moved).slot = end;
        }
    }

    /// Adds or removes a piece-square key from the position hashes.
    #[inline(always)]
    fn toggle(&mut self, piece: Piece, hash: u64) {
        self.state.key ^= hash;
        if piece.kind() == Kind::Pawn {
            self.state.pawn_key ^= hash;
        } else if piece.color() != Color::Neutral {
            self.state.piece_key[piece.color().index()] ^= hash;
        }
    }

    #[inline(always)]
    fn set_en_passant(&mut self, target: Square, pawn: Id) {
        self.state.ep = Some(EnPassant { target, pawn });
        self.state.key ^= zobrist::en_passant(self.relative(target));
    }

    #[inline(always)]
    fn clear_en_passant(&mut self) {
        if let Some(ep) = self.state.ep.take() {
            self.state.key ^= zobrist::en_passant(self.relative(ep.target));
        }
    }

    // -- making moves ----------------------------------------------------------

    /// Plays a pseudo-legal move. The caller is responsible for legality.
    pub fn make(&mut self, mv: Move) {
        debug_assert!(!mv.is_null());
        let mark = self.graph.mark();
        let saved = *self.graph.node(mv.id);
        debug_assert!(
            saved.piece.is(self.turn),
            "moving a piece of the wrong side"
        );
        self.keys.push(self.state.key);
        self.undo.push(Undo {
            state: self.state,
            mv,
            mark,
            rights_mark: self.lost_rights.len() as u32,
            saved,
        });

        self.clear_en_passant();
        self.state.clock += 1;
        self.state.plies_since_null += 1;
        self.state.last = LastMove {
            moved: Some(saved.piece.kind()),
            captured: None,
            promoted: mv.promo.is_some(),
        };

        // The moving piece leaves its square and loses any special right.
        self.toggle(saved.piece, saved.hash);
        if saved.special {
            self.state.key ^= zobrist::special_right(saved.hash);
        }
        let mut piece = saved.piece;

        match mv.kind {
            MoveKind::Normal | MoveKind::DoubleStep => {
                if mv.other != NONE {
                    self.remove_captured(mv.other);
                    self.graph.detach(mv.id);
                    self.graph.replace(mv.other, mv.id);
                } else {
                    self.graph.detach(mv.id);
                    self.graph.attach(mv.id, mv.to);
                }
            }
            MoveKind::EnPassant => {
                self.remove_captured(mv.other);
                self.graph.detach(mv.other);
                self.graph.detach(mv.id);
                self.graph.attach(mv.id, mv.to);
            }
            MoveKind::Castle => {
                let partner = *self.graph.node(mv.other);
                self.castle_undo.push(partner);
                self.graph.detach(mv.id);
                self.graph.detach(mv.other);
                self.graph.attach(mv.id, mv.to);
                // The partner lands on the far side of the king.
                let beside = mv.to.offset((saved.at.x - mv.to.x).signum(), 0);
                self.graph.attach(mv.other, beside);
                self.toggle(partner.piece, partner.hash);
                if partner.special {
                    self.state.key ^= zobrist::special_right(partner.hash);
                }
                let hash = self.hash_of(partner.piece, beside);
                self.toggle(partner.piece, hash);
                let node = self.graph.node_mut(mv.other);
                node.hash = hash;
                node.special = false;
            }
        }

        if piece.kind() == Kind::Pawn {
            self.state.clock = 0;
            if let Some(kind) = mv.promo {
                self.list_remove(mv.id);
                let side = self.turn.index();
                self.count[side][Kind::Pawn.index()] -= 1;
                self.count[side][kind.index()] += 1;
                piece = Piece::new(kind, self.turn);
                self.graph.node_mut(mv.id).piece = piece;
                self.list_add(mv.id);
            }
            if mv.kind == MoveKind::DoubleStep {
                let target = Square::new(mv.to.x, (saved.at.y + mv.to.y) / 2);
                self.set_en_passant(target, mv.id);
            }
        }

        let hash = self.hash_of(piece, mv.to);
        self.toggle(piece, hash);
        let node = self.graph.node_mut(mv.id);
        node.hash = hash;
        node.special = false;

        // Losing one half of a castling pair can end the other half's right.
        if saved.special && saved.piece.kind() != Kind::Pawn {
            self.expire_rights(self.turn, saved.at.y, saved.piece.kind());
        }
        if mv.other != NONE {
            let other = *self.graph.node(mv.other);
            if mv.kind == MoveKind::Castle {
                self.expire_rights(self.turn, saved.at.y, other.piece.kind());
            } else if other.special && other.piece.kind() != Kind::Pawn {
                self.expire_rights(self.turn.other(), other.at.y, other.piece.kind());
            }
        }

        self.state.key ^= zobrist::BLACK_TO_MOVE;
        self.game_plies += 1;
        self.turn = self.turn.other();
    }

    /// Applies the rule that a castling right ends with its last possible
    /// partner. A piece of kind `lost` on rank `y` has just lost its right (by
    /// moving or being captured); every piece of the opposite role on that rank
    /// that is left without any partner at castling distance loses its own.
    #[cold]
    fn expire_rights(&mut self, side: Color, y: Coord, lost: Kind) {
        let holders: Vec<(Id, Coord, bool)> = self
            .officers(side)
            .filter_map(|id| {
                let n = self.node(id);
                (n.special && n.at.y == y).then(|| (id, n.at.x, n.piece.kind().can_castle()))
            })
            .collect();
        for &(id, x, castler) in &holders {
            let has_partner = holders
                .iter()
                .any(|&(_, px, pc)| pc != castler && (px - x).abs() >= MIN_CASTLING_DISTANCE);
            if castler != lost.can_castle() && !has_partner {
                self.state.key ^= zobrist::special_right(self.node(id).hash);
                self.graph.node_mut(id).special = false;
                self.lost_rights.push(id);
            }
        }
    }

    #[inline(always)]
    fn remove_captured(&mut self, id: Id) {
        let node = *self.graph.node(id);
        self.toggle(node.piece, node.hash);
        if node.special {
            self.state.key ^= zobrist::special_right(node.hash);
        }
        self.count[node.piece.color().index()][node.piece.kind().index()] -= 1;
        self.list_remove(id);
        self.state.clock = 0;
        self.state.last.captured = Some(node.piece.kind());
    }

    #[inline(always)]
    fn restore_captured(&mut self, id: Id) {
        let piece = self.graph.node(id).piece;
        self.count[piece.color().index()][piece.kind().index()] += 1;
        self.list_restore(id);
    }

    /// Takes back the last move made with [`Position::make`].
    pub fn unmake(&mut self) {
        let u = self.undo.pop().expect("nothing to undo");
        self.keys.pop();
        let mv = u.mv;
        self.turn = self.turn.other();
        self.game_plies -= 1;

        if let Some(kind) = mv.promo {
            self.list_remove(mv.id);
            let side = self.turn.index();
            self.count[side][kind.index()] -= 1;
            self.count[side][Kind::Pawn.index()] += 1;
        }

        match mv.kind {
            MoveKind::Normal | MoveKind::DoubleStep => {
                if mv.other != NONE {
                    self.graph.reattach(mv.other);
                } else {
                    self.graph.unattach(mv.id);
                }
                *self.graph.node_mut(mv.id) = u.saved;
                self.graph.reattach(mv.id);
            }
            MoveKind::EnPassant => {
                self.graph.unattach(mv.id);
                *self.graph.node_mut(mv.id) = u.saved;
                self.graph.reattach(mv.id);
                self.graph.reattach(mv.other);
            }
            MoveKind::Castle => {
                self.graph.unattach(mv.other);
                self.graph.unattach(mv.id);
                // Both copies were taken before either piece was lifted, so
                // where the two are neighbours their links name each other.
                // With both nodes back in place, relinking works in any order.
                *self.graph.node_mut(mv.other) = self.castle_undo.pop().unwrap();
                *self.graph.node_mut(mv.id) = u.saved;
                self.graph.reattach(mv.other);
                self.graph.reattach(mv.id);
            }
        }
        if mv.promo.is_some() {
            self.list_restore(mv.id);
        }
        if mv.is_capture() {
            self.restore_captured(mv.other);
        }
        while self.lost_rights.len() > u.rights_mark as usize {
            let id = self.lost_rights.pop().unwrap();
            self.graph.node_mut(id).special = true;
        }
        self.graph.rollback(u.mark);
        self.state = u.state;
    }

    /// Passes the turn, for null move pruning. Must not be used in check.
    pub fn make_null(&mut self) {
        self.keys.push(self.state.key);
        self.undo.push(Undo {
            state: self.state,
            mv: Move::NULL,
            mark: 0,
            rights_mark: self.lost_rights.len() as u32,
            saved: *self.graph.node(NONE),
        });
        self.clear_en_passant();
        self.state.clock += 1;
        self.state.plies_since_null = 0;
        // Passing neither captures nor promotes, but counts as having moved.
        self.state.last = LastMove {
            moved: Some(Kind::Pawn),
            captured: None,
            promoted: false,
        };
        self.state.key ^= zobrist::BLACK_TO_MOVE;
        self.turn = self.turn.other();
    }

    pub fn unmake_null(&mut self) {
        let u = self.undo.pop().expect("nothing to undo");
        debug_assert!(u.mv.is_null());
        self.keys.pop();
        self.turn = self.turn.other();
        self.state = u.state;
    }

    /// Plays a move for good. It cannot be undone, but the lookup structures are
    /// compacted, so a game can go on forever.
    pub fn play(&mut self, mv: Move) {
        assert!(self.undo.is_empty(), "play() inside a search");
        self.make(mv);
        self.undo.clear();
        self.castle_undo.clear();
        self.lost_rights.clear();
        let ids: Vec<Id> = self.on_board().collect();
        self.graph.rebuild(&ids);
        let side = self.turn;
        self.check_runs[side.index()] = if self.in_check(side) {
            self.check_runs[side.index()].saturating_add(1)
        } else {
            0
        };
    }

    /// How many times in a row `side` has been in check when it was to move.
    pub fn check_run(&self, side: Color) -> u16 {
        self.check_runs[side.index()]
    }

    // -- repetition ------------------------------------------------------------

    /// How often the current position has occurred before.
    pub fn repetitions(&self) -> usize {
        self.earlier_occurrences().count()
    }

    /// Distances in plies to earlier occurrences of the current position,
    /// nearest first. Captures and pawn moves cannot be repeated across.
    fn earlier_occurrences(&self) -> impl Iterator<Item = usize> + '_ {
        let reach =
            (self.state.clock.min(self.state.plies_since_null) as usize).min(self.keys.len());
        let end = self.keys.len();
        (2..=reach)
            .step_by(2)
            .filter(move |back| self.keys[end - back] == self.state.key)
    }

    /// Whether the search should score the position as a repetition: either it
    /// already occurred since the search root (`ply` moves ago or less), or it
    /// has occurred twice in the game.
    #[inline]
    pub fn is_repetition(&self, ply: usize) -> bool {
        if self.state.clock < 4 {
            return false;
        }
        let mut seen = 0;
        for back in self.earlier_occurrences() {
            seen += 1;
            if back < ply || seen == 2 {
                return true;
            }
        }
        false
    }

    // -- packed moves -----------------------------------------------------------

    /// Squeezes a move into 48 bits for the transposition table: piece id (11),
    /// destination relative to the centre of the initial position (2 x 16) and
    /// promotion (5). Returns 0 for the rare move that does not fit, e.g. a
    /// queen flying 40,000 squares away.
    #[inline]
    pub fn pack(&self, mv: Move) -> u64 {
        let dx = mv.to.x.wrapping_sub(self.origin.x).wrapping_add(1 << 15) as u64;
        let dy = mv.to.y.wrapping_sub(self.origin.y).wrapping_add(1 << 15) as u64;
        if mv.id >= 1 << 11 || dx >= 1 << 16 || dy >= 1 << 16 {
            return 0;
        }
        let promo = mv.promo.map_or(0, |k| k as u64);
        mv.id as u64 | promo << 11 | dx << 16 | dy << 32
    }

    /// Reverses [`Position::pack`]. The result refers to the current position
    /// but may be illegal in it, or complete nonsense after a hash collision;
    /// it must go through [`Position::complete`].
    #[inline]
    pub fn unpack(&self, bits: u64) -> Option<(Id, Square, Option<Kind>)> {
        let id = (bits & 0x7ff) as Id;
        if id == NONE || id as usize >= self.graph.id_bound() {
            return None;
        }
        let to = Square::new(
            self.origin.x + (bits >> 16 & 0xffff) as Coord - (1 << 15),
            self.origin.y + (bits >> 32 & 0xffff) as Coord - (1 << 15),
        );
        let promo = (bits >> 11 & 31) as usize;
        if promo >= KINDS {
            return None;
        }
        Some((id, to, (promo != 0).then(|| Kind::ALL[promo])))
    }

    /// Whether a piece is on the board (as opposed to captured).
    #[inline(always)]
    pub fn is_on_board(&self, id: Id) -> bool {
        self.graph.at(self.graph.node(id).at) == id
    }

    /// Recomputes all derived data and compares. For tests and debugging.
    pub fn validate(&self) -> Result<(), String> {
        let ids: Vec<Id> = self.on_board().collect();
        self.graph.validate(&ids)?;
        for (c, classes) in self.lists.iter().enumerate() {
            for (k, list) in classes.iter().enumerate() {
                for (i, &id) in list.iter().enumerate() {
                    let n = self.node(id);
                    if n.slot as usize != i
                        || n.piece.color().index() != c
                        || n.piece.kind().class() as usize != k
                    {
                        return Err(format!("piece list entry {id} is inconsistent"));
                    }
                }
            }
        }
        for color in [Color::White, Color::Black, Color::Neutral] {
            for kind in Kind::ALL {
                let n = ids
                    .iter()
                    .filter(|&&i| self.node(i).piece == Piece::new(kind, color))
                    .count();
                if n != self.count(color, kind) {
                    return Err(format!("wrong count for {color:?} {kind:?}"));
                }
            }
        }
        let fresh = Position::around(&self.setup(), self.origin)?;
        if fresh.state.key != self.state.key
            || fresh.state.pawn_key != self.state.pawn_key
            || fresh.state.piece_key != self.state.piece_key
        {
            return Err("incremental hash differs from recomputed hash".into());
        }
        Ok(())
    }
}
