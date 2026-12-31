//! Tuning parameters by playing.
//!
//! Two methods share the same machinery. Both play pairs in which the two sides
//! are the *same* engine with opposite deviations from the current values, so
//! that whatever is learned is about the parameters and nothing else.
//!
//! **Factor match** (`lab factor`). In every pair each parameter is moved up for
//! one side and down for the other, the direction being drawn at random and
//! independently for each parameter. Afterwards a regression recovers the effect
//! of each one, with the same precision as if the whole match had been about it
//! alone. Fifty parameters cost no more than one, there is nothing to configure
//! and nothing to diverge, and parameters without any effect show up, too. This
//! is the method of first choice.
//!
//! **SPSA** (`lab spsa`). Follows the gradient continuously. It can travel
//! further and polish finer, but needs many games and sensible step sizes.
//!
//! The result of either is a suggestion, to be confirmed by one SPRT.

use crate::args::Args;
use crate::builder;
use crate::clock;
use crate::engine::EngineConfig;
use crate::game::Pair;
use crate::json::{Json, object};
use crate::openings::Schedule;
use crate::pool::{Next, Pool, Task, catch_interrupts, was_interrupted};
use crate::run::{Common, MachineLock, default_seed, engine_options};
use crate::stats::{NELO_SCALE, Z95, normal_cdf};
use limitless::rng::Rng;
use std::collections::HashMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

pub const FLAGS: &[&str] = &["pin", "resume", "no-adjudication", "force"];

/// A parameter as the engine reports it.
#[derive(Clone, Debug, PartialEq)]
struct Parameter {
    name: String,
    default: f64,
    min: f64,
    max: f64,
    /// Change that should be noticeable in play.
    step: f64,
}

/// Asks an engine for its tunable parameters.
fn parameters_of(path: &str) -> Result<Vec<Parameter>, String> {
    let mut child = Command::new(path)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .map_err(|e| format!("cannot start {path}: {e}"))?;
    child
        .stdin
        .take()
        .expect("piped")
        .write_all(b"params\n")
        .map_err(|e| format!("cannot talk to {path}: {e}"))?;
    let out = child
        .wait_with_output()
        .map_err(|e| format!("{path}: {e}"))?;
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .map(|line| {
            let w: Vec<&str> = line.split_whitespace().collect();
            let number = |i: usize| w.get(i).and_then(|v| v.parse::<f64>().ok());
            match (w.len(), number(1), number(2), number(3), number(4)) {
                (5, Some(default), Some(min), Some(max), Some(step)) => Ok(Parameter {
                    name: w[0].to_string(),
                    default,
                    min,
                    max,
                    step,
                }),
                _ => Err(format!("cannot understand parameter line {line:?}")),
            }
        })
        .collect()
}

/// Selects parameters by comma-separated names, where `group.*` is allowed.
fn select(all: Vec<Parameter>, pattern: &str) -> Result<Vec<Parameter>, String> {
    let patterns: Vec<&str> = pattern.split(',').map(str::trim).collect();
    for p in &patterns {
        let hit = |q: &Parameter| match p.strip_suffix('*') {
            Some(prefix) => q.name.starts_with(prefix),
            None => q.name == *p,
        };
        if !all.iter().any(hit) {
            return Err(format!("no parameter matches {p:?}"));
        }
    }
    Ok(all
        .into_iter()
        .filter(|q| {
            patterns.iter().any(|p| match p.strip_suffix('*') {
                Some(prefix) => q.name.starts_with(prefix),
                None => q.name == *p,
            })
        })
        .collect())
}

/// Everything both methods need to get going.
struct Setup {
    common: Common,
    engines: [EngineConfig; 2],
    parameters: Vec<Parameter>,
    schedule: Schedule,
    out: PathBuf,
    /// Continue what is in the folder already.
    resume: bool,
    /// Keeps other timed matches off the machine.
    _lock: Option<MachineLock>,
}

/// Creates the folder of a run together with a description of what is played
/// there. If it exists, it has to be the same: results that were obtained with
/// other values or openings must not get mixed in.
fn claim_folder(out: &Path, manifest: &Json, resume: bool) -> Result<(), String> {
    let path = out.join("manifest.json");
    let shown = out.display();
    if !path.exists() {
        if resume {
            return Err(format!("there is no run in {shown} that could be resumed"));
        }
        std::fs::create_dir_all(out).map_err(|e| format!("cannot create {shown}: {e}"))?;
        return save(&path, manifest);
    }
    if !resume {
        return Err(format!(
            "{shown} contains a run already; use --resume to continue it"
        ));
    }
    let text = std::fs::read_to_string(&path).map_err(|e| format!("cannot read manifest: {e}"))?;
    let old = Json::parse(&text)?;
    for (key, value) in manifest.as_obj().unwrap_or(&[]) {
        let before = old.get(key).map(Json::compact).unwrap_or_default();
        if before != value.compact() {
            return Err(format!(
                "cannot resume {shown}: {key} was {before} and is {} now",
                value.compact()
            ));
        }
    }
    Ok(())
}

/// `settings` are those options of the method that determine what is played.
fn prepare(mut args: Args, kind: &str, settings: Json) -> Result<Setup, String> {
    let engine = args.text("engine").unwrap_or_else(|| "worktree".into());
    let pattern = args.text("params").unwrap_or_else(|| "search.*".into());
    let mut options = engine_options(args.all("option"))?;
    let (resume, force) = (args.flag("resume"), args.flag("force"));
    let out = args.text("out");
    let seed = default_seed(out.as_deref(), resume)?;
    let common = Common::parse(&mut args, "2+0.02", seed)?;
    args.finish()?;
    options.extend(common.engine_options());
    if common.game.control[0] != common.game.control[1] {
        return Err("--base-tc is for tests; here, both sides are the same engine".into());
    }
    if resume && out.is_none() {
        return Err("--resume needs --out, the folder of the run to be continued".into());
    }
    let out =
        PathBuf::from(out.unwrap_or_else(|| format!("runs/{kind}-{}", clock::stamp(clock::now()))));
    let lock = match (common.game.is_timed(), force) {
        (true, false) => Some(MachineLock::acquire()?),
        _ => None,
    };
    let binary = builder::resolve(&engine, "tune")?;
    let parameters = select(parameters_of(&binary.path)?, &pattern)?;
    let schedule = Schedule::new(&common.book, &common.variants, common.seed)?;
    let codes: Vec<&str> = common.variants.iter().map(|v| v.code).collect();
    let described = parameters.iter().map(|p| {
        let numbers = vec![p.default, p.min, p.max, p.step];
        (p.name.clone(), Json::from(numbers))
    });
    let hash = builder::file_hash(Path::new(&binary.path))?;
    let manifest = object([
        ("format", 1u64.into()),
        ("kind", kind.into()),
        ("engine", format!("{hash:016x}").into()),
        (
            "options",
            Json::Obj(
                options
                    .iter()
                    .map(|(n, v)| (n.clone(), v.as_str().into()))
                    .collect(),
            ),
        ),
        ("control", common.game.control[0].to_string().into()),
        ("adjudication", common.game.adjudication.describe().into()),
        ("seed", common.seed.into()),
        ("book_hash", format!("{:016x}", common.book.hash).into()),
        ("variants", codes.into()),
        ("settings", settings),
        ("parameters", Json::Obj(described.collect())),
    ]);
    claim_folder(&out, &manifest, resume)?;
    println!(
        "{kind}: {} parameters of {}, {} on {} threads, seed {}\nWriting to {}\n",
        parameters.len(),
        binary.label,
        common.game.control[0],
        common.workers,
        common.seed,
        out.display()
    );
    let engines = ["up", "down"].map(|name| EngineConfig {
        name: name.into(),
        path: binary.path.clone(),
        options: options.clone(),
    });
    Ok(Setup {
        common,
        engines,
        parameters,
        schedule,
        out,
        resume,
        _lock: lock,
    })
}

fn save(path: &Path, value: &Json) -> Result<(), String> {
    // Never leave half a checkpoint behind.
    let partial = path.with_extension("tmp");
    std::fs::write(&partial, value.pretty())
        .and_then(|()| std::fs::rename(&partial, path))
        .map_err(|e| format!("cannot write {}: {e}", path.display()))
}

/// Result of a pair as wins minus losses, or `None` if it does not count.
fn outcome(pair: &Pair) -> Option<f64> {
    pair.score().map(|half| half as f64 - 2.0)
}

/// Whether the results can be trusted. Games that are lost on time say nothing
/// about parameters, and an engine that crashes with some setting has a problem.
#[derive(Default, Clone, Copy)]
struct Health {
    pairs: u64,
    ruined: u32,
    /// Games lost because an engine was too slow or did not answer at all.
    late: u64,
}

impl Health {
    /// Takes note of a finished pair. Returns how many of its games were lost on
    /// time, or an error if it makes no sense to go on.
    fn look_at(&mut self, pair: &Pair) -> Result<u64, String> {
        self.pairs += 1;
        let mut late = 0;
        for f in pair.faults() {
            if !f.kind.voids() {
                late += 1;
                continue;
            }
            self.ruined += 1;
            eprintln!(
                "pair {} does not count: {}: {}",
                pair.index,
                f.kind.name(),
                f.detail
            );
            if self.ruined >= 5 {
                return Err(
                    "too many ruined pairs; a parameter setting probably breaks the engine".into(),
                );
            }
        }
        self.late += late;
        Ok(late)
    }

    fn to_json(self) -> Json {
        object([
            ("pairs", self.pairs.into()),
            ("ruined", (self.ruined as u64).into()),
            ("late", self.late.into()),
        ])
    }

    fn from_json(j: Option<&Json>) -> Health {
        let number = |k: &str| j.and_then(|j| j.get(k)).and_then(Json::as_u64);
        Health {
            pairs: number("pairs").unwrap_or(0),
            ruined: number("ruined").unwrap_or(0) as u32,
            late: number("late").unwrap_or(0),
        }
    }

    /// Why the results are worthless, if they are. The limit is that of matches.
    fn defect(&self) -> Option<String> {
        let games = 2 * self.pairs;
        (self.late >= 5 && self.late * 100 > games)
            .then(|| format!("{} of {games} games were lost on time", self.late))
    }
}

// ---------------------------------------------------------------------------
// Factor match
// ---------------------------------------------------------------------------

/// Direction (+1 or -1) of each parameter for the first engine in a pair.
fn signs(seed: u64, pair: u64, n: usize) -> Vec<f64> {
    let mut rng = Rng::for_index(seed ^ 0xfac7, pair);
    (0..n)
        .map(|_| if rng.below(2) == 0 { 1.0 } else { -1.0 })
        .collect()
}

/// Accumulates a linear regression of outcomes on signs.
struct Regression {
    n: usize,
    count: f64,
    /// Sums of products of signs, and of signs with outcomes.
    xx: Vec<f64>,
    xy: Vec<f64>,
    yy: f64,
}

impl Regression {
    fn new(n: usize) -> Regression {
        Regression {
            n,
            count: 0.0,
            xx: vec![0.0; n * n],
            xy: vec![0.0; n],
            yy: 0.0,
        }
    }

    fn add(&mut self, x: &[f64], y: f64) {
        for i in 0..self.n {
            for j in 0..self.n {
                self.xx[i * self.n + j] += x[i] * x[j];
            }
            self.xy[i] += x[i] * y;
        }
        self.yy += y * y;
        self.count += 1.0;
    }

    /// Coefficients and their standard errors. No intercept: exchanging the two
    /// sides must exchange the result.
    fn solve(&self) -> Option<Vec<(f64, f64)>> {
        let n = self.n;
        if self.count < 2.0 * n as f64 + 10.0 {
            return None;
        }
        // Gauss-Jordan on [XᵀX | I], which yields the inverse for the errors.
        let mut a = vec![vec![0.0; 2 * n]; n];
        for i in 0..n {
            for j in 0..n {
                a[i][j] = self.xx[i * n + j];
            }
            a[i][n + i] = 1.0;
        }
        for i in 0..n {
            let pivot = (i..n).max_by(|&p, &q| a[p][i].abs().total_cmp(&a[q][i].abs()))?;
            a.swap(i, pivot);
            let d = a[i][i];
            if d.abs() < 1e-9 {
                return None;
            }
            a[i].iter_mut().for_each(|v| *v /= d);
            let row = a[i].clone();
            for (k, other) in a.iter_mut().enumerate() {
                if k != i {
                    let f = other[i];
                    other.iter_mut().zip(&row).for_each(|(v, r)| *v -= f * r);
                }
            }
        }
        let beta: Vec<f64> = (0..n)
            .map(|i| (0..n).map(|j| a[i][n + j] * self.xy[j]).sum())
            .collect();
        let explained: f64 = beta.iter().zip(&self.xy).map(|(b, c)| b * c).sum();
        let variance = ((self.yy - explained) / (self.count - n as f64)).max(1e-12);
        Some(
            (0..n)
                .map(|i| (beta[i], (variance * a[i][n + i]).sqrt()))
                .collect(),
        )
    }

    /// Normalised Elo per unit of coefficient. A coefficient is the average of
    /// wins minus losses per pair when one side has the higher setting and the
    /// other the lower one. A pair's average score is a quarter of that away
    /// from one half, and nElo relates it to √2 times its standard deviation.
    fn nelo_unit(&self) -> f64 {
        let deviation = (self.yy / self.count.max(1.0)).sqrt();
        NELO_SCALE / (std::f64::consts::SQRT_2 * deviation.max(1e-9))
    }
}

/// Standard errors from which an effect is regarded as clear.
const CLEAR: f64 = 2.6;

/// A better value for a parameter, given the high and the low value that were
/// compared and the difference between them in standard errors.
///
/// The comparison is between high and low, so no difference can mean that a
/// parameter does nothing, but also that its present value is the best. A full
/// step is therefore only taken if the effect is clear, and half a step if it is
/// likely. Leaving out everything that is not significant would be too cautious:
/// most real effects are small.
fn proposal(default: i64, [high, low]: [i64; 2], z: f64, threshold: f64) -> Option<i64> {
    let better = if z > 0.0 { high } else { low };
    let way = better - default;
    if z.abs() <= threshold || way == 0 {
        None
    } else if z.abs() > CLEAR {
        Some(better)
    } else {
        // Half of it, but at least one.
        Some(default + (way + way.signum()) / 2)
    }
}

/// `lab factor`
///
/// Values are proposed for parameters whose effect exceeds `threshold` standard
/// errors, see [`proposal`]. The bundle as a whole is tested afterwards.
pub fn factor(mut args: Args) -> Result<i32, String> {
    let scale: f64 = args.or("scale", 1.0)?;
    let threshold: f64 = args.or("threshold", 1.0)?;
    let pairs: u64 = args.or("pairs", 5000)?;
    let s = prepare(args, "factor", object([("scale", scale.into())]))?;
    let n = s.parameters.len();
    let seed = s.common.seed;
    let distinct = s.schedule.distinct_pairs();
    if pairs > distinct && !s.common.game.is_timed() {
        // Few parameters have few combinations, so the same engines would play
        // the same games again.
        if n < 8 {
            return Err(format!(
                "the book has only {distinct} different pairs. Without a clock and with so few \
                 parameters, more would only repeat games; use a clock or a larger book"
            ));
        }
        println!("Openings repeat after {distinct} pairs, with other parameters.\n");
    }

    // Up and down values, at least one unit apart from the default and within
    // the allowed range.
    let values: Vec<[i64; 2]> = s
        .parameters
        .iter()
        .map(|p| {
            let d = (p.step * scale).round().max(1.0);
            [
                (p.default + d).min(p.max) as i64,
                (p.default - d).max(p.min) as i64,
            ]
        })
        .collect();
    let mut regression = Regression::new(n);
    let log_path = s.out.join("outcomes.txt");
    let mut health = Health::default();
    let mut finished = std::collections::BTreeSet::new();
    if s.resume
        && let Ok(text) = std::fs::read_to_string(&log_path)
    {
        // Number of the pair, result, games lost on time.
        for line in text.lines() {
            let w: Vec<f64> = line.split(' ').filter_map(|w| w.parse().ok()).collect();
            if let [i, y, late] = w[..]
                && finished.insert(i as u64)
            {
                regression.add(&signs(seed, i as u64, n), y);
                health.pairs += 1;
                health.late += late as u64;
            }
        }
        println!("Resuming after {} pairs.", finished.len());
    }
    let mut log = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&log_path)
        .map_err(|e| format!("cannot open {}: {e}", log_path.display()))?;

    let mut index = 0;
    let next = || {
        while finished.contains(&index) {
            index += 1;
        }
        if index >= pairs {
            return None;
        }
        let x = signs(seed, index, n);
        let side = |up: f64| -> Vec<(String, String)> {
            (0..n)
                .map(|i| {
                    let v = values[i][(x[i] * up < 0.0) as usize];
                    (s.parameters[i].name.clone(), v.to_string())
                })
                .collect()
        };
        let (opening, first_white) = s.schedule.pair(index);
        let task = Task {
            index,
            opening: s.common.book.openings[opening].clone(),
            first_white,
            options: [side(1.0), side(-1.0)],
        };
        index += 1;
        Some(task)
    };
    catch_interrupts();
    let mut shown = Instant::now();
    let mut error = None;
    Pool {
        engines: &s.engines,
        game: &s.common.game,
        workers: s.common.workers,
        pin: s.common.pin,
    }
    .run(next, |pair| {
        let late = match health.look_at(&pair) {
            Ok(late) => late,
            Err(e) => {
                error = Some(e);
                return Next::Abort;
            }
        };
        if let Some(y) = outcome(&pair) {
            regression.add(&signs(seed, pair.index, n), y);
            if let Err(e) = writeln!(log, "{} {y} {late}", pair.index) {
                error = Some(format!("cannot write the log: {e}"));
                return Next::Abort;
            }
        }
        if shown.elapsed() > Duration::from_secs(20) {
            shown = Instant::now();
            let note = match health.late {
                0 => String::new(),
                n => format!(", {n} games lost on time"),
            };
            println!("{:>7} of {pairs} pairs{note}", regression.count);
        }
        Next::Continue
    });
    if let Some(e) = error {
        return Err(e);
    }
    if let Some(defect) = health.defect() {
        println!("\nVOID: {defect}. Use fewer games at a time or a slower time control.");
        return Ok(3);
    }
    let Some(solution) = regression.solve() else {
        println!("Not enough pairs for {n} parameters yet.");
        return Ok(2);
    };

    let unit = regression.nelo_unit();
    println!("\nEffect of the high setting against the low one, in nElo with 95% margins,");
    println!("from {} pairs.\n", regression.count);
    println!(
        "{:<30} {:>8} {:>8} {:>8} {:>16} {:>6}",
        "parameter", "current", "low", "high", "effect", "z"
    );
    let mut order: Vec<usize> = (0..n).collect();
    order.sort_by(|&a, &b| {
        (solution[b].0 / solution[b].1)
            .abs()
            .total_cmp(&(solution[a].0 / solution[a].1).abs())
    });
    let mut bundle = Vec::new();
    let mut table = Vec::new();
    let mut significant = 0;
    for &i in &order {
        let p = &s.parameters[i];
        let (b, se) = solution[i];
        let z = b / se;
        let (effect, margin) = (b * unit, Z95 * se * unit);
        let mark = if z.abs() > CLEAR {
            "**"
        } else if z.abs() > 1.96 {
            "*"
        } else {
            ""
        };
        println!(
            "{:<30} {:>8} {:>8} {:>8} {effect:>+8.1} ± {margin:<5.1} {z:>+6.2} {mark}",
            p.name, p.default, values[i][1], values[i][0]
        );
        significant += (z.abs() > Z95) as usize;
        if let Some(value) = proposal(p.default as i64, values[i], z, threshold) {
            bundle.push((p.name.clone(), Json::from(value as f64)));
        }
        table.push(object([
            ("name", p.name.as_str().into()),
            ("low", (values[i][1] as f64).into()),
            ("high", (values[i][0] as f64).into()),
            ("effect_nelo", effect.into()),
            ("margin", margin.into()),
            ("z", z.into()),
        ]));
    }
    println!(
        "\n{significant} of {n} are significant at 95%; chance alone would produce about {:.1}.",
        0.05 * n as f64
    );
    println!(
        "For {} new values are proposed; without any real effect it would be about {:.0}.",
        bundle.len(),
        2.0 * (1.0 - normal_cdf(threshold)) * n as f64
    );
    let result = object([
        ("pairs", regression.count.into()),
        ("effects", Json::Arr(table)),
        ("values", Json::Obj(bundle)),
    ]);
    let path = s.out.join("result.json");
    save(&path, &result)?;
    println!(
        "Put them into the source with: lab apply {}",
        path.display()
    );
    println!("Then confirm the bundle: lab sprt --base HEAD");
    Ok(if was_interrupted() { 130 } else { 0 })
}

// ---------------------------------------------------------------------------
// SPSA
// ---------------------------------------------------------------------------

/// Gain sequences of simultaneous perturbation stochastic approximation, given
/// by their values at the end of the run, which are easier to choose.
#[derive(Clone, Debug)]
struct Gains {
    iterations: f64,
    stability: f64,
    alpha: f64,
    gamma: f64,
}

impl Gains {
    fn new(iterations: u64) -> Gains {
        Gains {
            iterations: iterations as f64,
            stability: 0.1 * iterations as f64,
            alpha: 0.602,
            gamma: 0.101,
        }
    }

    /// Size of the perturbation in iteration `k`.
    fn c(&self, k: f64, c_end: f64) -> f64 {
        c_end * (self.iterations / (k + 1.0)).powf(self.gamma)
    }

    /// Step per unit of outcome, in units of the perturbation.
    fn r(&self, k: f64, c_end: f64, r_end: f64) -> f64 {
        let a_end = r_end * c_end * c_end;
        let a = a_end
            * ((self.stability + self.iterations) / (self.stability + k + 1.0)).powf(self.alpha);
        let c = self.c(k, c_end);
        a / (c * c)
    }
}

/// Rounds down or up at random so that the average is exact. Both sides use the
/// same random number, or rounding would add noise to their difference.
fn round_at(v: f64, u: f64, p: &Parameter) -> i64 {
    (v.clamp(p.min, p.max) + u).floor().clamp(p.min, p.max) as i64
}

/// `lab spsa`
pub fn spsa(mut args: Args) -> Result<i32, String> {
    let pairs: u64 = args.or("pairs", 20_000)?;
    let r_end: f64 = args.or("r-end", 0.002)?;
    let settings = object([("pairs", pairs.into()), ("r_end", r_end.into())]);
    let s = prepare(args, "spsa", settings)?;
    let n = s.parameters.len();
    let seed = s.common.seed;
    let gains = Gains::new(pairs);
    let mut theta: Vec<f64> = s.parameters.iter().map(|p| p.default).collect();
    // Average over the last quarter, which is less noisy than the last value.
    let mut average = vec![0.0; n];
    let mut averaged = 0.0;
    let mut done = 0u64;
    let mut health = Health::default();
    let state_path = s.out.join("state.json");
    if s.resume {
        let text =
            std::fs::read_to_string(&state_path).map_err(|e| format!("cannot resume: {e}"))?;
        let j = Json::parse(&text)?;
        let names: Vec<&str> = j
            .get("names")
            .and_then(Json::as_arr)
            .unwrap_or(&[])
            .iter()
            .filter_map(Json::as_str)
            .collect();
        let ours: Vec<&str> = s.parameters.iter().map(|p| p.name.as_str()).collect();
        if names != ours || j.get("pairs").and_then(Json::as_u64) != Some(pairs) {
            return Err(
                "the saved state belongs to other parameters or another number of pairs".into(),
            );
        }
        let vector = |k: &str| -> Result<Vec<f64>, String> {
            let v: Vec<f64> = j
                .get(k)
                .and_then(Json::as_arr)
                .unwrap_or(&[])
                .iter()
                .filter_map(Json::as_f64)
                .collect();
            if v.len() == n {
                Ok(v)
            } else {
                Err(format!("damaged state: {k}"))
            }
        };
        theta = vector("theta")?;
        average = vector("average")?;
        averaged = j.get("averaged").and_then(Json::as_f64).unwrap_or(0.0);
        done = j.get("done").and_then(Json::as_u64).unwrap_or(0);
        health = Health::from_json(j.get("health"));
        println!("Resuming after {done} pairs.");
    }

    // Pairs in progress, with the perturbation they are testing. Pairs overlap,
    // so each uses the values that were current when it started.
    let pending = std::cell::RefCell::new(HashMap::<u64, (f64, Vec<f64>)>::new());
    let theta = std::cell::RefCell::new(theta);
    let mut started = done;
    let next = || {
        if started >= pairs {
            return None;
        }
        let k = started as f64;
        let mut rng = Rng::for_index(seed ^ 0x5b5a, started);
        let delta: Vec<f64> = (0..n)
            .map(|_| if rng.below(2) == 0 { 1.0 } else { -1.0 })
            .collect();
        let u = rng.unit();
        let now = theta.borrow();
        let side = |sign: f64| -> Vec<(String, String)> {
            (0..n)
                .map(|i| {
                    let p = &s.parameters[i];
                    let v = now[i] + sign * delta[i] * gains.c(k, p.step);
                    (p.name.clone(), round_at(v, u, p).to_string())
                })
                .collect()
        };
        let options = [side(1.0), side(-1.0)];
        pending.borrow_mut().insert(started, (k, delta));
        let (opening, first_white) = s.schedule.pair(started);
        let task = Task {
            index: started,
            opening: s.common.book.openings[opening].clone(),
            first_white,
            options,
        };
        started += 1;
        Some(task)
    };
    catch_interrupts();
    let mut shown = Instant::now();
    let mut error = None;
    let names: Vec<&str> = s.parameters.iter().map(|p| p.name.as_str()).collect();
    let state = |theta: &[f64], average: &[f64], averaged: f64, done: u64, health: Health| {
        object([
            ("names", names.clone().into()),
            ("pairs", pairs.into()),
            ("done", done.into()),
            ("theta", theta.to_vec().into()),
            ("average", average.to_vec().into()),
            ("averaged", averaged.into()),
            ("health", health.to_json()),
        ])
    };
    Pool {
        engines: &s.engines,
        game: &s.common.game,
        workers: s.common.workers,
        pin: s.common.pin,
    }
    .run(next, |pair| {
        if let Err(e) = health.look_at(&pair) {
            error = Some(e);
            return Next::Abort;
        }
        let Some((k, delta)) = pending.borrow_mut().remove(&pair.index) else {
            return Next::Continue;
        };
        let mut theta = theta.borrow_mut();
        if let Some(y) = outcome(&pair) {
            for i in 0..n {
                let p = &s.parameters[i];
                let step = gains.r(k, p.step, r_end) * gains.c(k, p.step) * y * delta[i];
                theta[i] = (theta[i] + step).clamp(p.min, p.max);
            }
        }
        done += 1;
        if done > pairs * 3 / 4 {
            averaged += 1.0;
            for i in 0..n {
                average[i] += (theta[i] - average[i]) / averaged;
            }
        }
        if shown.elapsed() > Duration::from_secs(20) {
            shown = Instant::now();
            println!(
                "{done:>7} of {pairs} pairs, {} games lost on time",
                health.late
            );
            let now = state(&theta, &average, averaged, done, health);
            if let Err(e) = save(&state_path, &now) {
                error = Some(e);
                return Next::Abort;
            }
        }
        Next::Continue
    });
    if let Some(e) = error {
        return Err(e);
    }
    let theta = theta.into_inner();
    let end = state(&theta, &average, averaged, done, health);
    save(&state_path, &end)?;
    if let Some(defect) = health.defect() {
        println!("\nVOID: {defect}. Use fewer games at a time or a slower time control.");
        return Ok(3);
    }
    let last = if averaged > 0.0 { &average } else { &theta };
    println!(
        "\n{:<30} {:>9} {:>9} {:>14}",
        "parameter", "before", "after", "moved (steps)"
    );
    let mut values = Vec::new();
    for (p, v) in s.parameters.iter().zip(last) {
        println!(
            "{:<30} {:>9} {:>9.0} {:>+14.2}",
            p.name,
            p.default,
            v,
            (v - p.default) / p.step
        );
        if v.round() != p.default {
            values.push((p.name.clone(), Json::from(v.round())));
        }
    }
    let path = s.out.join("result.json");
    save(
        &path,
        &object([("pairs", done.into()), ("values", Json::Obj(values))]),
    )?;
    println!("\nApply with: lab apply {}", path.display());
    println!("Then confirm: lab sprt --base HEAD");
    Ok(if was_interrupted() { 130 } else { 0 })
}

// ---------------------------------------------------------------------------
// Writing values back
// ---------------------------------------------------------------------------

/// Changes the default of `group.name` in a source text that contains
/// `parameters!` tables. Returns `None` if the text does not declare it.
fn rewrite(source: &str, name: &str, value: i64) -> Option<String> {
    let (group, short) = name.split_once('.')?;
    let start = source.find(&format!("in {group:?} {{"))?;
    let end = start + source[start..].find("\n    }\n")?;
    let needle = format!(" {short} = ");
    let at = start + source[start..end].find(&needle)? + needle.len();
    let close = at + source[at..end].find(',')?;
    Some(format!("{}{value}{}", &source[..at], &source[close..]))
}

fn sources(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let path = entry.path();
        if path.is_dir() {
            sources(&path, out);
        } else if path.extension().is_some_and(|e| e == "rs") {
            out.push(path);
        }
    }
}

/// `lab apply <result.json>`
pub fn apply(mut args: Args) -> Result<i32, String> {
    let root = args
        .text("source")
        .unwrap_or_else(|| "crates/limitless/src".into());
    let files = args.positional();
    args.finish()?;
    let [file] = &files[..] else {
        return Err("name one result.json".into());
    };
    let text = std::fs::read_to_string(file).map_err(|e| format!("cannot read {file}: {e}"))?;
    let result = Json::parse(&text)?;
    let values = result
        .get("values")
        .and_then(Json::as_obj)
        .ok_or("the file contains no values")?;
    let mut paths = Vec::new();
    sources(Path::new(&root), &mut paths);
    paths.sort();
    let mut texts: Vec<(PathBuf, String, bool)> = Vec::new();
    for p in paths {
        let t =
            std::fs::read_to_string(&p).map_err(|e| format!("cannot read {}: {e}", p.display()))?;
        texts.push((p, t, false));
    }
    for (name, v) in values {
        let v = v
            .as_f64()
            .ok_or_else(|| format!("{name} is not a number"))? as i64;
        let hit = texts.iter_mut().find_map(|(_, t, changed)| {
            rewrite(t, name, v).map(|new| {
                *t = new;
                *changed = true;
            })
        });
        hit.ok_or_else(|| format!("cannot find the declaration of {name}"))?;
        println!("{name} = {v}");
    }
    for (p, t, changed) in &texts {
        if *changed {
            std::fs::write(p, t).map_err(|e| format!("cannot write {}: {e}", p.display()))?;
        }
    }
    println!(
        "{} values written. Confirm them: lab sprt --base HEAD",
        values.len()
    );
    Ok(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn proposals_are_cautious() {
        let p = |z| proposal(100, [120, 80], z, 1.0);
        assert_eq!((p(0.9), p(-0.9)), (None, None));
        assert_eq!((p(1.5), p(-1.5)), (Some(110), Some(90)));
        assert_eq!((p(3.0), p(-3.0)), (Some(120), Some(80)));
        // Small steps are not lost in rounding, and limits are respected.
        assert_eq!(proposal(3, [4, 2], 1.5, 1.0), Some(4));
        assert_eq!(proposal(3, [4, 2], -1.5, 1.0), Some(2));
        assert_eq!(proposal(0, [40, 0], -3.0, 1.0), None);
    }

    #[test]
    fn a_run_is_only_continued_as_it_began() {
        let dir = std::env::temp_dir().join(format!("lab-tuning-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let manifest = |seed: u64| object([("kind", "factor".into()), ("seed", seed.into())]);
        assert!(claim_folder(&dir, &manifest(1), true).is_err());
        claim_folder(&dir, &manifest(1), false).unwrap();
        let again = claim_folder(&dir, &manifest(1), false).unwrap_err();
        assert!(again.contains("--resume"), "{again}");
        claim_folder(&dir, &manifest(1), true).unwrap();
        let other = claim_folder(&dir, &manifest(2), true).unwrap_err();
        assert!(other.contains("seed was 1 and is 2"), "{other}");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    fn close(a: f64, b: f64) {
        assert!((a - b).abs() <= 1e-9 * b.abs().max(1.0), "{a} against {b}");
    }

    /// Follows the first steps of a run computed by an independent program.
    #[test]
    fn spsa_steps_match_the_reference() {
        let j = Json::parse(include_str!("../data/stats_vectors.json")).unwrap();
        let j = j.get("spsa").unwrap();
        let num = |j: &Json, k: &str| j.get(k).unwrap().as_f64().unwrap();
        let list = |j: &Json, k: &str| -> Vec<f64> {
            j.get(k)
                .unwrap()
                .as_arr()
                .unwrap()
                .iter()
                .map(|v| v.as_f64().unwrap())
                .collect()
        };
        let gains = Gains::new(num(j, "iterations") as u64);
        close(gains.stability, num(j, "A"));
        let ps = j.get("params").unwrap().as_arr().unwrap();
        let mut theta: Vec<f64> = ps.iter().map(|p| num(p, "start")).collect();
        for step in j.get("steps").unwrap().as_arr().unwrap() {
            let (k, y, u) = (
                num(step, "k"),
                num(step, "wins_minus_losses"),
                num(step, "u"),
            );
            let delta = list(step, "delta");
            let e = step.get("expected").unwrap();
            for (i, p) in ps.iter().enumerate() {
                let (c_end, r_end) = (num(p, "c_end"), num(p, "r_end"));
                let (c, r) = (gains.c(k, c_end), gains.r(k, c_end, r_end));
                close(c, list(e, "c_k")[i]);
                close(r, list(e, "R_k")[i]);
                if p.get("integer") == Some(&Json::Bool(true)) {
                    let q = Parameter {
                        name: String::new(),
                        default: 0.0,
                        min: num(p, "min"),
                        max: num(p, "max"),
                        step: 1.0,
                    };
                    close(
                        round_at(theta[i] + c * delta[i], u, &q) as f64,
                        list(e, "plus_values")[i],
                    );
                    close(
                        round_at(theta[i] - c * delta[i], u, &q) as f64,
                        list(e, "minus_values")[i],
                    );
                }
                theta[i] = (theta[i] + r * c * y * delta[i]).clamp(num(p, "min"), num(p, "max"));
                close(theta[i], list(e, "theta_after")[i]);
            }
        }
    }

    /// The regression must find planted effects among many null parameters.
    #[test]
    fn factor_match_recovers_known_effects() {
        let n = 30;
        let mut truth = vec![0.0; n];
        truth[3] = 0.12;
        truth[17] = -0.08;
        let mut rng = Rng::new(5);
        let mut r = Regression::new(n);
        for pair in 0..20_000 {
            let x = signs(9, pair, n);
            let mean: f64 = x.iter().zip(&truth).map(|(a, b)| a * b).sum();
            // Outcomes between -2 and 2 with the right mean.
            let mut y = 0.0;
            for _ in 0..2 {
                let u = rng.unit();
                y += if u < 0.3 + mean / 4.0 {
                    1.0
                } else if u > 0.7 + mean / 4.0 {
                    -1.0
                } else {
                    0.0
                };
            }
            r.add(&x, y);
        }
        let solution = r.solve().unwrap();
        for (i, (b, se)) in solution.iter().enumerate() {
            assert!(
                (b - truth[i]).abs() < 4.0 * se,
                "{i}: {b} ± {se}, truth {}",
                truth[i]
            );
            assert!((0.005..0.010).contains(se));
        }
        assert!(solution[3].0 / solution[3].1 > 8.0);
        assert!(Regression::new(5).solve().is_none());
    }

    /// With a single parameter, a factor match is an ordinary match between two
    /// settings and must report the same strength difference.
    #[test]
    fn units_agree_with_an_ordinary_match() {
        let mut rng = Rng::new(12);
        let mut r = Regression::new(1);
        let mut match_result = crate::stats::Penta::default();
        for pair in 0..4000 {
            let x = signs(4, pair, 1);
            let game = |rng: &mut Rng| match rng.below(10) {
                0..=3 => 1.0,
                4..=6 => 0.0,
                _ => -1.0,
            };
            // Result of the higher setting, then as seen by the first engine.
            let high = game(&mut rng) + game(&mut rng);
            match_result.add_pair((high + 2.0) as usize);
            r.add(&x, high * x[0]);
        }
        let (b, se) = r.solve().unwrap()[0];
        let (lo, nelo, hi) = match_result.nelo();
        assert!(
            (b * r.nelo_unit() - nelo).abs() < 0.02 * nelo.abs() + 0.2,
            "{} {nelo}",
            b * r.nelo_unit()
        );
        assert!((Z95 * se * r.nelo_unit() - (hi - lo) / 2.0).abs() < 0.3);
    }

    #[test]
    fn selection_by_name_and_prefix() {
        let p = |name: &str| Parameter {
            name: name.into(),
            default: 1.0,
            min: 0.0,
            max: 2.0,
            step: 1.0,
        };
        let all = vec![p("search.a"), p("search.b"), p("time.c")];
        assert_eq!(select(all.clone(), "search.*").unwrap().len(), 2);
        assert_eq!(select(all.clone(), "time.c, search.a").unwrap().len(), 2);
        assert!(select(all, "search.*,nope").is_err());
    }

    #[test]
    fn defaults_can_be_rewritten_in_the_real_source() {
        let source = include_str!("../../limitless/src/search/params.rs");
        for p in limitless::params::all()
            .filter(|p| p.name.starts_with("search.") || p.name.starts_with("time."))
        {
            let same = rewrite(source, p.name, p.default as i64)
                .unwrap_or_else(|| panic!("{} not found", p.name));
            assert_eq!(same, source, "{}", p.name);
        }
        let changed = rewrite(source, "time.horizon", 77).unwrap();
        assert!(changed.contains("horizon = 77, "));
        assert_eq!(rewrite(source, "value.pawn", 1), None);
    }
}
