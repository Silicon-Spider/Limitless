//! Match statistics: Elo estimates and the sequential probability ratio test.
//!
//! # Why pairs and not games
//!
//! Every opening is played twice with colours reversed. Two games that share
//! an opening are strongly correlated (an unbalanced opening tends to be won
//! once by each side), so the independent observation is the *pair*, not the
//! game. A pair scores 0, ½, 1, 1½ or 2 points for the engine under test and a
//! match is summarised by how often each of those five outcomes happened, the
//! *pentanomial* frequencies. Everything below works on that vector.
//!
//! # The test
//!
//! We test `H0: strength = elo0` against `H1: strength = elo1` with the
//! generalised likelihood ratio
//!
//! ```text
//! LLR = Σ nᵢ · ln(p¹ᵢ / p⁰ᵢ)
//! ```
//!
//! where `p⁰` and `p¹` are the maximum likelihood outcome distributions among
//! those that satisfy each hypothesis exactly. The match stops as soon as LLR
//! leaves the interval `[ln(β/(1-α)), ln((1-β)/α)]`.
//!
//! Strength can be expressed in two units:
//!
//! * **Logistic Elo** fixes the *expected score*. Its variance depends on the
//!   draw rate, so the cost of a test changes with time control and openings.
//! * **Normalised Elo** fixes the *signal to noise ratio*
//!   `(score - ½) / standard deviation per game`. The cost of a test then
//!   depends on nothing but the bounds, which makes it the better default when
//!   openings from very different variants are mixed in a single test.

use std::f64::consts::{LN_10, PI, SQRT_2};

/// Points per game for each pentanomial bucket.
pub const PAIR_SCORES: [f64; 5] = [0.0, 0.25, 0.5, 0.75, 1.0];

/// Normalised Elo per unit of (score - ½)/σ per game: `800 / ln 10`. Chosen so
/// that normalised and logistic Elo agree when no game is drawn and the
/// engines are close in strength.
pub const NELO_SCALE: f64 = 800.0 / LN_10;

/// Unseen outcomes get this many pseudo-observations, which keeps the
/// likelihood finite without visibly moving it.
const EMPTY_BUCKET: f64 = 1e-3;

/// Two-sided 95% quantile of the normal distribution.
pub const Z95: f64 = 1.959_963_984_540_054;

// ---------------------------------------------------------------------------
// Unit conversions
// ---------------------------------------------------------------------------

/// Expected score for a logistic Elo difference.
pub fn score_from_elo(elo: f64) -> f64 {
    1.0 / (1.0 + 10f64.powf(-elo / 400.0))
}

/// Logistic Elo difference for an expected score. Clamped so that a perfect
/// score gives a large finite number instead of infinity.
pub fn elo_from_score(score: f64) -> f64 {
    let s = score.clamp(1e-9, 1.0 - 1e-9);
    400.0 * (s / (1.0 - s)).log10()
}

// ---------------------------------------------------------------------------
// Normal distribution
// ---------------------------------------------------------------------------

/// Complementary error function, accurate to about 1e-14.
///
/// A Taylor series is used near zero and Lentz's continued fraction in the
/// tail; both are standard expansions of erfc.
pub fn erfc(x: f64) -> f64 {
    if x < 0.0 {
        return 2.0 - erfc(-x);
    }
    if x < 2.0 {
        // erf(x) = 2/√π · e^(-x²) · Σ 2ⁿ x^(2n+1) / (1·3·5···(2n+1))
        let mut term = x;
        let mut sum = x;
        let mut n = 0.0;
        while term > sum * 1e-17 {
            n += 1.0;
            term *= 2.0 * x * x / (2.0 * n + 1.0);
            sum += term;
        }
        1.0 - 2.0 / PI.sqrt() * (-x * x).exp() * sum
    } else {
        // erfc(x) = e^(-x²)/√π · 1/(x + ½/(x + 1/(x + 3/2/(x + ...))))
        let tiny = 1e-300;
        let mut f = x;
        let mut c = x;
        let mut d = 0.0;
        for k in 1..500 {
            let a = k as f64 / 2.0;
            d = x + a * d;
            d = 1.0 / if d.abs() < tiny { tiny } else { d };
            c = x + a / c;
            if c.abs() < tiny {
                c = tiny;
            }
            let delta = c * d;
            f *= delta;
            if (delta - 1.0).abs() < 1e-16 {
                break;
            }
        }
        (-x * x).exp() / PI.sqrt() / f
    }
}

/// Cumulative distribution function of the standard normal distribution.
pub fn normal_cdf(x: f64) -> f64 {
    0.5 * erfc(-x / SQRT_2)
}

// ---------------------------------------------------------------------------
// Pentanomial counts
// ---------------------------------------------------------------------------

/// Outcome counts of game pairs, from the point of view of the engine under
/// test. Index `i` holds the number of pairs that scored `i/2` points.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Penta(pub [u64; 5]);

/// Mean and variance of a discrete distribution over [`PAIR_SCORES`].
fn moments(p: &[f64; 5]) -> (f64, f64) {
    let mean: f64 = p.iter().zip(PAIR_SCORES).map(|(p, s)| p * s).sum();
    let var = p
        .iter()
        .zip(PAIR_SCORES)
        .map(|(p, s)| p * (s - mean) * (s - mean))
        .sum();
    (mean, var)
}

impl Penta {
    /// Records one finished pair. `half_points` is the pair score in half
    /// points (0..=4) for the engine under test.
    pub fn add_pair(&mut self, half_points: usize) {
        self.0[half_points] += 1;
    }

    pub fn pairs(&self) -> u64 {
        self.0.iter().sum()
    }

    /// Relative frequencies with empty buckets regularised, together with the
    /// (regularised) number of pairs.
    fn regularised(&self) -> (f64, [f64; 5]) {
        let counts = self.0.map(|n| if n == 0 { EMPTY_BUCKET } else { n as f64 });
        let total: f64 = counts.iter().sum();
        (total, counts.map(|c| c / total))
    }

    /// Mean score per game and variance of a pair's average score.
    pub fn mean_var(&self) -> (f64, f64) {
        let n = self.pairs() as f64;
        if n == 0.0 {
            return (0.5, 0.0);
        }
        moments(&self.0.map(|c| c as f64 / n))
    }

    /// Logistic Elo with its 95% confidence interval `(low, estimate, high)`.
    pub fn elo(&self) -> (f64, f64, f64) {
        let n = self.pairs() as f64;
        if n == 0.0 {
            return (f64::NEG_INFINITY, 0.0, f64::INFINITY);
        }
        let (mean, var) = self.mean_var();
        // If all pairs so far have ended alike, they will not do so for ever.
        let var = if var == 0.0 { PAIR_VARIANCE } else { var };
        let half = Z95 * (var / n).sqrt();
        (
            elo_from_score(mean - half),
            elo_from_score(mean),
            elo_from_score(mean + half),
        )
    }

    /// Normalised Elo with its 95% confidence interval.
    pub fn nelo(&self) -> (f64, f64, f64) {
        let n = self.pairs() as f64;
        if n == 0.0 {
            return (f64::NEG_INFINITY, 0.0, f64::INFINITY);
        }
        let (_, p) = self.regularised();
        let (mean, var) = moments(&p);
        // A pair averages two games, so the per-game standard deviation is √2
        // times that of the pair average.
        let t = (mean - 0.5) / var.sqrt();
        let est = t / SQRT_2 * NELO_SCALE;
        // For small differences the standard error of t is 1/√n. For large ones
        // the uncertainty of the standard deviation matters, too, and with it
        // the skewness and the kurtosis of the distribution (delta method).
        let central = |k: i32| -> f64 {
            let terms = p.iter().zip(PAIR_SCORES);
            terms.map(|(p, s)| p * (s - mean).powi(k)).sum()
        };
        let skewness = central(3) / var.powf(1.5);
        let kurtosis = central(4) / (var * var);
        let growth = (1.0 - t * skewness + t * t * (kurtosis - 1.0) / 4.0).max(0.0);
        let half = Z95 * (growth / n).sqrt() / SQRT_2 * NELO_SCALE;
        (est - half, est, est + half)
    }

    /// Likelihood of superiority: probability that the engine under test is the
    /// stronger one, given a flat prior.
    pub fn los(&self) -> f64 {
        let n = self.pairs() as f64;
        if n == 0.0 {
            return 0.5;
        }
        let (mean, var) = self.mean_var();
        let var = if var == 0.0 { PAIR_VARIANCE } else { var };
        normal_cdf((mean - 0.5) / (var / n).sqrt())
    }

    /// Won pairs per lost pair. A robust "is it better" summary that ignores
    /// split pairs entirely.
    pub fn pairs_ratio(&self) -> f64 {
        let won = (self.0[3] + self.0[4]) as f64;
        let lost = (self.0[0] + self.0[1]) as f64;
        if lost == 0.0 {
            if won == 0.0 { 1.0 } else { f64::INFINITY }
        } else {
            won / lost
        }
    }
}

// ---------------------------------------------------------------------------
// Constrained maximum likelihood
// ---------------------------------------------------------------------------

/// Solves `Σ pᵢ·gᵢ / (1 + θ·gᵢ) = 0` for the Lagrange multiplier θ.
///
/// The left side is strictly decreasing in θ between the two poles that keep
/// all probabilities positive, so bisection cannot fail. `g` must contain both
/// a negative and a positive entry; otherwise the constraint is unreachable and
/// `None` is returned.
fn lagrange_root(p: &[f64; 5], g: &[f64; 5]) -> Option<f64> {
    let max = g.iter().cloned().fold(f64::NEG_INFINITY, f64::max);
    let min = g.iter().cloned().fold(f64::INFINITY, f64::min);
    if !(min < 0.0 && max > 0.0) {
        return None;
    }
    let (mut lo, mut hi) = (-1.0 / max, -1.0 / min);
    for _ in 0..200 {
        let mid = 0.5 * (lo + hi);
        if mid <= lo || mid >= hi {
            break;
        }
        let f: f64 = p.iter().zip(g).map(|(p, g)| p * g / (1.0 + mid * g)).sum();
        if f > 0.0 {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    Some(0.5 * (lo + hi))
}

/// Most likely distribution with expected score `mean`.
fn mle_with_mean(p: &[f64; 5], mean: f64) -> [f64; 5] {
    let g = PAIR_SCORES.map(|s| s - mean);
    match lagrange_root(p, &g) {
        Some(theta) => std::array::from_fn(|i| p[i] / (1.0 + theta * g[i])),
        None => *p,
    }
}

/// Most likely distribution with `(mean - ½) / σ = t`, where σ is the standard
/// deviation of a pair's average score.
///
/// The constraint is not linear in the probabilities because σ depends on them.
/// Linearising it around the current estimate gives the same one-dimensional
/// problem as for a fixed mean, with
///
/// ```text
/// gᵢ = sᵢ - ½ - (t·σ/2)·(1 + ((sᵢ - μ)/σ)²)
/// ```
///
/// and iterating to a fixed point solves the original problem.
fn mle_with_t(p: &[f64; 5], t: f64) -> [f64; 5] {
    let mut q = [0.2; 5];
    for _ in 0..100 {
        let (mu, var) = moments(&q);
        let sigma = var.sqrt();
        let g = PAIR_SCORES.map(|s| {
            let z = (s - mu) / sigma;
            s - 0.5 - 0.5 * t * sigma * (1.0 + z * z)
        });
        let Some(theta) = lagrange_root(p, &g) else {
            return q;
        };
        let next: [f64; 5] = std::array::from_fn(|i| p[i] / (1.0 + theta * g[i]));
        let change = next
            .iter()
            .zip(q)
            .map(|(a, b)| (a - b).abs())
            .fold(0.0, f64::max);
        q = next;
        if change < 1e-13 {
            break;
        }
    }
    q
}

// ---------------------------------------------------------------------------
// The sequential test
// ---------------------------------------------------------------------------

/// Unit in which SPRT bounds are given.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Model {
    /// Normalised Elo; independent of draw rate. The default.
    Normalized,
    /// Classical logistic Elo.
    Logistic,
}

impl Model {
    pub fn parse(s: &str) -> Option<Model> {
        match s {
            "normalized" | "normalised" | "nelo" => Some(Model::Normalized),
            "logistic" | "elo" => Some(Model::Logistic),
            _ => None,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Model::Normalized => "normalized",
            Model::Logistic => "logistic",
        }
    }

    pub fn unit(self) -> &'static str {
        match self {
            Model::Normalized => "nElo",
            Model::Logistic => "Elo",
        }
    }
}

/// State of a sequential test.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verdict {
    Running,
    /// LLR reached the upper bound: accept H1, the change is good.
    AcceptH1,
    /// LLR reached the lower bound: accept H0, reject the change.
    AcceptH0,
}

/// Configuration of a sequential probability ratio test.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Sprt {
    pub model: Model,
    pub elo0: f64,
    pub elo1: f64,
    /// Probability of accepting H1 when H0 is true.
    pub alpha: f64,
    /// Probability of accepting H0 when H1 is true.
    pub beta: f64,
}

/// Largest bounds in normalised Elo.
const WIDEST: f64 = 200.0;

/// Typical variance of the average score of a pair, for estimates of what a test
/// in logistic Elo will cost. Measured in matches over 16 variants.
pub const PAIR_VARIANCE: f64 = 0.10;

impl Sprt {
    pub fn new(model: Model, elo0: f64, elo1: f64, alpha: f64, beta: f64) -> Result<Sprt, String> {
        if !(elo0.is_finite() && elo1.is_finite()) || elo0 >= elo1 {
            return Err(format!("SPRT needs elo0 < elo1, got [{elo0}, {elo1}]"));
        }
        // Beyond about ±230 the likelihood cannot be maximised in this way any
        // more, and the verdict would be nonsense.
        if model == Model::Normalized && elo0.abs().max(elo1.abs()) > WIDEST {
            return Err(format!(
                "bounds in normalised Elo must lie between -{WIDEST} and {WIDEST}, got [{elo0}, {elo1}]"
            ));
        }
        if !(alpha > 0.0 && beta > 0.0 && alpha + beta < 1.0) {
            return Err(format!(
                "SPRT error rates must be positive and sum to less than 1, got alpha={alpha} beta={beta}"
            ));
        }
        Ok(Sprt {
            model,
            elo0,
            elo1,
            alpha,
            beta,
        })
    }

    /// LLR at or below which H0 is accepted.
    pub fn lower(&self) -> f64 {
        (self.beta / (1.0 - self.alpha)).ln()
    }

    /// LLR at or above which H1 is accepted.
    pub fn upper(&self) -> f64 {
        ((1.0 - self.beta) / self.alpha).ln()
    }

    /// `(score - ½)/σ` of a pair average for a normalised Elo value.
    fn pair_t(nelo: f64) -> f64 {
        nelo / NELO_SCALE * SQRT_2
    }

    /// Generalised log-likelihood ratio of H1 against H0.
    pub fn llr(&self, counts: &Penta) -> f64 {
        if counts.pairs() == 0 {
            return 0.0;
        }
        let (n, p) = counts.regularised();
        let (p0, p1) = match self.model {
            Model::Logistic => (
                mle_with_mean(&p, score_from_elo(self.elo0)),
                mle_with_mean(&p, score_from_elo(self.elo1)),
            ),
            Model::Normalized => (
                mle_with_t(&p, Self::pair_t(self.elo0)),
                mle_with_t(&p, Self::pair_t(self.elo1)),
            ),
        };
        let per_pair: f64 = (0..5).map(|i| p[i] * (p1[i] / p0[i]).ln()).sum();
        n * per_pair
    }

    pub fn verdict(&self, counts: &Penta) -> Verdict {
        let llr = self.llr(counts);
        if llr >= self.upper() {
            Verdict::AcceptH1
        } else if llr <= self.lower() {
            Verdict::AcceptH0
        } else {
            Verdict::Running
        }
    }

    /// Brownian approximation of the LLR random walk: `(drift, variance)` per
    /// pair when the true strength is `elo` (in the units of the model).
    ///
    /// `pair_var` is the variance of a pair's average score. It only matters
    /// for the logistic model.
    fn walk(&self, elo: f64, pair_var: f64) -> (f64, f64) {
        let (x0, x1, x) = match self.model {
            Model::Normalized => (
                Self::pair_t(self.elo0),
                Self::pair_t(self.elo1),
                Self::pair_t(elo),
            ),
            Model::Logistic => {
                let sigma = pair_var.sqrt();
                (
                    score_from_elo(self.elo0) / sigma,
                    score_from_elo(self.elo1) / sigma,
                    score_from_elo(elo) / sigma,
                )
            }
        };
        ((x1 - x0) * (x - 0.5 * (x0 + x1)), (x1 - x0) * (x1 - x0))
    }

    /// Probability that the test accepts H1 if the true strength is `elo`.
    pub fn pass_probability(&self, elo: f64, pair_var: f64) -> f64 {
        let (drift, var) = self.walk(elo, pair_var);
        let (a, b) = (self.lower(), self.upper());
        let k = -2.0 * drift / var;
        if (k * (b - a)).abs() < 1e-9 {
            return -a / (b - a);
        }
        // Gambler's ruin for Brownian motion with drift. With s(x) = e^(k·x) the
        // probability of leaving through b is (s(0) - s(a)) / (s(b) - s(a)).
        // Numerator and denominator are scaled so that every exponent is
        // negative, whichever sign the drift has.
        if k > 0.0 {
            let tail = (k * (a - b)).exp();
            ((-k * b).exp() - tail) / (1.0 - tail)
        } else {
            (1.0 - (-k * a).exp()) / (1.0 - (k * (b - a)).exp())
        }
    }

    /// Expected number of *games* until the test stops if the true strength is
    /// `elo`.
    pub fn expected_games(&self, elo: f64, pair_var: f64) -> f64 {
        let (drift, var) = self.walk(elo, pair_var);
        let (a, b) = (self.lower(), self.upper());
        let pairs = if (drift * (b - a) / var).abs() < 1e-7 {
            -a * b / var
        } else {
            let p = self.pass_probability(elo, pair_var);
            (b * p + a * (1.0 - p)) / drift
        };
        2.0 * pairs
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: f64, b: f64, tolerance: f64) {
        assert!(
            (a - b).abs() <= tolerance,
            "{a} is not within {tolerance} of {b}"
        );
    }

    fn sprt(model: Model, elo0: f64, elo1: f64) -> Sprt {
        Sprt::new(model, elo0, elo1, 0.05, 0.05).unwrap()
    }

    #[test]
    fn absurd_bounds_are_refused() {
        let new = |model, a, b| Sprt::new(model, a, b, 0.05, 0.05);
        assert!(new(Model::Normalized, 0.0, 250.0).is_err());
        assert!(new(Model::Normalized, -250.0, 0.0).is_err());
        assert!(new(Model::Normalized, -200.0, 200.0).is_ok());
        assert!(new(Model::Logistic, 0.0, 400.0).is_ok());
        // At the edge of what is allowed, winning everything still passes.
        let t = new(Model::Normalized, 0.0, 200.0).unwrap();
        assert!(t.llr(&Penta([0, 0, 0, 0, 300])) > 100.0);
        assert!(t.llr(&Penta([300, 0, 0, 0, 0])) < -100.0);
    }

    /// The margin of normalised Elo has to cover the truth in 95% of the cases,
    /// also when one side is much stronger.
    #[test]
    fn margins_of_nelo_are_honest() {
        let mut rng = limitless::rng::Rng::new(8);
        // Shares of the five results, from level to one-sided.
        for shares in [
            [0.10, 0.20, 0.40, 0.20, 0.10],
            [0.02, 0.05, 0.13, 0.30, 0.50],
            [0.01, 0.02, 0.05, 0.12, 0.80],
        ] {
            let (mean, var) = moments(&shares);
            let truth = (mean - 0.5) / var.sqrt() / SQRT_2 * NELO_SCALE;
            let covered = (0..2000)
                .filter(|_| {
                    let mut p = Penta::default();
                    for _ in 0..400 {
                        let mut u = rng.unit();
                        let k = shares.iter().position(|s| {
                            u -= s;
                            u < 0.0
                        });
                        p.add_pair(k.unwrap_or(4));
                    }
                    let (low, _, high) = p.nelo();
                    low <= truth && truth <= high
                })
                .count();
            assert!(
                (1860..=1945).contains(&covered),
                "{truth:.0}: {covered} of 2000"
            );
        }
    }

    /// Reference values computed by an independent solver written from the
    /// published definitions. Columns: pair counts, bounds, LLR (normalised),
    /// LLR (logistic), Elo ± error, nElo ± error. The first four rows are also
    /// results that the Apeiron project published for real matches.
    #[test]
    fn reference_values() {
        type Row = (
            [u64; 5],
            (f64, f64),
            f64,
            Option<f64>,
            (f64, f64),
            (f64, f64),
        );
        let rows: [Row; 8] = [
            (
                [79, 530, 1779, 525, 89],
                (0.0, 5.0),
                -0.219,
                None,
                (0.87, 4.71),
                (1.62, 8.79),
            ),
            (
                [147, 484, 1086, 568, 200],
                (0.0, 5.0),
                3.389,
                None,
                (13.29, 6.76),
                (19.01, 9.68),
            ),
            (
                [26, 149, 490, 254, 71],
                (0.0, 5.0),
                4.227,
                None,
                (34.33, 9.53),
                (55.50, 15.47),
            ),
            (
                [273, 234, 709, 259, 275],
                (-10.0, 0.0),
                2.402,
                None,
                (2.88, 10.08),
                (3.29, 11.51),
            ),
            (
                [10, 60, 160, 75, 15],
                (0.0, 10.0),
                0.9231,
                Some(1.2418),
                (13.58, 16.28),
                (22.49, 26.98),
            ),
            (
                [40, 200, 520, 240, 60],
                (0.0, 5.0),
                1.6109,
                Some(2.3582),
                (13.12, 9.29),
                (20.90, 14.81),
            ),
            (
                [40, 200, 520, 240, 60],
                (-5.0, 0.0),
                2.0483,
                Some(3.4503),
                (13.12, 9.29),
                (20.90, 14.81),
            ),
            (
                [300, 2500, 9000, 2700, 350],
                (0.0, 5.0),
                5.3507,
                Some(4.7314),
                (3.51, 2.02),
                (6.85, 3.95),
            ),
        ];
        for (counts, (e0, e1), normalized, logistic, elo, nelo) in rows {
            let p = Penta(counts);
            close(sprt(Model::Normalized, e0, e1).llr(&p), normalized, 6e-4);
            if let Some(v) = logistic {
                close(sprt(Model::Logistic, e0, e1).llr(&p), v, 6e-5);
            }
            let (lo, est, hi) = p.elo();
            close(est, elo.0, 0.006);
            close((hi - lo) / 2.0, elo.1, 0.012);
            let (lo, est, hi) = p.nelo();
            close(est, nelo.0, 0.006);
            close((hi - lo) / 2.0, nelo.1, 0.006);
        }
    }

    #[test]
    fn llr_is_the_maximum_of_the_likelihood() {
        // Property check of the constrained optimum: the solution satisfies its
        // constraint, and no nearby feasible distribution is more likely.
        let p = [0.05, 0.2, 0.45, 0.22, 0.08];
        let q = mle_with_mean(&p, 0.5);
        close(q.iter().sum::<f64>(), 1.0, 1e-12);
        close(moments(&q).0, 0.5, 1e-12);
        let t = 0.07;
        let q = mle_with_t(&p, t);
        close(q.iter().sum::<f64>(), 1.0, 1e-9);
        let (mean, var) = moments(&q);
        close((mean - 0.5) / var.sqrt(), t, 1e-9);
        let likelihood = |q: &[f64; 5]| -> f64 { p.iter().zip(q).map(|(p, q)| p * q.ln()).sum() };
        let best = likelihood(&q);
        // Perturb along random directions, then project back onto the
        // constraint by mixing in a shift of probability between the extremes.
        let mut rng = limitless::rng::Rng::new(11);
        for _ in 0..2000 {
            let mut r = q;
            for v in &mut r {
                *v *= 1.0 + 0.02 * (rng.unit() - 0.5);
            }
            let sum: f64 = r.iter().sum();
            let mut r = r.map(|v| v / sum);
            for _ in 0..60 {
                let (m, v) = moments(&r);
                let error = (m - 0.5) - t * v.sqrt();
                r[0] += error;
                r[4] -= error;
            }
            let (m, v) = moments(&r);
            close((m - 0.5) / v.sqrt(), t, 1e-9);
            assert!(likelihood(&r) <= best + 1e-12);
        }
    }

    #[test]
    fn symmetry() {
        let p = Penta([40, 200, 520, 240, 60]);
        let mut mirrored = p;
        mirrored.0.reverse();
        for model in [Model::Normalized, Model::Logistic] {
            // Swapping the engines and negating the bounds flips the sign.
            close(
                sprt(model, 0.0, 5.0).llr(&p),
                -sprt(model, -5.0, 0.0).llr(&mirrored),
                1e-9,
            );
        }
        close(p.elo().1, -mirrored.elo().1, 1e-9);
        close(p.los() + mirrored.los(), 1.0, 1e-12);
    }

    #[test]
    fn degenerate_counts_stay_finite() {
        for counts in [
            [0; 5],
            [0, 0, 10, 0, 0],
            [0, 0, 0, 0, 5],
            [7, 0, 0, 0, 0],
            [1, 0, 0, 0, 1],
        ] {
            let p = Penta(counts);
            for model in [Model::Normalized, Model::Logistic] {
                assert!(sprt(model, 0.0, 5.0).llr(&p).is_finite(), "{counts:?}");
            }
            assert!((0.0..=1.0).contains(&p.los()));
        }
    }

    #[test]
    fn normal_distribution() {
        // Values from standard tables.
        close(normal_cdf(0.0), 0.5, 1e-15);
        close(normal_cdf(Z95), 0.975, 1e-14);
        close(normal_cdf(-3.0), 0.001_349_898_031_630_095, 1e-15);
        close(normal_cdf(1.0), 0.841_344_746_068_543, 1e-14);
        close(erfc(5.0), 1.537_459_794_428_035e-12, 1e-24);
        // Both expansions agree where they meet.
        close(erfc(2.0 - 1e-13), erfc(2.0), 1e-13);
    }

    #[test]
    fn walds_bounds() {
        let s = sprt(Model::Normalized, 0.0, 5.0);
        close(s.upper(), 19f64.ln(), 1e-12);
        close(s.lower(), -(19f64.ln()), 1e-12);
        assert_eq!(s.verdict(&Penta([0; 5])), Verdict::Running);
        assert!(Sprt::new(Model::Logistic, 5.0, 0.0, 0.05, 0.05).is_err());
        assert!(Sprt::new(Model::Logistic, 0.0, 5.0, 0.0, 0.05).is_err());
        assert!(Sprt::new(Model::Logistic, 0.0, 5.0, 0.6, 0.5).is_err());
    }

    #[test]
    fn expected_cost_of_a_test() {
        // For [0, 10] nElo: about 6,400 games at either bound and 10,500 in the
        // middle, half that number again for error rates of 5%.
        let s = sprt(Model::Normalized, 0.0, 10.0);
        close(s.expected_games(0.0, 0.0), 6400.0, 100.0);
        close(s.expected_games(10.0, 0.0), 6400.0, 100.0);
        close(s.expected_games(5.0, 0.0), 10470.0, 100.0);
        close(s.pass_probability(0.0, 0.0), 0.05, 1e-9);
        close(s.pass_probability(10.0, 0.0), 0.95, 1e-9);
        close(s.pass_probability(5.0, 0.0), 0.5, 1e-9);
        // Continuous across the removable singularity.
        close(s.pass_probability(5.0 + 1e-7, 0.0), 0.5, 1e-6);
        close(
            s.expected_games(5.0 + 1e-5, 0.0),
            s.expected_games(5.0, 0.0),
            1.0,
        );
        // The logistic model depends on the variance of the pairs.
        let s = sprt(Model::Logistic, 0.0, 10.0);
        assert!(s.expected_games(0.0, 0.03) < s.expected_games(0.0, 0.06));
        close(s.pass_probability(0.0, 0.05), 0.05, 1e-9);
    }

    /// The error rates must hold in practice, not only in Wald's theory.
    #[test]
    fn simulated_error_rates() {
        let mut rng = limitless::rng::Rng::new(2024);
        let s = sprt(Model::Normalized, 0.0, 30.0);
        for (true_nelo, expected_pass) in [(0.0, 0.05), (30.0, 0.95)] {
            // Outcome distribution with the desired strength.
            let q = mle_with_t(&[0.06, 0.2, 0.46, 0.2, 0.08], Sprt::pair_t(true_nelo));
            let runs = 400;
            let mut passes = 0;
            for _ in 0..runs {
                let mut p = Penta::default();
                loop {
                    let mut u = rng.unit();
                    let mut i = 0;
                    while i < 4 && u >= q[i] {
                        u -= q[i];
                        i += 1;
                    }
                    p.add_pair(i);
                    if p.pairs() % 4 != 0 {
                        continue; // looking every other game would be slow
                    }
                    match s.verdict(&p) {
                        Verdict::Running => {}
                        Verdict::AcceptH1 => {
                            passes += 1;
                            break;
                        }
                        Verdict::AcceptH0 => break,
                    }
                }
            }
            let rate = passes as f64 / runs as f64;
            close(rate, expected_pass, 0.03);
        }
    }

    // -- independent reference values ---------------------------------------

    fn vectors() -> crate::json::Json {
        crate::json::Json::parse(include_str!("../data/stats_vectors.json")).unwrap()
    }

    fn number(j: &crate::json::Json, path: &str) -> f64 {
        path.split('.')
            .fold(j, |j, k| {
                j.get(k)
                    .unwrap_or_else(|| panic!("no {k} in {}", j.compact()))
            })
            .as_f64()
            .unwrap()
    }

    fn penta(j: &crate::json::Json) -> Penta {
        let v: Vec<u64> = j
            .as_arr()
            .unwrap()
            .iter()
            .map(|n| n.as_u64().unwrap())
            .collect();
        Penta(v.try_into().unwrap())
    }

    fn test_of(j: &crate::json::Json) -> Sprt {
        let model = Model::parse(j.get("model").unwrap().as_str().unwrap()).unwrap();
        let rate = |k: &str| j.get(k).and_then(|v| v.as_f64()).unwrap_or(0.05);
        Sprt::new(
            model,
            number(j, "elo0"),
            number(j, "elo1"),
            rate("alpha"),
            rate("beta"),
        )
        .unwrap()
    }

    fn relative(a: f64, b: f64, tolerance: f64) {
        assert!(
            (a - b).abs() <= tolerance * b.abs().max(1e-3),
            "{a} against {b}"
        );
    }

    /// `data/stats_vectors.json` was computed by a separate program with
    /// extended precision and a different algorithm for every quantity.
    #[test]
    fn exact_likelihood_ratios() {
        let v = vectors();
        let mut n = 0;
        for c in v.get("sprt_llr").unwrap().as_arr().unwrap() {
            if c.get("kind").unwrap().as_str() != Some("pentanomial") {
                continue; // we only work with pairs
            }
            let llr = test_of(c).llr(&penta(c.get("counts").unwrap()));
            relative(llr, number(c, "expected.exact"), 1e-6);
            n += 1;
        }
        assert!(n >= 20, "{n}");
    }

    /// Results of real tests, as published by the Stockfish project.
    #[test]
    fn published_test_results() {
        let v = vectors();
        let checks = v.get("published_checks").unwrap().as_arr().unwrap();
        for c in checks {
            let counts = c.get("counts").unwrap();
            if counts.as_arr().unwrap().len() != 5 {
                continue;
            }
            let llr = test_of(c).llr(&penta(counts));
            relative(llr, number(c, "exact_llr"), 1e-6);
            let half_digit = 0.5 * 10f64.powi(-(number(c, "decimals") as i32));
            close(llr, number(c, "printed_llr"), 1.2 * half_digit + 1e-9);
        }
        assert!(checks.len() >= 20);
    }

    #[test]
    fn estimates_with_error_bars() {
        let v = vectors();
        for c in v.get("score_stats").unwrap().as_arr().unwrap() {
            if c.get("kind").unwrap().as_str() != Some("pentanomial") {
                continue;
            }
            let p = penta(c.get("counts").unwrap());
            let e = |k: &str| number(c, &format!("expected.{k}"));
            relative(p.mean_var().0, e("mean"), 1e-12);
            relative(p.mean_var().1, e("var_unit"), 1e-12);
            let (lo, mid, hi) = p.elo();
            relative(mid, e("elo"), 1e-9);
            relative(lo, e("elo_lo"), 1e-9);
            relative(hi, e("elo_hi"), 1e-9);
            relative(p.los(), e("los"), 1e-9);
            // Our nElo regularises empty buckets; compare where there are none.
            if p.0.iter().all(|&n| n > 0) {
                let (lo, mid, hi) = p.nelo();
                relative(mid, e("nelo"), 1e-9);
                relative((hi - lo) / 2.0, e("nelo_err_refined"), 1e-9);
            }
        }
    }

    #[test]
    fn a_test_stops_at_the_right_moment() {
        let v = vectors();
        for t in v.get("sprt_trajectories").unwrap().as_arr().unwrap() {
            let sprt = test_of(t);
            let mut p = Penta::default();
            let mut stopped = None;
            for (i, c) in t
                .get("pair_results")
                .unwrap()
                .as_str()
                .unwrap()
                .bytes()
                .enumerate()
            {
                p.add_pair((c - b'0') as usize);
                match sprt.verdict(&p) {
                    Verdict::Running => {}
                    verdict => {
                        stopped = Some((i as u64 + 1, verdict));
                        break;
                    }
                }
            }
            let expected = t.get("expected").unwrap();
            let decision = match expected.get("decision").and_then(|d| d.as_str()) {
                Some("H1") => Some(Verdict::AcceptH1),
                Some("H0") => Some(Verdict::AcceptH0),
                _ => None,
            };
            assert_eq!(stopped.map(|s| s.1), decision);
            if let Some((pairs, _)) = stopped {
                assert_eq!(
                    Some(pairs),
                    expected.get("stop_after_pairs").unwrap().as_u64()
                );
            }
        }
    }

    #[test]
    fn planning_numbers() {
        let v = vectors();
        for c in v.get("sprt_planning").unwrap().as_arr().unwrap() {
            if c.get("model").unwrap().as_str() != Some("normalized") {
                continue; // the logistic model depends on an assumed variance
            }
            let sprt = test_of(c);
            let truth = number(c, "true_elo");
            relative(
                sprt.pass_probability(truth, 0.0),
                number(c, "expected.pass_probability"),
                1e-9,
            );
            relative(
                sprt.expected_games(truth, 0.0),
                number(c, "expected.expected_games"),
                1e-9,
            );
        }
    }
}
