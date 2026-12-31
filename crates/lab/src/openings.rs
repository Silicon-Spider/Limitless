//! Opening books and the deterministic schedule of a match.
//!
//! A book is a text file with one opening per line: variant code, a tab, and
//! the moves from the variant's starting position. Books are made once and
//! committed, so that every test in the history of the engine can be repeated
//! with the same openings.
//!
//! Which opening is played in which pair depends on nothing but the seed and
//! the number of the pair. That makes runs reproducible, lets any number of
//! machines share one test without talking to each other, and keeps the mix of
//! variants balanced at every moment, so that stopping early cannot favour
//! variants whose games happen to be short.

use limitless::icn;
use limitless::position::Position;
use limitless::rng::Rng;
use limitless::variants::{self, Variant};
use limitless::zobrist;
use std::collections::HashSet;

/// Variants for everyday testing: balanced, not too drawish, and between them
/// covering all kinds of pieces.
pub const CORE: [&str; 12] = [
    "Space",
    "Core",
    "CoaIP",
    "CoaIP_HO",
    "CoaIP_RO",
    "CoaIP_NO",
    "Palace",
    "Space_Classic",
    "Knightline",
    "Confined_Classical",
    "Classical_Plus",
    "Standarch",
];

/// Adds variants that are drawish or play on a small board, for changes that
/// affect the whole engine.
pub const WIDE: [&str; 16] = [
    "Space",
    "Core",
    "CoaIP",
    "CoaIP_HO",
    "CoaIP_RO",
    "CoaIP_NO",
    "Palace",
    "Space_Classic",
    "Knightline",
    "Confined_Classical",
    "Classical_Plus",
    "Standarch",
    "Classical",
    "Pawndard",
    "Chess",
    "Obstocean",
];

/// Resolves `core`, `wide`, `all` or a comma-separated list of codes.
pub fn variant_set(text: &str) -> Result<Vec<&'static Variant>, String> {
    let codes: Vec<&str> = match text {
        "core" => CORE.to_vec(),
        "wide" => WIDE.to_vec(),
        // Omega is a demonstration of a forced win and not a game to be played.
        "all" => {
            return Ok(variants::all()
                .iter()
                .filter(|v| v.code != "Omega")
                .collect());
        }
        list => list.split(',').collect(),
    };
    let mut set: Vec<&'static Variant> = Vec::new();
    for c in codes {
        let v = variants::find(c.trim()).ok_or_else(|| format!("unknown variant {c:?}"))?;
        // It would be dealt the same openings twice.
        if set.iter().any(|w| w.code == v.code) {
            return Err(format!("variant {} is named twice", v.code));
        }
        set.push(v);
    }
    Ok(set)
}

#[derive(Clone, Debug, PartialEq)]
pub struct Opening {
    pub variant: &'static str,
    pub moves: Vec<String>,
}

impl Opening {
    /// Plays the opening. Fails if a move is illegal or if there is nothing left
    /// to play.
    pub fn position(&self) -> Result<Position, String> {
        let v = variants::find(self.variant)
            .ok_or_else(|| format!("unknown variant {}", self.variant))?;
        let mut pos = Position::new(&v.setup())?;
        for text in &self.moves {
            let mv = icn::parse_move(text)
                .and_then(|m| pos.find_move(m))
                .ok_or_else(|| format!("{}: illegal book move {text}", self.variant))?;
            pos.play(mv);
        }
        if pos.outcome().is_some() {
            let moves = self.moves.join(" ");
            return Err(format!("{}: the game is over after {moves}", self.variant));
        }
        Ok(pos)
    }
}

#[derive(Clone, Debug)]
pub struct Book {
    pub openings: Vec<Opening>,
    /// Hash of the content, to make sure that resumed and merged runs used the
    /// same book.
    pub hash: u64,
}

impl Book {
    pub fn parse(text: &str) -> Result<Book, String> {
        let mut openings: Vec<Opening> = Vec::new();
        let mut seen = HashSet::new();
        for (n, line) in text.lines().enumerate() {
            if line.starts_with('#') || line.trim().is_empty() {
                continue;
            }
            let (code, moves) = line.split_once('\t').unwrap_or((line, ""));
            let v = variants::find(code.trim())
                .ok_or_else(|| format!("line {}: unknown variant {code:?}", n + 1))?;
            let moves: Vec<String> = moves.split_whitespace().map(String::from).collect();
            // Results of the same opening are not independent observations.
            if !seen.insert((v.code, moves.clone())) {
                return Err(format!("line {}: this opening occurs twice", n + 1));
            }
            openings.push(Opening {
                variant: v.code,
                moves,
            });
        }
        if openings.is_empty() {
            return Err("the book is empty".into());
        }
        Ok(Book {
            hash: zobrist::text(text),
            openings,
        })
    }

    pub fn load(path: &str) -> Result<Book, String> {
        let text =
            std::fs::read_to_string(path).map_err(|e| format!("cannot read book {path}: {e}"))?;
        Book::parse(&text).map_err(|e| format!("{path}: {e}"))
    }

    pub fn of(&self, code: &str) -> Vec<usize> {
        (0..self.openings.len())
            .filter(|&i| self.openings[i].variant == code)
            .collect()
    }
}

/// Assigns openings to pairs.
#[derive(Clone, Debug)]
pub struct Schedule {
    seed: u64,
    /// Per variant, the indices of its openings in the order of use.
    decks: Vec<(&'static str, Vec<usize>)>,
}

impl Schedule {
    pub fn new(book: &Book, variants: &[&'static Variant], seed: u64) -> Result<Schedule, String> {
        if variants.is_empty() {
            return Err("no variants selected".into());
        }
        let mut decks = Vec::new();
        for (i, v) in variants.iter().enumerate() {
            let mut deck = book.of(v.code);
            if deck.is_empty() {
                return Err(format!("the book has no openings for {}", v.code));
            }
            Rng::for_index(seed, i as u64).shuffle(&mut deck);
            decks.push((v.code, deck));
        }
        Ok(Schedule { seed, decks })
    }

    /// Index of the opening for a pair, and which engine (0 or 1) has White in
    /// the first of its two games.
    pub fn pair(&self, pair: u64) -> (usize, usize) {
        // Every block of consecutive pairs contains each variant once.
        let n = self.decks.len() as u64;
        let (block, place) = (pair / n, (pair % n) as usize);
        let mut order: Vec<usize> = (0..self.decks.len()).collect();
        Rng::for_index(self.seed ^ 0x0b10c, block).shuffle(&mut order);
        let deck = &self.decks[order[place]].1;
        // Openings are dealt without replacement until the deck is exhausted.
        let opening = deck[(block % deck.len() as u64) as usize];
        let first_white = Rng::for_index(self.seed ^ 0xc010, pair).below(2) as usize;
        (opening, first_white)
    }

    /// Number of pairs after which openings start to repeat.
    pub fn distinct_pairs(&self) -> u64 {
        let shortest = self.decks.iter().map(|d| d.1.len()).min().unwrap_or(0);
        shortest as u64 * self.decks.len() as u64
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn book() -> Book {
        let mut text = String::from("# test book\n");
        for v in ["Classical", "Core", "Chess"] {
            for m in ["1,2>1,3", "1,2>1,4", "2,2>2,3", "3,2>3,3", "4,2>4,3"] {
                text.push_str(&format!("{v}\t{m}\n"));
            }
        }
        Book::parse(&text).unwrap()
    }

    /// The book that everybody uses unless told otherwise.
    #[test]
    fn the_standard_book_is_complete() {
        let root = concat!(env!("CARGO_MANIFEST_DIR"), "/../../");
        let book = Book::load(&format!("{root}{}", crate::run::DEFAULT_BOOK)).unwrap();
        for v in variant_set("all").unwrap() {
            assert_eq!(book.of(v.code).len(), 1000, "{}", v.code);
        }
        for o in &book.openings {
            let mut pos = o.position().unwrap_or_else(|e| panic!("{e}"));
            assert!(pos.outcome().is_none(), "{} {:?}", o.variant, o.moves);
        }
        // The ledger refers to this one.
        let first = Book::load(&format!("{root}books/first.txt")).unwrap();
        assert_eq!(first.hash, 0x746c_8d76_0a49_010d);
    }

    #[test]
    fn any_prefix_of_the_schedule_is_balanced() {
        let book = book();
        let set = variant_set("Classical,Core,Chess").unwrap();
        let s = Schedule::new(&book, &set, 42).unwrap();
        let mut count: HashMap<&str, u64> = HashMap::new();
        let mut used = HashMap::new();
        let mut white = 0;
        for i in 0..15 {
            let (o, w) = s.pair(i);
            *count.entry(book.openings[o].variant).or_default() += 1;
            *used.entry(o).or_insert(0) += 1;
            white += w;
            let (low, high) = (count.values().min().unwrap(), count.values().max().unwrap());
            assert!(count.len() < 3 && i < 3 || high - low <= 1);
        }
        assert!(used.values().all(|&n| n == 1), "openings repeat too early");
        assert_eq!(s.distinct_pairs(), 15);
        assert!(white > 0 && white < 15);
        // The same seed gives the same schedule, another one does not.
        let again = Schedule::new(&book, &set, 42).unwrap();
        assert!((0..40).all(|i| s.pair(i) == again.pair(i)));
        let other = Schedule::new(&book, &set, 43).unwrap();
        assert!((0..40).any(|i| s.pair(i) != other.pair(i)));
        // It gives other openings, not only another order of the variants.
        let openings = |seed| {
            let s = Schedule::new(&book, &set[..1], seed).unwrap();
            [0, 1, 2].map(|i| s.pair(i).0)
        };
        assert!((1..9).any(|seed| openings(seed) != openings(0)));
    }

    #[test]
    fn books_are_checked() {
        assert!(Book::parse("").is_err());
        assert!(Book::parse("Nonsense\t1,2>1,3").is_err());
        let b = Book::parse("Classical\t1,2>1,3 1,7>1,6\nClassical\n").unwrap();
        assert!(b.openings.iter().all(|o| o.position().is_ok()));
        let b = Book::parse("Classical\t1,2>1,9").unwrap();
        assert!(b.openings[0].position().is_err());
        let mate = "6,2>6,3 5,7>5,5 7,2>7,4 4,8>8,4";
        let b = Book::parse(&format!("Chess\t{mate}\nClassical\t{mate}\n")).unwrap();
        let refused = b.openings[0].position().err();
        assert!(refused.unwrap().contains("is over"));
        // The same moves are no mate on a board without edges.
        assert!(b.openings[1].position().is_ok());
        let twice = "Core\t1,2>1,3\nChess\t1,2>1,3\nCore\t1,2>1,3\n";
        assert!(Book::parse(twice).unwrap_err().contains("line 3"));
        assert!(Schedule::new(&b, &variant_set("Core").unwrap(), 1).is_err());
        assert!(
            variant_set("core").unwrap().len() == 12 && variant_set("wide").unwrap().len() == 16
        );
        assert!(variant_set("bogus").is_err());
        assert!(variant_set("Core, Chess").is_ok());
        assert!(variant_set("Core,Chess,core").is_err());
    }
}
