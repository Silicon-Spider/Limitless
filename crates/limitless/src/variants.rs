//! Named starting positions.

use crate::position::Setup;

pub struct Variant {
    pub name: &'static str,
    icn: &'static str,
}

impl Variant {
    pub fn setup(&self) -> Setup {
        crate::icn::parse(self.icn)
            .expect("built-in variants are valid")
            .setup
            .expect("built-in variants have pieces")
    }
}

pub static ALL: &[Variant] = &[Variant {
    name: "Classical",
    icn: "w 0/100 1 (8|1) P1,2+|P2,2+|P3,2+|P4,2+|P5,2+|P6,2+|P7,2+|P8,2+|p1,7+|p2,7+|p3,7+|p4,7+|p5,7+|p6,7+|p7,7+|p8,7+|R1,1+|R8,1+|r1,8+|r8,8+|N2,1|N7,1|n2,8|n7,8|B3,1|B6,1|b3,8|b6,8|Q4,1|q4,8|K5,1+|k5,8+",
}];

/// Looks a variant up by name, ignoring case and treating `_` as a space.
pub fn find(name: &str) -> Option<&'static Variant> {
    let normal = |s: &str| s.replace('_', " ").to_ascii_lowercase();
    ALL.iter().find(|v| normal(v.name) == normal(name))
}
