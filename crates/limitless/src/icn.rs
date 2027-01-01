//! Infinite Chess Notation, the text format for positions and games.
//!
//! A position looks like
//!
//! ```text
//! w 0/100 1 (8|1) P1,2+|P2,2+|K5,1+|k5,8+
//! | |     | |     pieces; upper case is White, `+` marks a special right
//! | |     | promotion ranks White|Black, optionally with piece lists
//! | |     full-move number
//! | half-moves since the last capture or pawn move / limit
//! side to move
//! ```
//!
//! optionally with an en passant square after the side to move, and a world
//! border and win conditions before the pieces. Moves are `x,y>x,y`, with `=Q`
//! appended for promotions.
//!
//! The reader is liberal: it takes the header parts in any order and accepts
//! the decorated move style meant for humans. The writer produces the strict
//! form that infinitechess.org requires.

use crate::geometry::{COORD_LIMIT, Coord, Square};
use crate::piece::{Color, Kind, Piece};
use crate::position::{Move, Placement, Position, Setup};
use crate::rules::{Border, Promotion, Rules, Wins};
use std::fmt::Write;

/// Pieces a pawn may become if ICN gives promotion ranks but no list.
pub const DEFAULT_PROMOTIONS: [Kind; 4] = [Kind::Queen, Kind::Rook, Kind::Bishop, Kind::Knight];

/// A move as written, before it is matched with a position.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct MoveText {
    pub from: Square,
    pub to: Square,
    pub promo: Option<Kind>,
}

#[derive(Clone, PartialEq, Debug)]
pub struct Game {
    /// `[Name "value"]` pairs in order of appearance.
    pub tags: Vec<(String, String)>,
    /// The starting position. If the text has no piece list, the pieces come from
    /// the variant named by the `Variant` tag, and so does everything else that the
    /// text does not mention. Absent if that variant is unknown.
    pub setup: Option<Setup>,
    pub moves: Vec<MoveText>,
}

impl Game {
    pub fn tag(&self, name: &str) -> Option<&str> {
        self.tags
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, v)| v.as_str())
    }

    /// Sets up the starting position and plays all moves, verifying them.
    pub fn position(&self) -> Result<Position, String> {
        let setup = self
            .setup
            .as_ref()
            .ok_or_else(|| format!("unknown variant {:?}", self.tag("Variant").unwrap_or("")))?;
        let mut pos = Position::new(setup)?;
        for (i, m) in self.moves.iter().enumerate() {
            let mv = pos
                .find_move(*m)
                .ok_or_else(|| format!("move {} ({}) is illegal", i + 1, m))?;
            pos.play(mv);
        }
        Ok(pos)
    }
}

// ---------------------------------------------------------------------------
// Writing
// ---------------------------------------------------------------------------

/// Abbreviation of a piece with its colour, e.g. `Q`, `am`, `ob`.
pub fn piece_code(piece: Piece) -> String {
    let code = piece.kind().code();
    match piece.color() {
        Color::White => code.to_uppercase(),
        Color::Neutral if !piece.kind().is_neutral() => format!("0{code}"),
        _ => code.to_string(),
    }
}

impl std::fmt::Display for MoveText {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}>{}", self.from, self.to)?;
        if let Some(kind) = self.promo {
            write!(f, "={}", kind.code())?;
        }
        Ok(())
    }
}

/// Text of a move in the position it is about to be played in.
pub fn write_move(pos: &Position, mv: Move) -> String {
    let node = pos.node(mv.id);
    let mut s = format!("{}>{}", node.at, mv.to);
    if let Some(kind) = mv.promo {
        write!(s, "={}", piece_code(Piece::new(kind, node.piece.color()))).unwrap();
    }
    s
}

impl std::fmt::Display for Setup {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", if self.turn == Color::White { "w" } else { "b" })?;
        if let Some(ep) = self.en_passant {
            write!(f, " {ep}")?;
        }
        if let Some(limit) = self.rules.move_rule {
            write!(f, " {}/{limit}", self.clock)?;
        }
        write!(f, " {}", self.fullmove)?;
        write_promotions(f, &self.rules.promotion)?;
        write_border(f, &self.rules.border)?;
        write_wins(f, &self.rules.wins)?;
        for (i, p) in self.pieces.iter().enumerate() {
            let separator = if i == 0 { ' ' } else { '|' };
            let special = if p.special { "+" } else { "" };
            write!(f, "{separator}{}{}{special}", piece_code(p.piece), p.at)?;
        }
        Ok(())
    }
}

fn write_promotions(
    f: &mut std::fmt::Formatter<'_>,
    promotion: &[Promotion; 2],
) -> std::fmt::Result {
    if promotion.iter().all(|p| p.ranks.is_empty()) {
        return Ok(());
    }
    let sides = promotion.iter().map(|p| {
        if p.ranks.is_empty() {
            return String::new();
        }
        let ranks: Vec<String> = p.ranks.iter().map(|r| r.to_string()).collect();
        let mut s = ranks.join(",");
        let default = p.kinds.len() == DEFAULT_PROMOTIONS.len()
            && DEFAULT_PROMOTIONS.iter().all(|k| p.kinds.contains(k));
        if !default {
            let kinds: Vec<&str> = p.kinds.iter().map(|k| k.code()).collect();
            write!(s, ";{}", kinds.join(",")).unwrap();
        }
        s
    });
    write!(f, " ({})", sides.collect::<Vec<_>>().join("|"))
}

fn write_border(f: &mut std::fmt::Formatter<'_>, b: &Border) -> std::fmt::Result {
    if *b == Border::NONE {
        return Ok(());
    }
    let edge = |v: Coord| {
        if v.abs() >= COORD_LIMIT {
            "_".to_string()
        } else {
            v.to_string()
        }
    };
    write!(
        f,
        " {},{},{},{}",
        edge(b.left),
        edge(b.right),
        edge(b.bottom),
        edge(b.top)
    )
}

fn write_wins(f: &mut std::fmt::Formatter<'_>, wins: &[Wins; 2]) -> std::fmt::Result {
    if *wins == [Wins::CHECKMATE; 2] {
        return Ok(());
    }
    let list = |w: Wins| w.names().collect::<Vec<_>>().join(",");
    if wins[0] == wins[1] {
        write!(f, " {}", list(wins[0]))
    } else {
        write!(f, " ({}|{})", list(wins[0]), list(wins[1]))
    }
}

// ---------------------------------------------------------------------------
// Reading
// ---------------------------------------------------------------------------

struct Cursor<'a> {
    text: &'a str,
}

impl<'a> Cursor<'a> {
    fn peek(&self) -> Option<char> {
        self.text.chars().next()
    }

    fn eat(&mut self, c: char) -> bool {
        match self.text.strip_prefix(c) {
            Some(rest) => {
                self.text = rest;
                true
            }
            None => false,
        }
    }

    fn take_while(&mut self, f: impl Fn(char) -> bool) -> &'a str {
        let end = self.text.find(|c| !f(c)).unwrap_or(self.text.len());
        let (head, rest) = self.text.split_at(end);
        self.text = rest;
        head
    }

    fn skip_space(&mut self) {
        self.text = self.text.trim_start();
    }

    /// An integer of any size, saturated to a range that fits `Coord`.
    fn integer(&mut self) -> Option<Coord> {
        let before = self.text;
        let negative = self.eat('-');
        let digits = self.take_while(|c| c.is_ascii_digit());
        if digits.is_empty() {
            self.text = before;
            return None;
        }
        let magnitude = digits
            .parse::<Coord>()
            .unwrap_or(Coord::MAX)
            .min(4 * COORD_LIMIT);
        Some(if negative { -magnitude } else { magnitude })
    }

    fn square(&mut self) -> Option<Square> {
        let before = self.text;
        let x = self.integer();
        if let (Some(x), true) = (x, self.eat(','))
            && let Some(y) = self.integer()
        {
            return Some(Square::new(x, y));
        }
        self.text = before;
        None
    }

    /// `[player number] abbreviation`, e.g. `Q`, `am`, `2K`.
    fn piece(&mut self) -> Option<Piece> {
        let before = self.text;
        let number = self.take_while(|c| c.is_ascii_digit());
        let letters = self.take_while(|c| c.is_ascii_alphabetic());
        let piece = (|| {
            let kind = Kind::from_code(letters)?;
            let color = match number {
                "" if kind.is_neutral() => Color::Neutral,
                "" if letters.chars().all(|c| c.is_ascii_uppercase()) => Color::White,
                "" if letters.chars().all(|c| c.is_ascii_lowercase()) => Color::Black,
                "0" => Color::Neutral,
                "1" => Color::White,
                "2" => Color::Black,
                _ => return None,
            };
            Some(Piece::new(kind, color))
        })();
        if piece.is_none() {
            self.text = before;
        }
        piece
    }

    /// One move in either the compact or the decorated style.
    fn chess_move(&mut self) -> Option<MoveText> {
        self.piece();
        let from = self.square()?;
        self.skip_space();
        if !self.eat('>') && !self.eat('x') {
            return None;
        }
        self.skip_space();
        let to = self.square()?;
        let mut promo = None;
        let before = self.text;
        self.skip_space();
        if self.eat('=') {
            promo = Some(self.piece()?.kind());
        } else if self.text.starts_with(|c: char| c.is_ascii_alphabetic()) {
            // Older texts omit the equals sign.
            promo = Some(self.piece()?.kind());
        } else {
            self.text = before;
        }
        loop {
            self.skip_space();
            if self.eat('{') {
                self.take_while(|c| c != '}');
                self.eat('}');
            } else if self.text.starts_with(['+', '#', '!', '?', '=']) {
                self.text = &self.text[1..];
            } else {
                return Some(MoveText { from, to, promo });
            }
        }
    }
}

/// Parses a single move such as `1,7>1,8=Q`.
pub fn parse_move(text: &str) -> Option<MoveText> {
    let mut c = Cursor { text: text.trim() };
    let mv = c.chess_move()?;
    c.text.is_empty().then_some(mv)
}

fn parse_pieces(token: &str) -> Option<Vec<Placement>> {
    let mut pieces: Vec<Placement> = Vec::new();
    let mut c = Cursor { text: token };
    loop {
        let piece = c.piece()?;
        let at = c.square()?;
        let special = c.eat('+');
        let p = Placement { piece, at, special };
        // A repeated square keeps the last piece.
        pieces.push(p);
        if c.text.is_empty() {
            break;
        }
        if !c.eat('|') {
            return None;
        }
    }
    let mut seen = std::collections::HashMap::new();
    for (i, p) in pieces.iter().enumerate() {
        seen.insert(p.at, i);
    }
    let mut i = 0;
    pieces.retain(|p| {
        i += 1;
        seen[&p.at] == i - 1
    });
    Some(pieces)
}

fn parse_turn(token: &str) -> Option<Color> {
    match token {
        "w" | "w:b" => Some(Color::White),
        "b" | "b:w" => Some(Color::Black),
        _ => None,
    }
}

fn parse_promotions(token: &str) -> Option<[Promotion; 2]> {
    let inner = token.strip_prefix('(')?.strip_suffix(')')?;
    let mut sides = inner.split('|');
    let mut out: [Promotion; 2] = Default::default();
    for p in &mut out {
        let side = sides.next()?;
        if side.is_empty() {
            continue;
        }
        let (ranks, kinds) = side.split_once(';').unwrap_or((side, ""));
        for r in ranks.split(',') {
            let mut c = Cursor { text: r };
            let rank = c.integer().filter(|_| c.text.is_empty())?;
            if !p.ranks.contains(&rank) {
                p.ranks.push(rank);
            }
        }
        if kinds.is_empty() {
            p.kinds = DEFAULT_PROMOTIONS.to_vec();
        } else {
            for k in kinds.split(',') {
                let kind = Kind::from_code(k)?;
                if !p.kinds.contains(&kind) {
                    p.kinds.push(kind);
                }
            }
        }
    }
    sides.next().is_none().then_some(out)
}

fn parse_border(token: &str) -> Option<Border> {
    let mut values = [0; 4];
    let mut parts = token.split(',');
    for (i, v) in values.iter_mut().enumerate() {
        let part = parts.next()?;
        *v = if part == "_" {
            if i % 2 == 0 {
                -COORD_LIMIT
            } else {
                COORD_LIMIT
            }
        } else {
            let mut c = Cursor { text: part };
            let n = c.integer()?;
            if !c.text.is_empty() {
                return None;
            }
            n.clamp(-COORD_LIMIT, COORD_LIMIT)
        };
    }
    parts.next().is_none().then_some(Border {
        left: values[0],
        right: values[1],
        bottom: values[2],
        top: values[3],
    })
}

fn parse_wins(token: &str) -> Option<[Wins; 2]> {
    let list = |text: &str| {
        text.split(',').try_fold(Wins::default(), |acc, name| {
            Some(acc.with(Wins::from_name(name)?))
        })
    };
    let inner = token
        .strip_prefix('(')
        .and_then(|t| t.strip_suffix(')'))
        .unwrap_or(token);
    match inner.split_once('|') {
        Some((white, black)) => Some([list(white)?, list(black)?]),
        None => {
            let both = list(inner)?;
            Some([both, both])
        }
    }
}

/// Parses `[Name "value"]` tags at the start of the text.
fn parse_tags(c: &mut Cursor) -> Result<Vec<(String, String)>, String> {
    let mut tags = Vec::new();
    loop {
        c.skip_space();
        if !c.eat('[') {
            return Ok(tags);
        }
        let name = c
            .take_while(|ch| ch.is_ascii_alphanumeric() || ch == '_')
            .to_string();
        c.skip_space();
        if name.is_empty() || !c.eat('"') {
            return Err("malformed metadata tag".into());
        }
        let value = c.take_while(|ch| ch != '"').to_string();
        if !c.eat('"') {
            return Err(format!("unterminated value of tag {name}"));
        }
        c.skip_space();
        if !c.eat(']') {
            return Err(format!("expected ']' after tag {name}"));
        }
        tags.push((name, value));
    }
}

/// Parses a position or a complete game.
pub fn parse(text: &str) -> Result<Game, String> {
    let mut c = Cursor { text };
    let tags = parse_tags(&mut c)?;

    // The parts of the header are kept until it is clear what they add to.
    let mut turn = None;
    let mut counters = None;
    let mut fullmove = None;
    let mut promotion = None;
    let mut wins = None;
    let mut border = None;
    let mut en_passant = None;
    let mut pieces: Option<Vec<Placement>> = None;

    // Header parts and pieces.
    loop {
        c.skip_space();
        let end = c.text.find(char::is_whitespace).unwrap_or(c.text.len());
        let token = &c.text[..end];
        let rest = &c.text[end..];
        if token.is_empty() {
            break;
        }
        let followed_by_arrow = rest.trim_start().starts_with(['>', 'x']);
        if let Some(t) = parse_turn(token) {
            turn = Some(t);
        } else if let Some((done, limit)) = token.split_once('/') {
            let clock: u32 = done
                .parse()
                .map_err(|_| format!("bad move rule {token:?}"))?;
            let limit: u32 = limit
                .parse()
                .map_err(|_| format!("bad move rule {token:?}"))?;
            if clock > limit {
                return Err(format!("move rule counter exceeds its limit in {token:?}"));
            }
            counters = Some((clock, limit));
        } else if token.bytes().all(|b| b.is_ascii_digit()) {
            let number = token
                .parse()
                .map_err(|_| format!("bad move number {token:?}"))?;
            fullmove = Some(number);
        } else if let Some(p) = parse_promotions(token) {
            promotion = Some(p);
        } else if let Some(w) = parse_wins(token) {
            wins = Some(w);
        } else if let Some(b) = parse_border(token) {
            border = Some(b);
        } else if token.starts_with("Squares:") || token.starts_with("Rays:") {
            // Annotations for display.
        } else if let (Some(p), false) = (parse_pieces(token), followed_by_arrow) {
            if pieces.is_some() {
                return Err("more than one piece list".into());
            }
            pieces = Some(p);
        } else {
            let mut t = Cursor { text: token };
            match t.square() {
                Some(s) if t.text.is_empty() && !followed_by_arrow => en_passant = Some(s),
                _ => break, // the moves begin here
            }
        }
        c.text = rest;
    }

    // Moves, with optional numbers and separators in between.
    let mut moves = Vec::new();
    loop {
        c.skip_space();
        while c.eat('|') {
            c.skip_space();
        }
        // Move numbers: digits followed by dots.
        let before = c.text;
        let digits = c.take_while(|ch| ch.is_ascii_digit());
        if !digits.is_empty() && c.eat('.') {
            while c.eat('.') {}
            c.skip_space();
            // "1. ... q8,2>6,0"
            while c.eat('.') {}
            continue;
        }
        c.text = before;
        if c.peek().is_none() {
            break;
        }
        let shown: String = c.text.chars().take(24).collect();
        moves.push(
            c.chess_move()
                .ok_or_else(|| format!("cannot understand {shown:?}"))?,
        );
    }

    let mut setup = match pieces {
        Some(pieces) => Some(Setup {
            rules: Rules::default(),
            turn: Color::White,
            pieces,
            en_passant: None,
            clock: 0,
            fullmove: 1,
        }),
        None => {
            let (_, name) = tags
                .iter()
                .find(|(n, _)| n == "Variant")
                .ok_or("neither pieces nor a Variant tag")?;
            crate::variants::find(name).map(|v| v.setup())
        }
    };
    if let Some(s) = &mut setup {
        let rules = &mut s.rules;
        turn.into_iter().for_each(|t| s.turn = t);
        fullmove.into_iter().for_each(|n| s.fullmove = n);
        promotion.into_iter().for_each(|p| rules.promotion = p);
        wins.into_iter().for_each(|w| rules.wins = w);
        border.into_iter().for_each(|b| rules.border = b);
        if let Some((clock, limit)) = counters {
            s.clock = clock;
            rules.move_rule = Some(limit);
        }
        s.en_passant = en_passant.or(s.en_passant);
    }
    Ok(Game { tags, setup, moves })
}

impl Position {
    /// Parses ICN and plays its moves.
    pub fn from_icn(text: &str) -> Result<Position, String> {
        parse(text)?.position()
    }

    /// The legal move matching a text, if there is one.
    pub fn find_move(&mut self, m: MoveText) -> Option<Move> {
        let id = self.graph.at(m.from);
        if id == crate::graph::NONE {
            return None;
        }
        let mv = self.complete(id, m.to, m.promo)?;
        let info = self.check_info();
        self.is_legal(mv, &info).then_some(mv)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CLASSICAL: &str = "w 0/100 1 (8|1) P1,2+|P2,2+|P3,2+|P4,2+|P5,2+|P6,2+|P7,2+|P8,2+|p1,7+|p2,7+|p3,7+|p4,7+|p5,7+|p6,7+|p7,7+|p8,7+|R1,1+|R8,1+|r1,8+|r8,8+|N2,1|N7,1|n2,8|n7,8|B3,1|B6,1|b3,8|b6,8|Q4,1|q4,8|K5,1+|k5,8+";

    #[test]
    fn positions_round_trip() {
        for text in [
            CLASSICAL,
            "b 4,3 0/100 1 (8|1) P4,4|p5,7+|K5,1+|k5,8+",
            "w 3/100 12 (8,17;q,n|1) _,_,-50,_ (checkmate|checkmate,koth) K0,0+|R9,0+|P3,5|k20,20|HU-7,3|ob2,2",
            "w 0/100 1 (8|) 1,8,1,8 royalcapture K1,1|k8,8|AM3,3|rc4,4|vo5,5",
            "b 1 r-2,4|r2,4|k0,-1|R1,-2|K0,-4",
        ] {
            let game = parse(text).unwrap();
            assert_eq!(game.setup.unwrap().to_string(), text);
        }
    }

    #[test]
    fn far_borders_are_unbounded() {
        let s = parse("w 0/100 1 -9223372036854773806,9223372036854773815,-9223372036854773806,9223372036854773815 K1,1|k9,9")
            .unwrap()
            .setup
            .unwrap();
        assert_eq!(s.rules.border, Border::NONE);
        assert!(!s.rules.border.is_near());
        assert!(
            parse("w 1,8,1,8 K1,1|k8,8")
                .unwrap()
                .setup
                .unwrap()
                .rules
                .border
                .is_near()
        );
    }

    #[test]
    fn both_move_styles_describe_the_same_game() {
        let decorated = format!(
            "[Event \"Casual game\"]\n[Variant \"Classical\"]\n\n{CLASSICAL}\n\n\
             1. P4,2 > 4,4  | p4,7 > 4,6\n\
             2. P4,4 > 4,5 {{[%clk 0:09:56.7]}} | p3,7 > 3,5\n\
             3. P4,5 x 3,6 {{White captures en passant}} | b6,8 > 3,11\n\
             4. P3,6 x 2,7  | b3,11 > -4,4 ?\n\
             5. P2,7 x 1,8 =Q | b-4,4 > 2,-2 +\n\
             6. K5,1 > 4,2  | n7,8 > 6,6\n\
             7. Q1,8 x 2,8  | k5,8 > 7,8 {{Castling}}\n\
             8. Q2,8 x 1,7  | q4,8 > 0,4\n\
             9. Q1,7 > 7,13 + | k7,8 > 8,8\n\
             10. Q7,13 x 7,7 + {{Queen sacrifice}} | k8,8 x 7,7 !!\n\
             11. P8,2 > 8,4 ?! | q0,4 > 4,4 # {{Bad game}}\n"
        );
        let compact = format!(
            "{CLASSICAL} 4,2>4,4|4,7>4,6|4,4>4,5|3,7>3,5|4,5>3,6|6,8>3,11|3,6>2,7|3,11>-4,4|2,7>1,8=Q|-4,4>2,-2|5,1>4,2|7,8>6,6|1,8>2,8|5,8>7,8|2,8>1,7|4,8>0,4|1,7>7,13|7,8>8,8|7,13>7,7|8,8>7,7|8,2>8,4|0,4>4,4"
        );
        let (a, b) = (parse(&decorated).unwrap(), parse(&compact).unwrap());
        assert_eq!(a.moves, b.moves);
        assert_eq!(a.tag("Variant"), Some("Classical"));
        assert_eq!(a.setup, b.setup);
        let (pa, pb) = (a.position().unwrap(), b.position().unwrap());
        assert_eq!(pa.key(), pb.key());
        assert_eq!(pa.setup().turn, Color::White);
        assert_eq!(pa.fullmove(), 12);
        // The final position is checkmate.
        let mut pa = pa;
        assert!(pa.in_check(Color::White));
        assert!(!pa.has_legal_move());
    }

    #[test]
    fn single_moves() {
        let m = parse_move("-1,7>-1,8=Q").unwrap();
        assert_eq!(
            (m.from, m.to, m.promo),
            (Square::new(-1, 7), Square::new(-1, 8), Some(Kind::Queen))
        );
        assert_eq!(parse_move("1,2>3,4").unwrap().promo, None);
        assert_eq!(parse_move("1,7>1,8am").unwrap().promo, Some(Kind::Amazon));
        for bad in [
            "",
            "1,2",
            "1,2>3",
            "1,2>3,4=",
            "1,2>3,4=xx",
            "a>b",
            "1,2>3,4 junk",
        ] {
            assert_eq!(parse_move(bad), None, "{bad}");
        }
    }

    #[test]
    fn nonsense_is_rejected_without_panicking() {
        for bad in [
            "",
            "w",
            "[Event",
            "[Event \"x",
            "w 5/3 K1,1|k3,3",
            "K1,1|zz3,3",
            "K1,1|k3,3 nonsense",
            "K1,1|k3,3 1,1>",
            "Am1,1",
        ] {
            assert!(parse(bad).is_err(), "{bad:?}");
        }
        assert!(Position::from_icn("K1,1|k3,3 1,1>9,9").is_err());
        assert!(Position::from_icn("K1,1|k999999999999999999999999999,3").is_err());
    }

    #[test]
    fn a_repeated_square_keeps_the_last_piece() {
        let s = parse("K1,1|q2,2|k5,5|R2,2").unwrap().setup.unwrap();
        assert_eq!(s.pieces.len(), 3);
        assert!(
            s.pieces
                .iter()
                .any(|p| p.piece == Piece::new(Kind::Rook, Color::White))
        );
    }

    /// What a text says about the rules counts, also when the pieces come from the
    /// variant it names.
    #[test]
    fn a_header_overrides_the_variant() {
        let game =
            parse("[Variant \"Classical\"] b 3/60 7 (9|0) royalcapture 4,7>4,6|1,2>1,3").unwrap();
        let s = game.setup.as_ref().unwrap();
        let plain = crate::variants::find("Classical").unwrap().setup();
        assert_eq!(s.pieces, plain.pieces);
        assert_eq!((s.turn, s.clock, s.fullmove), (Color::Black, 3, 7));
        assert_eq!(s.rules.move_rule, Some(60));
        assert_eq!(s.rules.promotion[0].ranks, [9]);
        assert_eq!(s.rules.wins, [Wins::ROYAL_CAPTURE; 2]);
        assert_eq!(game.position().unwrap().turn(), Color::Black);
        // What it does not mention stays as it is.
        let game = parse("[Variant \"Classical\"] 1,2>1,3").unwrap();
        assert_eq!(game.setup.unwrap(), plain);
        assert!(parse("[Variant \"Nonsense\"]").unwrap().position().is_err());
    }

    #[test]
    fn absurd_headers_are_refused() {
        for text in [
            "w (9223372036854775807|1) K0,0|P1,2|k5,5",
            "w 4294967295/4294967295 K0,0|P1,2|k5,5",
            "w 4294967295 K0,0|P1,2|k5,5",
            // Captures en passant onto a piece and off the board.
            "b 4,3 (8|1) k50,50|P4,4|n4,3|p3,4|K40,40",
            "b 4,3 (8|1) 0,60,4,60 k50,50|P4,4|p3,4|K40,40",
        ] {
            assert!(Position::from_icn(text).is_err(), "{text}");
        }
    }
}
