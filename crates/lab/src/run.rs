//! Runs: a match or sequential test together with everything needed to repeat,
//! resume, merge or question it later.
//!
//! A run lives in a directory:
//!
//! * `manifest.json`: both engines with hashes and options, time control, book,
//!   seed, bounds. Resuming and merging refuse to mix runs that differ in any
//!   of these.
//! * `pairs.jsonl`: one line per finished pair with all moves, scores, depths,
//!   node counts and times. Lines are only ever appended.
//! * `report.txt`, `result.json`: the outcome.
//!
//! The outcome depends on nothing but the lines of the log, so it is the same
//! whether a run was interrupted or not, and on how many threads or machines the
//! pairs were played.

use crate::args::Args;
use crate::builder::{self, Binary};
use crate::clock;
use crate::engine::EngineConfig;
use crate::game::{Adjudication, GameConfig, Pair, TimeControl};
use crate::json::{Json, object};
use crate::openings::{Book, Schedule, variant_set};
use crate::pool::{Next, Pool, Task, catch_interrupts};
use crate::stats::{Model, PAIR_VARIANCE, Sprt};
use crate::tally::{Count, Judgement, Tally};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

pub const DEFAULT_BOOK: &str = "books/standard.txt";
/// Benchmark depth for telling engines apart. Deep enough to reach most of the
/// search, quick enough not to be in the way.
const SIGNATURE_DEPTH: u32 = 8;

pub const SPRT_FLAGS: &[&str] = &[
    "pin",
    "resume",
    "self-test",
    "allow-equal",
    "no-adjudication",
    "force",
];

/// Options that all kinds of matches have in common.
pub struct Common {
    pub game: GameConfig,
    pub book: Book,
    pub book_path: String,
    pub variants: Vec<&'static limitless::variants::Variant>,
    pub seed: u64,
    /// Whether somebody has asked for this seed.
    pub seed_given: bool,
    pub workers: usize,
    pub pin: bool,
}

/// Number of processor cores. Two threads that share one slow each other down,
/// so timed games must not use both.
fn physical_cores() -> usize {
    let logical = std::thread::available_parallelism().map_or(1, |n| n.get());
    let siblings = |i: usize| {
        let folder = format!("/sys/devices/system/cpu/cpu{i}/topology");
        std::fs::read_to_string(format!("{folder}/thread_siblings_list")).ok()
    };
    let cores: BTreeSet<String> = (0..).map_while(siblings).collect();
    match cores.len() {
        0 => logical, // not Linux
        n => n.min(logical),
    }
}

/// The seed for a run that nobody has given one: another one every time, because
/// a repetition with the same openings, or even the same games, is no second
/// opinion. A run that is continued keeps its seed.
pub fn default_seed(out: Option<&str>, resume: bool) -> Result<u64, String> {
    let manifest = out.map(|dir| Path::new(dir).join("manifest.json"));
    match manifest.filter(|path| resume && path.exists()) {
        Some(path) => read_json(&path)?
            .get("seed")
            .and_then(Json::as_u64)
            .ok_or_else(|| format!("{} has no seed", path.display())),
        None => Ok(clock::now()),
    }
}

impl Common {
    /// `seed` is used unless the arguments name one.
    pub fn parse(args: &mut Args, default_control: &str, seed: u64) -> Result<Common, String> {
        let control = args.text("tc").unwrap_or_else(|| default_control.into());
        let control = TimeControl::parse(&control)?;
        let base_control = match args.text("base-tc") {
            Some(t) => TimeControl::parse(&t)?,
            None => control,
        };
        let max_plies = args.or("max-plies", Adjudication::default().max_plies)?;
        let adjudication = if args.flag("no-adjudication") {
            Adjudication::none(max_plies)
        } else {
            Adjudication {
                max_plies,
                ..Adjudication::default()
            }
        };
        let given: Option<u64> = args.get("seed")?;
        let seed = given.unwrap_or(seed);
        // Larger numbers would be rounded in the manifest, and nobody could repeat
        // the run.
        if seed > 1 << 53 {
            return Err(format!(
                "--seed: {seed} is too large, use at most {}",
                1u64 << 53
            ));
        }
        let nodes_per_ms: Option<u64> = args.get("node-clock")?;
        if nodes_per_ms.is_some() && !(control.is_timed() && base_control.is_timed()) {
            return Err("--node-clock needs a time control such as 4+0.04".into());
        }
        if nodes_per_ms == Some(0) {
            return Err("--node-clock: how many nodes are a millisecond?".into());
        }
        let book_path = args.text("book").unwrap_or_else(|| DEFAULT_BOOK.into());
        let book = Book::load(&book_path)?;
        let variants = variant_set(&args.text("variants").unwrap_or_else(|| "core".into()))?;
        // Check the openings now, not in the middle of the night.
        for o in &book.openings {
            if variants.iter().any(|v| v.code == o.variant) {
                o.position()?;
            }
        }
        Ok(Common {
            game: GameConfig {
                control: [control, base_control],
                margin: Duration::from_millis(args.or("margin", 30)?),
                adjudication,
                nodes_per_ms,
            },
            book,
            book_path,
            variants,
            seed,
            seed_given: given.is_some(),
            workers: args.or("concurrency", physical_cores())?.max(1),
            pin: args.flag("pin"),
        })
    }
}

impl Common {
    /// Options that every engine gets because of how the match is played.
    pub fn engine_options(&self) -> Vec<(String, String)> {
        let clock = self.game.nodes_per_ms;
        clock
            .map(|n| ("Nodes per ms".into(), n.to_string()))
            .into_iter()
            .collect()
    }
}

/// Parses `name=value` engine options.
pub fn engine_options(list: Vec<String>) -> Result<Vec<(String, String)>, String> {
    list.into_iter()
        .map(|o| {
            o.split_once('=')
                .map(|(n, v)| (n.to_string(), v.to_string()))
                .ok_or_else(|| format!("engine option {o:?} is not of the form name=value"))
        })
        .collect()
}

fn describe_options(options: &[(String, String)]) -> Json {
    Json::Obj(
        options
            .iter()
            .map(|(n, v)| (n.clone(), v.as_str().into()))
            .collect(),
    )
}

/// The part of a manifest that must agree before results may be combined.
const IDENTITY: [&str; 10] = [
    "format",
    "engines",
    "control",
    "margin_ms",
    "adjudication",
    "seed",
    "book_hash",
    "variants",
    "test",
    "scale_to",
];

/// What matters about an entry of a manifest. An engine is its binary and its
/// options; it does not matter where it was found and what it was called.
fn essence(manifest: &Json, key: &str) -> Json {
    match manifest.get(key) {
        None => Json::Null,
        Some(Json::Arr(engines)) if key == "engines" => {
            let part = |e: &Json, k: &str| e.get(k).cloned().unwrap_or(Json::Null);
            let engine = |e| object(["role", "hash", "options"].map(|k| (k, part(e, k))));
            Json::Arr(engines.iter().map(engine).collect())
        }
        Some(value) => value.clone(),
    }
}

fn same_run(a: &Json, b: &Json) -> Result<(), String> {
    for key in IDENTITY {
        let (x, y) = (essence(a, key), essence(b, key));
        if x != y {
            let (x, y) = (x.compact(), y.compact());
            return Err(format!("{key} differs: {x} against {y}"));
        }
    }
    // The same binary searches the same tree everywhere, or something is wrong
    // with it or with a machine. Not every engine has a signature.
    let signatures = |j: &Json| -> Vec<Option<u64>> {
        let engines = j.get("engines").and_then(Json::as_arr).unwrap_or(&[]);
        let signature = |e: &Json| e.get("signature").and_then(Json::as_u64);
        engines.iter().map(signature).collect()
    };
    for (x, y) in signatures(a).into_iter().zip(signatures(b)) {
        if let (Some(x), Some(y)) = (x, y)
            && x != y
        {
            return Err(format!("signature differs: {x} against {y}"));
        }
    }
    Ok(())
}

/// The part of the schedule that a run plays: every `of`-th pair, beginning with
/// the `nth`, which is counted from 1, after leaving out the first `from` pairs.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Shard {
    nth: u64,
    of: u64,
    from: u64,
}

impl Shard {
    const WHOLE: Shard = Shard {
        nth: 1,
        of: 1,
        from: 0,
    };

    fn parse(text: &str) -> Result<Shard, String> {
        text.split_once('/')
            .and_then(|(a, b)| {
                Some(Shard {
                    nth: a.parse().ok()?,
                    of: b.parse().ok()?,
                    from: 0,
                })
            })
            .filter(|s| (1..=s.of).contains(&s.nth))
            .ok_or_else(|| format!("--shard: cannot understand {text:?}; use e.g. 1/20 to 20/20"))
    }

    /// Number of its first pair. Pairs are counted from 0.
    fn first(self) -> u64 {
        self.from + self.nth - 1
    }

    /// How many of the pairs below `end` belong to it.
    fn pairs_below(self, end: u64) -> u64 {
        end.saturating_sub(self.first()).div_ceil(self.of)
    }

    /// The number at which it goes on after its first `n` pairs.
    fn end(self, n: u64) -> u64 {
        n.saturating_mul(self.of).saturating_add(self.first())
    }

    /// How many of its first `n` pairs are not in a set.
    fn missing(self, n: u64, set: &BTreeSet<u64>) -> u64 {
        let own = |i: &&u64| (**i - self.first()).is_multiple_of(self.of);
        n - set.range(self.first()..self.end(n)).filter(own).count() as u64
    }

    /// The entries `shard` and `from` of a manifest.
    fn to_json(self) -> [(&'static str, Json); 2] {
        [
            ("shard", vec![self.nth, self.of].into()),
            ("from", self.from.into()),
        ]
    }
}

fn read_json(path: &Path) -> Result<Json, String> {
    let text = std::fs::read_to_string(path)
        .map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    Json::parse(&text).map_err(|e| format!("{}: {e}", path.display()))
}

/// Takes the log of a run apart. A damaged last line, left by a crash or a full
/// disk, is ignored; damage anywhere else is an error. Returns the pairs and the
/// length of the undamaged part.
fn parse_log(bytes: &[u8]) -> Result<(Vec<Pair>, usize), String> {
    let mut pairs = Vec::new();
    let mut good = 0;
    for (i, line) in bytes.split_inclusive(|&b| b == b'\n').enumerate() {
        let pair = std::str::from_utf8(line)
            .map_err(|e| e.to_string())
            .and_then(Json::parse)
            .and_then(|j| Pair::from_json(&j));
        match pair {
            Ok(p) => pairs.push(p),
            Err(_) if line.trim_ascii().is_empty() => {}
            Err(_) if !line.ends_with(b"\n") => break,
            Err(e) => return Err(format!("line {}: {e}", i + 1)),
        }
        good += line.len();
    }
    Ok((pairs, good))
}

/// Reads the pairs of a run.
pub fn read_pairs(dir: &Path) -> Result<Vec<Pair>, String> {
    let path = dir.join("pairs.jsonl");
    let bytes = match std::fs::read(&path) {
        Ok(b) => b,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(format!("cannot read {}: {e}", path.display())),
    };
    let (pairs, _) = parse_log(&bytes).map_err(|e| format!("{} {e}", path.display()))?;
    Ok(pairs)
}

/// Opens the log of a run to continue it, and returns what is in it already.
fn open_log(path: &Path) -> Result<(File, Vec<Pair>), String> {
    let error = |e: std::io::Error| format!("cannot open {}: {e}", path.display());
    let mut log = OpenOptions::new()
        .create(true)
        .read(true)
        .append(true)
        .open(path)
        .map_err(error)?;
    if !claim_soon(&log) {
        return Err(format!(
            "{} is in use; the run is still going on",
            path.display()
        ));
    }
    let mut bytes = Vec::new();
    log.read_to_end(&mut bytes).map_err(error)?;
    let (pairs, good) = parse_log(&bytes).map_err(|e| format!("{} {e}", path.display()))?;
    // If the last line is incomplete, the next one would be attached to it, and
    // both would be lost.
    log.set_len(good as u64).map_err(error)?;
    if good > 0 && bytes[good - 1] != b'\n' {
        log.write_all(b"\n").map_err(error)?;
    }
    Ok((log, pairs))
}

fn sprt_from_manifest(m: &Json) -> Result<Option<Sprt>, String> {
    let Some(t @ Json::Obj(_)) = m.get("test") else {
        return Ok(None);
    };
    let number = |k: &str| {
        t.get(k)
            .and_then(Json::as_f64)
            .ok_or_else(|| format!("manifest lacks test.{k}"))
    };
    let model = t
        .get("model")
        .and_then(Json::as_str)
        .and_then(Model::parse)
        .ok_or("unknown model")?;
    Sprt::new(
        model,
        number("elo0")?,
        number("elo1")?,
        number("alpha")?,
        number("beta")?,
    )
    .map(Some)
}

/// Reserves a file for this process until it is closed, which also happens when
/// the process dies. Returns false if another process was first.
pub fn claim(file: &File) -> bool {
    #[cfg(unix)]
    {
        use std::os::fd::AsRawFd;
        unsafe extern "C" {
            fn flock(fd: i32, operation: i32) -> i32;
        }
        const LOCK_EX: i32 = 2;
        const LOCK_NB: i32 = 4;
        // SAFETY: the descriptor is open, and no memory is involved.
        let failed = unsafe { flock(file.as_raw_fd(), LOCK_EX | LOCK_NB) } != 0;
        // Some file systems have no locks. Better no protection than no tests.
        !failed || std::io::Error::last_os_error().kind() != std::io::ErrorKind::WouldBlock
    }
    #[cfg(not(unix))]
    {
        let _ = file;
        true
    }
}

/// Like [`claim`], but with a little patience. While another program is being
/// started, it holds copies of everything that is open here for a moment, even of
/// a file that has been closed in the meantime.
fn claim_soon(file: &File) -> bool {
    (0..40).any(|_| {
        claim(file) || {
            std::thread::sleep(Duration::from_millis(25));
            false
        }
    })
}

/// Keeps two timed matches from disturbing each other on one machine.
pub struct MachineLock(File);

impl MachineLock {
    pub fn acquire() -> Result<MachineLock, String> {
        let path = std::env::temp_dir().join("limitless-lab.lock");
        let error = |e: std::io::Error| format!("cannot use {}: {e}", path.display());
        let mut file = OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .truncate(false)
            .open(&path)
            .map_err(error)?;
        if !claim_soon(&file) {
            let mut pid = String::new();
            let _ = file.read_to_string(&mut pid);
            return Err(format!(
                "another timed match is running (process {pid}); two at once would distort each other. Use --force to ignore this."
            ));
        }
        // The content is only for the message above.
        file.set_len(0)
            .and_then(|()| write!(file, "{}", std::process::id()))
            .map_err(error)?;
        Ok(MachineLock(file))
    }
}

impl Drop for MachineLock {
    fn drop(&mut self) {
        let _ = self.0.set_len(0);
    }
}

fn load_average() -> Option<f64> {
    std::fs::read_to_string("/proc/loadavg")
        .ok()?
        .split(' ')
        .next()?
        .parse()
        .ok()
}

fn cpu_name() -> String {
    std::fs::read_to_string("/proc/cpuinfo")
        .ok()
        .and_then(|t| {
            t.lines()
                .find(|l| l.starts_with("model name"))
                .and_then(|l| l.split(':').nth(1))
                .map(|s| s.trim().to_string())
        })
        .unwrap_or_else(|| "unknown".into())
}

/// `lab sprt` and `lab match`.
pub fn sprt(mut args: Args, sequential: bool) -> Result<i32, String> {
    let resume = args.flag("resume");
    let out = args.text("out");
    let seed = default_seed(out.as_deref(), resume)?;
    let mut common = Common::parse(&mut args, "4+0.04", seed)?;
    let test = if sequential {
        let bounds = args.text("bounds").unwrap_or_else(|| "0,10".into());
        let (e0, e1) = bounds
            .trim_matches(['[', ']'])
            .split_once(',')
            .and_then(|(a, b)| Some((a.trim().parse().ok()?, b.trim().parse().ok()?)))
            .ok_or_else(|| format!("--bounds: cannot understand {bounds:?}; try 0,10"))?;
        let model = args.text("model").unwrap_or_else(|| "normalized".into());
        let model = Model::parse(&model)
            .ok_or_else(|| format!("unknown model {model:?}; use normalized or logistic"))?;
        Some(Sprt::new(
            model,
            e0,
            e1,
            args.or("alpha", 0.05)?,
            args.or("beta", 0.05)?,
        )?)
    } else {
        None
    };
    let max_games: Option<u64> = args.get("max-games")?;
    if !sequential && max_games.is_none() {
        return Err("a match needs --max-games".into());
    }
    let (self_test, allow_equal, force) = (
        args.flag("self-test"),
        args.flag("allow-equal"),
        args.flag("force"),
    );
    let base_spec = args.required("base")?;
    let new_spec = args.text("new").unwrap_or_else(|| "worktree".into());
    let shared = engine_options(args.all("option"))?;
    let mut options = [args.all("new-option"), args.all("base-option")].map(engine_options);
    let scale_to: Option<u64> = args.get("scale-to-nps")?;
    let shard = Shard {
        from: args.or("from", 0)?,
        ..args
            .text("shard")
            .map_or(Ok(Shard::WHOLE), |t| Shard::parse(&t))?
    };
    // Whoever plays only some of the pairs does not know when the test is over.
    // Stopping at results of its own would leave gaps in the schedule, and just
    // where these were extreme.
    let part = shard != Shard::WHOLE;
    if part && max_games.is_none() {
        return Err("a part of a test needs --max-games; `lab merge` finds the verdict".into());
    }
    if part && !common.seed_given && !resume {
        return Err("a part of a test needs --seed, the same for all parts".into());
    }
    let own_test = test.filter(|_| !part);
    let name = args.text("name").unwrap_or_else(|| "test".into());
    let ledger = args.text("ledger");
    args.finish()?;
    if resume && out.is_none() {
        return Err("--resume needs --out, the folder of the run to be continued".into());
    }

    // Building engines and measuring their speed disturbs the timed games of
    // others as much as playing does.
    let timed = common.game.is_timed();
    let _lock = match (timed, force) {
        (true, false) => Some(MachineLock::acquire()?),
        _ => None,
    };

    // Engines.
    let binaries: [Binary; 2] = [
        builder::resolve(&new_spec, "")?,
        builder::resolve(&base_spec, "")?,
    ];
    let hashes = [
        builder::file_hash(Path::new(&binaries[0].path))?,
        builder::file_hash(Path::new(&binaries[1].path))?,
    ];
    let mut configs = Vec::new();
    for (i, role) in ["new", "base"].into_iter().enumerate() {
        let mut o = shared.clone();
        o.extend(std::mem::replace(&mut options[i], Ok(Vec::new()))?);
        o.extend(common.engine_options());
        configs.push(EngineConfig {
            name: role.into(),
            path: binaries[i].path.clone(),
            options: o,
        });
    }
    let engines: [EngineConfig; 2] = configs.try_into().expect("two engines");
    let same_setup = engines[0].options == engines[1].options
        && common.game.control[0] == common.game.control[1];
    if hashes[0] == hashes[1] && same_setup && !self_test {
        return Err("both engines are the same binary with the same options; use --self-test if that is intended".into());
    }
    let signatures = [0, 1].map(|i| builder::signature(&engines[i].path, SIGNATURE_DEPTH));
    if let ([Some(a), Some(b)], true, false) = (&signatures, same_setup, self_test || allow_equal) {
        if a.total == b.total {
            return Err(format!(
                "both engines search the same tree to depth {SIGNATURE_DEPTH} (bench {}), so there is probably nothing \
                 to test.\nFor a pure speedup compare the speed instead. If the change is about time \
                 management\nor about greater depths, use --allow-equal",
                a.total
            ));
        }
        // The engines need not know the same variants.
        let changed: Vec<&str> = a
            .variants
            .iter()
            .filter(|v| !b.variants.contains(v))
            .map(|(code, _)| code.as_str())
            .collect();
        if changed.len() < a.variants.len() {
            println!(
                "To depth {SIGNATURE_DEPTH} the change affects only: {}",
                changed.join(", ")
            );
        }
    }
    let mut scale = 1.0;
    if scale_to.is_some() && !timed {
        return Err("--scale-to-nps is for games that are played by the clock".into());
    }
    if let Some(reference) = scale_to {
        let nps = signatures[1]
            .as_ref()
            .map(|s| s.nps)
            .filter(|&nps| nps > 0)
            .ok_or("the base engine has no benchmark to scale by")?;
        scale = reference as f64 / nps as f64;
        common.game.control = common.game.control.map(|c| c.scaled(scale));
    }

    // The run directory.
    let started = clock::now();
    let dir = PathBuf::from(out.unwrap_or_else(|| {
        // The name may contain anything, but the folder will be typed in a shell.
        let plain = |c: char| c.is_ascii_alphanumeric() || "._-".contains(c);
        let folder = name.replace(|c| !plain(c), "-");
        format!("runs/{}-{folder}", clock::stamp(started))
    }));
    let requested: Vec<String> = common
        .game
        .control
        .iter()
        .map(|c| c.scaled(1.0 / scale).to_string())
        .collect();
    let engine_json = |i: usize| {
        object([
            ("role", engines[i].name.as_str().into()),
            ("label", binaries[i].label.as_str().into()),
            ("hash", format!("{:016x}", hashes[i]).into()),
            (
                "signature",
                signatures[i]
                    .as_ref()
                    .map_or(Json::Null, |s| s.total.into()),
            ),
            ("options", describe_options(&engines[i].options)),
        ])
    };
    let [shard_entry, from_entry] = shard.to_json();
    let manifest = object([
        ("format", 1u64.into()),
        ("name", name.as_str().into()),
        ("created", clock::iso(started).into()),
        ("engines", Json::Arr(vec![engine_json(0), engine_json(1)])),
        ("control", requested.into()),
        ("scale_to", scale_to.map_or(Json::Null, Json::from)),
        ("scale", scale.into()),
        ("margin_ms", (common.game.margin.as_millis() as u64).into()),
        ("adjudication", common.game.adjudication.describe().into()),
        ("seed", common.seed.into()),
        ("book", common.book_path.as_str().into()),
        ("book_hash", format!("{:016x}", common.book.hash).into()),
        (
            "variants",
            common
                .variants
                .iter()
                .map(|v| v.code)
                .collect::<Vec<_>>()
                .into(),
        ),
        (
            "test",
            test.map_or(Json::Null, |t| {
                object([
                    ("model", t.model.name().into()),
                    ("elo0", t.elo0.into()),
                    ("elo1", t.elo1.into()),
                    ("alpha", t.alpha.into()),
                    ("beta", t.beta.into()),
                ])
            }),
        ),
        shard_entry,
        from_entry,
        (
            "nps",
            signatures[1].as_ref().map_or(Json::Null, |s| s.nps.into()),
        ),
        ("cpu", cpu_name().into()),
        ("concurrency", common.workers.into()),
    ]);
    let schedule = Schedule::new(&common.book, &common.variants, common.seed)?;
    let budget = max_games.map_or(u64::MAX, |g| g.div_ceil(2));
    // Without a clock engines play the same game again when they get the same
    // opening again. That would count one observation several times.
    let supply = match timed {
        true => u64::MAX,
        false => shard.pairs_below(schedule.distinct_pairs()),
    };
    if own_test.is_none() && budget > supply {
        return Err(format!(
            "the book has only {supply} different pairs for this. Without a clock a repeated opening gives\n\
             the same games again, so use at most --max-games {}, a clock, or a larger book",
            2 * supply
        ));
    }
    let wanted = budget.min(supply);

    let manifest_path = dir.join("manifest.json");
    let log_path = dir.join("pairs.jsonl");
    let resuming = manifest_path.exists();
    if resuming {
        if !resume {
            return Err(format!(
                "{} already exists; use --resume to continue it",
                dir.display()
            ));
        }
        let old = read_json(&manifest_path)?;
        same_run(&old, &manifest).map_err(|e| format!("cannot resume {}: {e}", dir.display()))?;
        for (key, value) in shard.to_json() {
            if old.get(key) != Some(&value) {
                return Err("cannot resume with a different part of the schedule".into());
            }
        }
    } else {
        if log_path.exists() {
            return Err(format!(
                "{} is there, but the manifest that belongs to it is not",
                log_path.display()
            ));
        }
        std::fs::create_dir_all(&dir)
            .map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
        // Fails if another process has chosen the same folder at the same moment,
        // which would leave the games of one run with the manifest of the other.
        File::create_new(&manifest_path)
            .and_then(|mut f| f.write_all(manifest.pretty().as_bytes()))
            .map_err(|e| format!("cannot create {}: {e}", manifest_path.display()))?;
    }
    let (mut log, pairs) = open_log(&log_path)?;
    let mut count = Count::new(own_test, shard.first(), shard.of);
    let mut finished: BTreeSet<u64> = BTreeSet::new();
    for p in pairs {
        if finished.insert(p.index) {
            count.add(p);
        }
    }
    if resuming {
        println!("Resuming after {} pairs.", finished.len());
    }

    // The plan, before spending any time on it.
    println!(
        "{name}: {} against {}",
        binaries[0].label, binaries[1].label
    );
    let [new, base] = common.game.control;
    let mut control = if new == base {
        new.to_string()
    } else {
        format!("{new} against {base}")
    };
    if let Some(n) = common.game.nodes_per_ms {
        control += &format!(" with {n} nodes for a millisecond");
    }
    println!(
        "{control} on {} threads, {} variants, book {} ({} distinct pairs), seed {}",
        common.workers,
        common.variants.len(),
        common.book_path,
        schedule.distinct_pairs(),
        common.seed
    );
    if let Some(t) = &test {
        println!(
            "SPRT {} [{}, {}], error rates {} and {}; about {:.0} games if the truth is at a bound, {:.0} half way",
            t.model.unit(),
            t.elo0,
            t.elo1,
            t.alpha,
            t.beta,
            t.expected_games(t.elo0, PAIR_VARIANCE),
            t.expected_games(0.5 * (t.elo0 + t.elo1), PAIR_VARIANCE)
        );
    }
    let distinct = schedule.distinct_pairs();
    let likely = test.map_or(0.0, |t| t.expected_games(t.elo0, PAIR_VARIANCE) / 2.0);
    let planned = max_games.map_or(likely as u64, |g| g / 2);
    if timed && planned > distinct {
        println!(
            "Openings repeat after {distinct} pairs, and the later ones tell less than the test\n\
             assumes. Consider a larger book."
        );
    }
    if budget > supply {
        println!(
            "The run ends after {} games at the latest, when all openings of the book have been used:\n\
             without a clock, repeating an opening would only repeat the games.",
            2 * supply
        );
    }
    if part {
        println!(
            "This is a part of the whole: pairs {}, {} and so on.",
            shard.first(),
            shard.first() + shard.of
        );
    }
    println!("Writing to {}\n", dir.display());
    if timed && load_average().is_some_and(|l| l > 1.5) {
        println!(
            "Warning: the machine is busy (load {:.1}); timed games will suffer.\n",
            load_average().unwrap_or(0.0)
        );
    }

    // A run consists of the first `wanted` pairs. The log may contain later ones,
    // too, if it was meant to be longer once.
    let end = shard.end(wanted);
    let mut left = shard.missing(wanted, &finished);
    let mut index = shard.first();
    let next = || -> Option<Task> {
        while finished.contains(&index) {
            index += shard.of;
        }
        if index >= end {
            return None;
        }
        let (opening, first_white) = schedule.pair(index);
        let task = Task {
            index,
            opening: common.book.openings[opening].clone(),
            first_white,
            options: Default::default(),
        };
        index += shard.of;
        Some(task)
    };
    let pool = Pool {
        engines: &engines,
        game: &common.game,
        workers: common.workers,
        pin: common.pin,
    };
    let begin = Instant::now();
    let mut shown = Instant::now();
    let mut played = 0;
    let mut write_error = None;
    catch_interrupts();
    if !count.is_over() {
        pool.run(next, |pair| {
            if let Err(e) = append(&mut log, &pair) {
                write_error = Some(e);
                return Next::Abort;
            }
            left -= 1;
            played += 1;
            let before = count.is_over();
            count.add(pair);
            let over = count.is_over();
            if shown.elapsed() > Duration::from_secs(10) || over && !before {
                shown = Instant::now();
                let rate = 2.0 * played as f64 / begin.elapsed().as_secs_f64();
                println!("{}  {rate:.1} games/s", count.tally.line(own_test.as_ref()));
            }
            // What is still going on comes later in the schedule than the pair
            // that has decided the test, so it is of no interest.
            if over { Next::Abort } else { Next::Continue }
        });
    }
    if let Some(e) = write_error {
        return Err(e);
    }
    let tally = &count.tally;
    let judgement = if left > 0 && !count.is_over() {
        Judgement::Interrupted
    } else {
        count.judgement()
    };
    // First of all save it: printing fails if nobody reads the output any more.
    save_result(&dir, tally, own_test.as_ref(), &judgement)?;
    println!("\n{}", tally.report(own_test.as_ref()));
    println!("{}", judgement.explain(own_test.as_ref()));
    if judgement == Judgement::Interrupted {
        println!("Add this to the command: --resume --out {}", dir.display());
    } else if part && judgement == Judgement::Complete {
        println!("Combine it with the other parts by `lab merge`.");
    }
    if let Some(path) = ledger.filter(|_| judgement != Judgement::Interrupted) {
        append_ledger(&path, &manifest, tally, own_test.as_ref(), &judgement)?;
    }
    Ok(judgement.exit_code())
}

fn append(log: &mut File, pair: &Pair) -> Result<(), String> {
    let mut line = pair.to_json().compact();
    line.push('\n');
    let before = log.metadata().map(|m| m.len());
    log.write_all(line.as_bytes()).map_err(|e| {
        // The disk may be full in the middle of the line. If the next pair still
        // fits, it must not be attached to the rest of this one.
        if let Ok(length) = before {
            let _ = log.set_len(length);
        }
        format!("cannot write the game log: {e}")
    })
}

fn save_result(
    dir: &Path,
    tally: &Tally,
    test: Option<&Sprt>,
    judgement: &Judgement,
) -> Result<(), String> {
    let mut result = tally.to_json(test);
    if let Json::Obj(fields) = &mut result {
        fields.insert(0, ("verdict".into(), judgement.name().into()));
    }
    let error = |e: std::io::Error| format!("cannot write the result: {e}");
    std::fs::write(dir.join("result.json"), result.pretty()).map_err(error)?;
    let report = format!("{}\n{}\n", tally.report(test), judgement.explain(test));
    std::fs::write(dir.join("report.txt"), report).map_err(error)
}

/// Adds one line to the record of all tests, successful or not. A result that is
/// in it already is not recorded again, because a run that is continued or merged
/// once more is not another test.
fn append_ledger(
    path: &str,
    manifest: &Json,
    tally: &Tally,
    test: Option<&Sprt>,
    judgement: &Judgement,
) -> Result<(), String> {
    let engine = |i: usize| {
        manifest
            .get("engines")
            .and_then(Json::as_arr)
            .and_then(|e| e[i].get("label"))
            .cloned()
            .unwrap_or(Json::Null)
    };
    let field = |k: &str| manifest.get(k).cloned().unwrap_or(Json::Null);
    let p = &tally.total.penta;
    let half = |(lo, _, hi): (f64, f64, f64)| (hi - lo) / 2.0;
    let round = |v: f64| Json::from((v * 100.0).round() / 100.0);
    let line = object([
        ("date", clock::iso(clock::now()).into()),
        ("name", field("name")),
        ("verdict", judgement.name().into()),
        ("new", engine(0)),
        ("base", engine(1)),
        ("control", field("control")),
        ("test", field("test")),
        ("games", tally.total.games().into()),
        ("pairs", p.0.to_vec().into()),
        ("elo", round(p.elo().1)),
        ("elo_error", round(half(p.elo()))),
        ("nelo", round(p.nelo().1)),
        ("llr", test.map_or(Json::Null, |t| round(t.llr(p)))),
        ("variants", field("variants")),
        ("seed", field("seed")),
        ("book_hash", field("book_hash")),
    ]);
    let same = |old: &str| match (Json::parse(old), &line) {
        // All but the date.
        (Ok(Json::Obj(a)), Json::Obj(b)) => a.get(1..) == b.get(1..),
        _ => false,
    };
    if std::fs::read_to_string(path).is_ok_and(|text| text.lines().any(same)) {
        println!("This result is in {path} already.");
        return Ok(());
    }
    let mut file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .map_err(|e| format!("cannot open ledger {path}: {e}"))?;
    writeln!(file, "{}", line.compact()).map_err(|e| format!("cannot write ledger {path}: {e}"))
}

/// Combines the shards of one test.
pub fn merge(mut args: Args) -> Result<i32, String> {
    let out = args.text("out");
    let ledger = args.text("ledger");
    let dirs = args.positional();
    args.finish()?;
    let mut runs = Vec::new();
    for dir in dirs {
        let manifest = read_json(&Path::new(&dir).join("manifest.json"))?;
        let shard: Vec<u64> = manifest
            .get("shard")
            .and_then(Json::as_arr)
            .map_or(Vec::new(), |s| s.iter().filter_map(Json::as_u64).collect());
        runs.push((shard, dir, manifest));
    }
    // It must not matter in which order the runs are named.
    runs.sort_by(|a, b| (&a.0, &a.1).cmp(&(&b.0, &b.1)));
    let mut manifest = match runs.first() {
        Some((_, _, m)) => m.clone(),
        None => return Err("merge needs the directories of the runs".into()),
    };
    let mut pairs: BTreeMap<u64, Pair> = BTreeMap::new();
    let mut origin: BTreeMap<u64, &str> = BTreeMap::new();
    let mut defect = None;
    for (_, dir, m) in &runs {
        same_run(&manifest, m).map_err(|e| format!("{dir} is a different test: {e}"))?;
        let mut found = read_pairs(Path::new(dir))?;
        found.sort_by_key(|p| p.index);
        println!(
            "{dir}: {} pairs, {}",
            found.len(),
            m.get("cpu").and_then(Json::as_str).unwrap_or("?")
        );
        // A machine that was too busy for its games spoils the test, even if this
        // does not show among the games of all the others.
        let mut own = Count::new(None, 0, 1);
        for p in &found {
            own.add(p.clone());
        }
        if let Some(why) = own.tally.defect() {
            defect.get_or_insert(format!("in {dir}, {why}"));
        }
        for p in found {
            // Choosing between two results of one pair would mean choosing the
            // outcome.
            if let Some(other) = origin.insert(p.index, dir) {
                return Err(format!(
                    "pair {} is in {other} and again in {dir}; no pair may count twice",
                    p.index
                ));
            }
            pairs.insert(p.index, p);
        }
    }
    let end = pairs.last_key_value().map_or(0, |(i, _)| i + 1);
    let missing = end - pairs.len() as u64;
    if missing > 0 {
        println!("{missing} of the first {end} pairs are missing.");
    }
    let test = sprt_from_manifest(&manifest)?;
    let mut count = Count::new(test, 0, 1);
    let mut log = String::new();
    for p in pairs.into_values() {
        log.push_str(&p.to_json().compact());
        log.push('\n');
        count.add(p);
    }
    count.close();
    let (tally, mut judgement) = (&count.tally, count.judgement());
    if let (Some(why), false) = (defect, matches!(judgement, Judgement::Void(_))) {
        judgement = Judgement::Void(why);
    }
    println!(
        "\n{}\n{}",
        tally.report(test.as_ref()),
        judgement.explain(test.as_ref())
    );
    // Together they are the whole run, which can be continued as such.
    if let Json::Obj(fields) = &mut manifest {
        let whole = Shard::WHOLE.to_json();
        for (key, value) in fields {
            if let Some((_, w)) = whole.iter().find(|(k, _)| k == key) {
                *value = w.clone();
            }
        }
    }
    if let Some(out) = out {
        let dir = Path::new(&out);
        if dir.join("manifest.json").exists() || dir.join("pairs.jsonl").exists() {
            return Err(format!("{out} already contains a run"));
        }
        let error = |e: std::io::Error| format!("cannot write {out}: {e}");
        std::fs::create_dir_all(dir).map_err(error)?;
        std::fs::write(dir.join("manifest.json"), manifest.pretty()).map_err(error)?;
        std::fs::write(dir.join("pairs.jsonl"), log).map_err(error)?;
        save_result(dir, tally, test.as_ref(), &judgement)?;
    }
    if let Some(path) = ledger {
        append_ledger(&path, &manifest, tally, test.as_ref(), &judgement)?;
    }
    Ok(judgement.exit_code())
}

/// A text as the value of an ICN tag, which has no way to write a quotation
/// mark and must be neither empty nor very long.
fn tag_value(text: &str) -> String {
    let text = text.replace('"', "'").replace(char::is_control, " ");
    match text.trim() {
        "" => "?".into(),
        t => t.chars().take(200).collect(),
    }
}

/// Writes games in the format of infinitechess.org's game validator.
pub fn export(mut args: Args) -> Result<i32, String> {
    let out = args.required("out")?;
    let dirs = args.positional();
    args.finish()?;
    let mut games = Vec::new();
    for dir in &dirs {
        let manifest = read_json(&Path::new(dir).join("manifest.json"))?;
        let field = |k: &str| {
            manifest
                .get(k)
                .and_then(Json::as_str)
                .unwrap_or("?")
                .to_string()
        };
        let created = field("created");
        let (date, time) = created.split_once('T').unwrap_or((&created, "00:00:00Z"));
        let (date, time) = (
            date.replace('-', "."),
            time.trim_end_matches('Z').to_string(),
        );
        for pair in read_pairs(Path::new(dir))? {
            let variant =
                limitless::variants::find(pair.opening.variant).ok_or("unknown variant")?;
            for g in &pair.games {
                if g.fault.is_some() {
                    continue; // the validator has no notion of these
                }
                let player = |e: usize| ["Limitless new", "Limitless base"][e];
                let mut text = format!(
                    "[Event \"{}\"] [Variant \"{}\"] [Round \"{}\"] [UTCDate \"{date}\"] [UTCTime \"{time}\"] \
                     [White \"{}\"] [Black \"{}\"] [Result \"{}\"] [Termination \"{}\"] {} ",
                    tag_value(&field("name")),
                    variant.name,
                    pair.index + 1,
                    player(g.white),
                    player(1 - g.white),
                    g.result(),
                    g.reason,
                    variant.icn
                );
                let mut moves: Vec<String> = pair.opening.moves.clone();
                for p in &g.plies {
                    let eval = p.cp.map_or(String::new(), |v| {
                        format!("[%eval {:+.2}] ", v as f64 / 100.0)
                    });
                    moves.push(format!(
                        "{}{{{eval}depth {}, {} ms}}",
                        p.text, p.depth, p.ms
                    ));
                }
                text.push_str(&moves.join("|"));
                games.push(Json::Str(text));
            }
        }
    }
    let n = games.len();
    std::fs::write(&out, Json::Arr(games).pretty())
        .map_err(|e| format!("cannot write {out}: {e}"))?;
    println!("{n} games written to {out}");
    Ok(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shards_are_counted_from_one() {
        let shard = |text: &str| Shard::parse(text).unwrap();
        assert_eq!(shard("1/1"), Shard::WHOLE);
        assert_eq!((shard("3/20").first(), shard("20/20").first()), (2, 19));
        for bad in ["0/3", "4/3", "3", "a/b", "1/0", "", "1/3/5"] {
            assert!(Shard::parse(bad).is_err(), "{bad}");
        }
        for end in 0..30 {
            for from in 0..5 {
                let parts = (1..=4).map(|nth| Shard { nth, of: 4, from }.pairs_below(end));
                assert_eq!(parts.sum::<u64>(), end.saturating_sub(from));
            }
        }
        assert_eq!(shard("2/3").pairs_below(5), 2);
        // 5, 8, 11, 14, 17 and so on.
        let part = Shard {
            from: 4,
            ..shard("2/3")
        };
        let finished = BTreeSet::from([4, 5, 9, 14, 17, 20]);
        let missing = [0, 1, 2, 3, 4, 5, 6].map(|n| part.missing(n, &finished));
        assert_eq!(missing, [0, 0, 1, 2, 2, 2, 2]);
        assert_eq!((part.end(0), part.end(4)), (5, 17));
        assert_eq!(part.missing(u64::MAX, &finished), u64::MAX - 4);
    }

    const PAIR: &str = r#"{"pair":0,"variant":"Chess","opening":"1,2>1,3","games":[{"white":0,"result":"1-0","reason":"Zürich \"rules\"","moves":"","cp":[],"depth":[],"nodes":[],"ms":[]}]}"#;

    #[test]
    fn a_log_may_be_cut_anywhere() {
        let line = format!("{PAIR}\n");
        let whole = line.repeat(3).into_bytes();
        for cut in 0..=whole.len() {
            let (pairs, good) = parse_log(&whole[..cut]).unwrap();
            // A line without its line break is complete all the same.
            assert_eq!(pairs.len(), (cut + 1) / line.len(), "{cut}");
            let rest = cut - good;
            assert!(rest < line.len() - 1 && (good + 1) % line.len() <= 1);
        }
        // Damage elsewhere is not overlooked, wherever it comes from.
        for damage in ["{\"pair\":0,\"var", "\u{0}\u{0}"] {
            let text = format!("{line}{damage}\n{line}");
            assert!(parse_log(text.as_bytes()).unwrap_err().contains("line 2"));
            let (pairs, good) = parse_log(format!("{line}{damage}").as_bytes()).unwrap();
            assert_eq!((pairs.len(), good), (1, line.len()));
        }
        assert!(parse_log(b"\xff\n").is_err());
    }

    #[test]
    fn a_log_is_mended_before_it_is_continued() {
        let line = format!("{PAIR}\n");
        for (n, (before, after, count)) in [
            (String::new(), String::new(), 0),
            (format!("{line}{line}"), format!("{line}{line}"), 2),
            (format!("{line}{PAIR}"), format!("{line}{line}"), 2),
            (format!("{line}{}", &PAIR[..40]), line.clone(), 1),
        ]
        .into_iter()
        .enumerate()
        {
            // A new file every time: the reservation can outlast the one who made it
            // by a moment, if another test starts a process just then.
            let name = format!("lab-log-{}-{n}.jsonl", std::process::id());
            let path = std::env::temp_dir().join(name);
            std::fs::write(&path, before).unwrap();
            let (mut log, pairs) = open_log(&path).unwrap();
            assert_eq!(pairs.len(), count);
            assert!(open_log(&path).unwrap_err().contains("in use"));
            log.write_all(line.as_bytes()).unwrap();
            drop(log);
            let text = std::fs::read_to_string(&path).unwrap();
            assert_eq!(text, format!("{after}{line}"));
            std::fs::remove_file(&path).unwrap();
        }
    }

    #[test]
    fn tags_hold_any_text() {
        assert_eq!(tag_value("plain"), "plain");
        assert_eq!(tag_value("a \"quoted\"\nname"), "a 'quoted' name");
        assert_eq!(tag_value(" \t"), "?");
        assert_eq!(tag_value(&"ä".repeat(500)).chars().count(), 200);
    }
}
