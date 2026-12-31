//! How long to think.
//!
//! Games of infinite chess are long; a hundred moves a side is ordinary. The
//! budget is planned accordingly, and the engine must be able to live off the
//! increment for as long as it takes.

use super::params::tp;
use crate::time::Instant;
use std::time::Duration;

/// Clock situation of the side to move.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Clock {
    pub remaining: Duration,
    pub increment: Duration,
    /// Moves until the clock is set anew, if it ever is.
    pub moves_to_go: Option<u64>,
}

/// Time limits of one search.
#[derive(Clone, Copy, Debug)]
pub struct Budget {
    pub start: Instant,
    /// Time after which no new iteration is started, before adjustments.
    pub planned: Option<Duration>,
    /// Time after which the search is aborted.
    pub hard: Option<Duration>,
    /// If not zero, the clock counts nodes: so many are a millisecond.
    pub nodes_per_ms: u64,
}

impl Budget {
    pub fn unlimited(start: Instant) -> Budget {
        Budget {
            start,
            planned: None,
            hard: None,
            nodes_per_ms: 0,
        }
    }

    /// Spend exactly this long.
    pub fn fixed(start: Instant, time: Duration, overhead: Duration) -> Budget {
        let limit = time.saturating_sub(overhead).max(Duration::from_millis(1));
        Budget {
            start,
            planned: None,
            hard: Some(limit),
            nodes_per_ms: 0,
        }
    }

    pub fn from_clock(start: Instant, clock: Clock, overhead: Duration) -> Budget {
        let ms = |d: Duration| d.as_secs_f64() * 1000.0;
        let percent = |v: i32| v as f64 / 100.0;
        // Never plan with time that communication may eat up.
        let remaining = (ms(clock.remaining) - ms(overhead)).max(1.0);
        let increment = ms(clock.increment);
        let (mut horizon, mut share) = (tp::horizon() as f64, percent(tp::max_share()));
        if let Some(n) = clock.moves_to_go {
            // Leave something for surprises.
            horizon = horizon.min(n as f64 + 1.0);
            share = share.max(0.8 / n as f64);
        }
        let planned = remaining / horizon + increment * percent(tp::increment());
        let ceiling = remaining * share;
        let planned = planned.min(ceiling);
        let hard = (planned * percent(tp::hard_ratio())).min(ceiling.max(planned));
        Budget {
            start,
            planned: Some(Duration::from_secs_f64(planned / 1000.0)),
            hard: Some(Duration::from_secs_f64(hard.max(1.0) / 1000.0)),
            nodes_per_ms: 0,
        }
    }

    /// Time since the beginning of a search that has visited `nodes` so far.
    pub fn elapsed(&self, nodes: u64) -> Duration {
        match self.nodes_per_ms {
            0 => self.start.elapsed(),
            n => Duration::from_micros(nodes.saturating_mul(1000) / n),
        }
    }

    /// Whether to stop between iterations.
    pub fn is_enough(&self, progress: &Progress, nodes: u64) -> bool {
        self.planned.is_some_and(|p| {
            let share = tp::last_start() as f64 / 100.0;
            self.elapsed(nodes).as_secs_f64() >= p.as_secs_f64() * progress.factor() * share
        })
    }
}

/// What the search has learned so far about how difficult the position is.
#[derive(Clone, Copy, Debug)]
pub struct Progress {
    /// Iterations since the best move last changed.
    pub stability: u32,
    /// Centipawns lost since the previous search or an earlier iteration.
    pub drop: i32,
    /// Share of all nodes spent on the best move, 0 to 1.
    pub effort: f64,
}

impl Progress {
    fn factor(&self) -> f64 {
        let percent = |v: i32| v as f64 / 100.0;
        let mix = |a: f64, b: f64, t: f64| a + (b - a) * t.clamp(0.0, 1.0);
        let stability = mix(
            percent(tp::unstable()),
            percent(tp::stable()),
            self.stability as f64 / 8.0,
        );
        let falling = 1.0 + percent(tp::falling()) * (self.drop as f64 / 100.0).clamp(-0.4, 2.0);
        let effort = mix(
            percent(tp::scattered()),
            percent(tp::focused()),
            self.effort,
        );
        stability * falling * effort
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn secs(s: f64) -> Duration {
        Duration::from_secs_f64(s)
    }

    fn budget(remaining: f64, increment: f64) -> Budget {
        let clock = Clock {
            remaining: secs(remaining),
            increment: secs(increment),
            moves_to_go: None,
        };
        Budget::from_clock(Instant::now(), clock, secs(0.01))
    }

    /// Plays out the worst case, in which every move uses its hard limit, and
    /// the ordinary case, for far longer than any real game.
    #[test]
    fn the_clock_never_runs_out() {
        for (base, inc) in [
            (10.0, 0.1),
            (1.0, 0.01),
            (60.0, 0.0),
            (0.5, 0.05),
            (900.0, 10.0),
            (3.0, 0.03),
        ] {
            for worst_case in [true, false] {
                let mut left = base;
                // Without an increment nobody can use the maximum forever.
                let moves = if worst_case && inc == 0.0 { 100 } else { 400 };
                for ply in 0..moves {
                    let b = budget(left, inc);
                    let used = if worst_case { b.hard } else { b.planned }
                        .unwrap()
                        .as_secs_f64();
                    // Half a millisecond of unforeseen delay per move.
                    left -= used + if inc > 0.0 { 0.0005 } else { 0.0 };
                    assert!(left > 0.0, "{base}+{inc}: flag fell at move {ply}");
                    left += inc;
                }
            }
        }
    }

    #[test]
    fn limits_are_ordered_and_sensible() {
        for (base, inc) in [(10.0, 0.1), (0.02, 0.0), (0.001, 0.0), (3600.0, 30.0)] {
            let b = budget(base, inc);
            assert!(b.planned.unwrap() <= b.hard.unwrap() + secs(0.001));
            assert!(b.hard.unwrap() < secs(base.max(0.002)));
        }
        let long = budget(600.0, 5.0).planned.unwrap().as_secs_f64();
        assert!((10.0..30.0).contains(&long), "{long}");
    }

    #[test]
    fn hard_decisions_get_more_time() {
        let calm = Progress {
            stability: 10,
            drop: 0,
            effort: 0.9,
        };
        let tense = Progress {
            stability: 0,
            drop: 80,
            effort: 0.3,
        };
        assert!(tense.factor() > 2.0 * calm.factor());
        assert!(calm.factor() > 0.2);
    }
}
