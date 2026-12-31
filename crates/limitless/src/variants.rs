//! Named starting positions.
//!
//! The list covers every variant of infinitechess.org that is played with
//! ordinary piece movement. The two board-grid variants (4D and 5D chess) and
//! the gigantic Omega showcases are left out.

use crate::position::Setup;
use std::sync::OnceLock;

#[derive(Clone, Debug)]
pub struct Variant {
    /// Identifier without spaces, for command lines.
    pub code: &'static str,
    /// Display name, as used in the `Variant` tag of ICN.
    pub name: &'static str,
    /// Starting position and rules.
    pub icn: &'static str,
}

impl Variant {
    pub fn setup(&self) -> Setup {
        crate::icn::parse(self.icn)
            .expect("built-in variants are valid")
            .setup
            .expect("built-in variants have pieces")
    }
}

pub fn all() -> &'static [Variant] {
    static ALL: OnceLock<Vec<Variant>> = OnceLock::new();
    ALL.get_or_init(|| {
        include_str!("variants.txt")
            .lines()
            .filter(|l| !l.starts_with('#'))
            .map(|l| {
                let mut fields = l.split('\t');
                let mut next = || fields.next().expect("three fields per variant");
                Variant {
                    code: next(),
                    name: next(),
                    icn: next(),
                }
            })
            .collect()
    })
}

/// Looks a variant up by code or name, ignoring case.
pub fn find(name: &str) -> Option<&'static Variant> {
    all()
        .iter()
        .find(|v| v.code.eq_ignore_ascii_case(name) || v.name.eq_ignore_ascii_case(name))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::movegen::Breadth;
    use crate::piece::{Color, Kind};
    use crate::position::Position;

    #[test]
    fn every_variant_can_be_played() {
        assert_eq!(all().len(), 20);
        for v in all() {
            let mut pos = Position::new(&v.setup()).unwrap();
            pos.validate().unwrap();
            assert!(
                pos.outcome().is_none(),
                "{} is over before it starts",
                v.name
            );
            assert!(!pos.legal_candidates(Breadth::Narrow).is_empty());
            assert_eq!(pos.setup().to_string(), v.icn, "{}", v.name);
        }
    }

    /// Hand-checked facts, in case the data file is ever damaged.
    #[test]
    fn known_armies() {
        let count = |code: &str, color, kind| {
            Position::new(&find(code).unwrap().setup())
                .unwrap()
                .count(color, kind)
        };
        assert_eq!(count("Classical", Color::White, Kind::Pawn), 8);
        assert_eq!(count("Pawn_Horde", Color::White, Kind::Pawn), 56);
        assert_eq!(count("Pawn Horde", Color::White, Kind::King), 0);
        assert_eq!(count("Obstocean", Color::Neutral, Kind::Obstacle), 320);
        assert_eq!(count("CoaIP_HO", Color::Black, Kind::Huygen), 2);
        assert_eq!(count("palace", Color::Black, Kind::Amazon), 1);
        assert!(find("no such variant").is_none());
    }
}
