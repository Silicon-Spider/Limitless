//! Transposition table.
//!
//! Shared by all search threads without locks. An entry is two 64-bit words
//! that are read and written separately; the key half of the first word is
//! XORed with a digest of the second, so if two threads interleave their writes
//! the mismatch is detected as an ordinary miss.
//!
//! ```text
//! word 0:  key check (32) | score (16) | static evaluation (16)
//! word 1:  generation (5) | pv (1) | bound (2) | depth (8) | move (48)
//! ```
//!
//! Moves are stored as piece id and destination (see [`crate::position`]),
//! because source and destination coordinates would not fit.

use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u8)]
pub enum Bound {
    None = 0,
    /// The score is at most this (fail low).
    Upper = 1,
    /// The score is at least this (fail high).
    Lower = 2,
    Exact = 3,
}

impl Bound {
    #[inline(always)]
    fn from_bits(bits: u64) -> Bound {
        match bits & 3 {
            0 => Bound::None,
            1 => Bound::Upper,
            2 => Bound::Lower,
            _ => Bound::Exact,
        }
    }

    /// Whether a stored score with this bound proves `score >= beta` or
    /// `score <= alpha` respectively.
    #[inline(always)]
    pub fn cuts(self, score: i32, beta: i32) -> bool {
        match self {
            Bound::None => false,
            Bound::Exact => true,
            Bound::Lower => score >= beta,
            Bound::Upper => score < beta,
        }
    }
}

/// Stored in the evaluation field when no static evaluation is available.
pub const NO_EVAL: i32 = i16::MIN as i32;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Hit {
    /// Packed move, 0 if none.
    pub mv: u64,
    pub score: i32,
    pub eval: i32,
    pub depth: i32,
    pub bound: Bound,
    /// The position was once searched with an open window.
    pub pv: bool,
}

#[derive(Default)]
struct Entry {
    a: AtomicU64,
    b: AtomicU64,
}

const WAYS: usize = 4;

#[derive(Default)]
#[repr(align(64))]
struct Cluster([Entry; WAYS]);

pub struct Table {
    clusters: Vec<Cluster>,
    generation: u8,
}

const MOVE_MASK: u64 = (1 << 48) - 1;
/// Generations run from 1 to this and wrap around. Zero is never used, so that
/// a stored entry can always be told from an empty slot.
const GENERATIONS: u8 = 31;

#[inline(always)]
fn digest(b: u64) -> u64 {
    // Any bit of `b` must affect the upper half of the result.
    b.wrapping_mul(0x9e37_79b9_7f4a_7c15) & 0xffff_ffff_0000_0000
}

impl Table {
    /// A table using about `megabytes` MiB.
    pub fn new(megabytes: usize) -> Table {
        Table::try_new(megabytes).expect("memory for the hash table")
    }

    /// The same, but fails if there is not enough memory.
    pub fn try_new(megabytes: usize) -> Result<Table, String> {
        let bytes = megabytes.max(1) << 20;
        let count = bytes / std::mem::size_of::<Cluster>();
        let mut clusters = Vec::new();
        clusters
            .try_reserve_exact(count)
            .map_err(|_| format!("not enough memory for a hash table of {megabytes} MiB"))?;
        clusters.resize_with(count, Cluster::default);
        Ok(Table {
            clusters,
            generation: 1,
        })
    }

    pub fn clear(&mut self) {
        for c in &mut self.clusters {
            *c = Cluster::default();
        }
        self.generation = 1;
    }

    /// Marks entries written so far as belonging to an older search.
    pub fn new_search(&mut self) {
        self.generation = self.generation % GENERATIONS + 1;
    }

    #[inline(always)]
    fn cluster(&self, key: u64) -> &Cluster {
        // The index comes from the high bits, the check from the low ones.
        let i = ((key as u128 * self.clusters.len() as u128) >> 64) as usize;
        &self.clusters[i]
    }

    #[inline(always)]
    pub fn prefetch(&self, key: u64) {
        #[cfg(target_arch = "x86_64")]
        {
            use std::arch::x86_64::{_MM_HINT_T0, _mm_prefetch};
            // SAFETY: prefetching is a hint and has no architectural effect.
            unsafe {
                _mm_prefetch(
                    self.cluster(key) as *const Cluster as *const i8,
                    _MM_HINT_T0,
                )
            }
        }
        #[cfg(not(target_arch = "x86_64"))]
        let _ = key;
    }

    #[inline]
    pub fn probe(&self, key: u64) -> Option<Hit> {
        for e in &self.cluster(key).0 {
            let (a, b) = (e.a.load(Relaxed), e.b.load(Relaxed));
            if (a ^ digest(b)) >> 32 == key & 0xffff_ffff && b != 0 {
                return Some(Hit {
                    mv: b & MOVE_MASK,
                    score: (a >> 16) as i16 as i32,
                    eval: a as i16 as i32,
                    depth: (b >> 48) as u8 as i32,
                    bound: Bound::from_bits(b >> 56),
                    pv: b >> 58 & 1 == 1,
                });
            }
        }
        None
    }

    /// Stores a search result. `depth` must be in 0..=255.
    #[inline]
    pub fn store(&self, key: u64, hit: Hit) {
        debug_assert!(hit.mv <= MOVE_MASK && (0..256).contains(&hit.depth));
        let mut mv = hit.mv;
        let mut victim = &self.cluster(key).0[0];
        let mut worst = i32::MAX;
        for e in &self.cluster(key).0 {
            let (a, b) = (e.a.load(Relaxed), e.b.load(Relaxed));
            if b == 0 {
                victim = e;
                break;
            }
            let age = (GENERATIONS + self.generation - (b >> 59) as u8) % GENERATIONS;
            let depth = (b >> 48) as u8 as i32;
            if (a ^ digest(b)) >> 32 == key & 0xffff_ffff {
                // Keep a known best move when the new result has none, and do
                // not let a much shallower result displace a current deep one.
                if mv == 0 {
                    mv = b & MOVE_MASK;
                }
                if hit.bound != Bound::Exact && age == 0 && hit.depth + 4 < depth {
                    return;
                }
                victim = e;
                break;
            }
            let value = depth - 8 * age as i32;
            if value < worst {
                worst = value;
                victim = e;
            }
        }
        let b = mv
            | (hit.depth as u64) << 48
            | (hit.bound as u64) << 56
            | (hit.pv as u64) << 58
            | (self.generation as u64) << 59;
        let a = (key & 0xffff_ffff) << 32
            | (hit.score as i16 as u16 as u64) << 16
            | hit.eval as i16 as u16 as u64;
        victim.a.store(a ^ digest(b), Relaxed);
        victim.b.store(b, Relaxed);
    }

    /// Share of a sample of entries written by the current search, in permille.
    pub fn fill_permille(&self) -> usize {
        let sample = self.clusters.len().min(250);
        let used = self.clusters[..sample]
            .iter()
            .flat_map(|c| &c.0)
            .filter(|e| {
                let b = e.b.load(Relaxed);
                b != 0 && (b >> 59) as u8 == self.generation
            })
            .count();
        used * 1000 / (sample * WAYS).max(1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rng::Rng;

    fn random_hit(rng: &mut Rng) -> Hit {
        Hit {
            mv: 1 + rng.below(MOVE_MASK),
            score: rng.below(64000) as i32 - 32000,
            eval: rng.below(64000) as i32 - 32000,
            depth: rng.below(120) as i32,
            bound: [Bound::Upper, Bound::Lower, Bound::Exact][rng.below(3) as usize],
            pv: rng.below(2) == 1,
        }
    }

    #[test]
    fn stored_values_come_back() {
        let table = Table::new(1);
        let mut rng = Rng::new(3);
        for _ in 0..2000 {
            let (key, hit) = (rng.next(), random_hit(&mut rng));
            table.store(key, hit);
            assert_eq!(table.probe(key), Some(hit));
        }
        assert_eq!(table.probe(rng.next()), None);
    }

    #[test]
    fn an_evaluation_alone_can_be_stored() {
        let mut table = Table::new(1);
        for i in 0..70 {
            let hit = Hit {
                mv: 0,
                score: 0,
                eval: -7,
                depth: 0,
                bound: Bound::None,
                pv: false,
            };
            table.store(i, hit);
            assert_eq!(table.probe(i), Some(hit), "generation {}", table.generation);
            table.new_search();
        }
    }

    #[test]
    fn a_missing_move_does_not_erase_a_known_one() {
        let table = Table::new(1);
        let mut hit = random_hit(&mut Rng::new(1));
        table.store(42, hit);
        let mv = hit.mv;
        hit.mv = 0;
        hit.depth += 1;
        table.store(42, hit);
        assert_eq!(table.probe(42).unwrap().mv, mv);
    }

    #[test]
    fn shallow_old_entries_are_replaced_first() {
        let mut table = Table::new(1);
        let mut rng = Rng::new(9);
        // Keys with equal high bits land in the same cluster.
        let key = |i: u64| 0x1234_5678_0000_0000 | i;
        for (i, depth) in [(1, 30), (2, 5), (3, 20), (4, 12)] {
            let hit = Hit {
                depth,
                ..random_hit(&mut rng)
            };
            table.store(key(i), hit);
        }
        table.store(
            key(5),
            Hit {
                depth: 1,
                ..random_hit(&mut rng)
            },
        );
        assert!(table.probe(key(2)).is_none());
        assert!(table.probe(key(1)).is_some());
        // After several searches even deep entries become replaceable.
        for _ in 0..4 {
            table.new_search();
        }
        for i in 6..10 {
            table.store(
                key(i),
                Hit {
                    depth: 1,
                    ..random_hit(&mut rng)
                },
            );
        }
        assert!(table.probe(key(1)).is_none());
    }

    #[test]
    fn torn_writes_are_misses() {
        let table = Table::new(1);
        let mut rng = Rng::new(5);
        for _ in 0..1000 {
            let key = rng.next();
            table.store(key, random_hit(&mut rng));
            // Simulate another thread having replaced only the second word.
            for e in &table.cluster(key).0 {
                let b = e.b.load(Relaxed);
                if b != 0 {
                    e.b.store(b ^ (1 + rng.below(1 << 58)), Relaxed);
                }
            }
            assert_eq!(table.probe(key), None);
            for e in &table.cluster(key).0 {
                e.b.store(0, Relaxed);
            }
        }
    }
}
