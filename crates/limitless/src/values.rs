//! Nominal piece values.
//!
//! Used wherever a single number per piece is needed: exchange evaluation, move
//! ordering, choice of promotion piece. The evaluation has its own, richer
//! notion of material.

use crate::parameters;
use crate::piece::{KINDS, Kind};

parameters! {
    /// Nominal values in centipawns.
    pub mod value in "value" {
        pawn = 100, 60..=160, step 8;
        knight = 260, 150..=450, step 14;
        bishop = 420, 250..=650, step 18;
        rook = 620, 400..=900, step 24;
        queen = 1300, 800..=1900, step 45;
        guard = 240, 120..=450, step 16;
        hawk = 480, 250..=800, step 24;
        chancellor = 1000, 600..=1500, step 36;
        archbishop = 800, 450..=1200, step 32;
        amazon = 1700, 1000..=2500, step 60;
        camel = 240, 120..=450, step 16;
        giraffe = 230, 120..=450, step 16;
        zebra = 230, 120..=450, step 16;
        knightrider = 620, 300..=1000, step 28;
        huygen = 420, 200..=800, step 24;
        rose = 440, 200..=800, step 24;
        centaur = 540, 300..=900, step 26;
    }
}

/// Large enough that no combination of other pieces outweighs a royal.
pub const ROYAL: i32 = 20_000;

/// Nominal value of a piece in centipawns.
#[inline(always)]
pub fn nominal(kind: Kind) -> i32 {
    match kind {
        Kind::Pawn => value::pawn(),
        Kind::Knight => value::knight(),
        Kind::Bishop => value::bishop(),
        Kind::Rook => value::rook(),
        Kind::Queen => value::queen(),
        Kind::Guard => value::guard(),
        Kind::Hawk => value::hawk(),
        Kind::Chancellor => value::chancellor(),
        Kind::Archbishop => value::archbishop(),
        Kind::Amazon => value::amazon(),
        Kind::Camel => value::camel(),
        Kind::Giraffe => value::giraffe(),
        Kind::Zebra => value::zebra(),
        Kind::Knightrider => value::knightrider(),
        Kind::Huygen => value::huygen(),
        Kind::Rose => value::rose(),
        Kind::Centaur => value::centaur(),
        Kind::King | Kind::RoyalQueen | Kind::RoyalCentaur => ROYAL,
        Kind::Obstacle | Kind::Void => 0,
    }
}

/// Whether `a` can do everything `b` can, so that promoting to `b` instead of
/// `a` is pointless except in stalemate curiosities.
pub fn dominates(a: Kind, b: Kind) -> bool {
    let odd = |k: Kind| matches!(k, Kind::Huygen | Kind::Rose | Kind::Pawn);
    if a == b || odd(a) || odd(b) || a.is_royal() || b.is_royal() {
        return false;
    }
    // The four single steps of a guard are also covered by the slides.
    let covers = |leap: &(i8, i8)| {
        a.leaps().contains(leap)
            || (0..crate::geometry::AXES).any(|axis| {
                let (dx, dy) = crate::geometry::STEP[axis];
                let unit = (dx as i8, dy as i8);
                a.slides() >> axis & 1 == 1 && (*leap == unit || *leap == (-unit.0, -unit.1))
            })
    };
    a.slides() & b.slides() == b.slides() && b.leaps().iter().all(covers)
}

/// Removes promotion choices that another choice dominates; best first.
pub fn sensible_promotions(kinds: &[Kind]) -> Vec<Kind> {
    let mut out: Vec<Kind> = kinds
        .iter()
        .copied()
        .filter(|&k| !kinds.iter().any(|&other| dominates(other, k)))
        .collect();
    out.sort_by_key(|&k| -nominal(k));
    out.dedup();
    out
}

const _: () = assert!(KINDS == 22, "a new piece needs a value");

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn domination() {
        assert!(dominates(Kind::Queen, Kind::Rook));
        assert!(dominates(Kind::Queen, Kind::Guard));
        assert!(!dominates(Kind::Queen, Kind::Knight));
        assert!(dominates(Kind::Amazon, Kind::Centaur));
        assert!(!dominates(Kind::Rook, Kind::Guard));
        assert_eq!(
            sensible_promotions(&[Kind::Rook, Kind::Knight, Kind::Bishop, Kind::Queen]),
            [Kind::Queen, Kind::Knight]
        );
        assert_eq!(
            sensible_promotions(&[Kind::Amazon, Kind::Queen, Kind::Knight, Kind::Rose]),
            [Kind::Amazon, Kind::Rose]
        );
    }
}
