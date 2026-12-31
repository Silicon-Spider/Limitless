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

use crate::args::Args;
use crate::builder::{self, Binary};
use crate::clock;
use crate::engine::EngineConfig;
use crate::game::{Adjudication, GameConfig, Pair, TimeControl};
use crate::json::{Json, object};
use crate::openings::{Book, Schedule, variant_set};
use crate::pool::{Next, Pool, Task, catch_interrupts, was_interrupted};
use crate::stats::{Model, Sprt, Verdict};
use crate::tally::{Judgement, Tally};
use std::collections::BTreeSet;
use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

pub const DEFAULT_BOOK: &str = "books/standard.txt";
/// Benchmark depth for telling engines apart. Deep enough to reach most of the
/// search, quick enough not to be in the way.
const SIGNATURE_DEPTH: u32 = 5;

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
    pub workers: usize,
    pub pin: bool,
}

impl Common {
    pub fn parse(args: &mut Args, default_control: &str) -> Result<Common, String> {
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
        let cores = std::thread::available_parallelism().map_or(1, |n| n.get());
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
            },
            book,
            book_path,
            variants,
            seed: args.or("seed", 1)?,
            workers: args.or("concurrency", cores)?.max(1),
            pin: args.flag("pin"),
        })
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

fn same_run(a: &Json, b: &Json) -> Result<(), String> {
    for key in IDENTITY {
        if a.get(key) != b.get(key) {
            let show = |j: &Json| j.get(key).map_or("nothing".into(), Json::compact);
            return Err(format!("{key} differs: {} against {}", show(a), show(b)));
        }
    }
    Ok(())
}

fn read_json(path: &Path) -> Result<Json, String> {
    let text = std::fs::read_to_string(path)
        .map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    Json::parse(&text).map_err(|e| format!("{}: {e}", path.display()))
}

/// Reads the pairs of a run. A damaged last line, left by a crash or a full
/// disk, is ignored; damage anywhere else is an error.
pub fn read_pairs(dir: &Path) -> Result<Vec<Pair>, String> {
    let path = dir.join("pairs.jsonl");
    let text = match std::fs::read_to_string(&path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(format!("cannot read {}: {e}", path.display())),
    };
    let lines: Vec<&str> = text.lines().filter(|l| !l.is_empty()).collect();
    let mut pairs = Vec::new();
    for (i, line) in lines.iter().enumerate() {
        match Json::parse(line).and_then(|j| Pair::from_json(&j)) {
            Ok(p) => pairs.push(p),
            Err(_) if i + 1 == lines.len() && !text.ends_with('\n') => {}
            Err(e) => return Err(format!("{} line {}: {e}", path.display(), i + 1)),
        }
    }
    Ok(pairs)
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

/// Keeps two timed matches from disturbing each other on one machine.
struct MachineLock(PathBuf);

impl MachineLock {
    fn acquire() -> Result<MachineLock, String> {
        let path = std::env::temp_dir().join("limitless-lab.lock");
        if let Ok(text) = std::fs::read_to_string(&path) {
            let pid = text.trim();
            if !pid.is_empty() && Path::new("/proc").join(pid).exists() {
                return Err(format!(
                    "another timed match is running (process {pid}); two at once would distort each other. Use --force to ignore this."
                ));
            }
        }
        std::fs::write(&path, std::process::id().to_string())
            .map_err(|e| format!("cannot create {}: {e}", path.display()))?;
        Ok(MachineLock(path))
    }
}

impl Drop for MachineLock {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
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
    let mut common = Common::parse(&mut args, "4+0.04")?;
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
    let resume = args.flag("resume");
    let base_spec = args.required("base")?;
    let new_spec = args.text("new").unwrap_or_else(|| "worktree".into());
    let shared = engine_options(args.all("option"))?;
    let mut options = [args.all("new-option"), args.all("base-option")].map(engine_options);
    let scale_to: Option<u64> = args.get("scale-to-nps")?;
    let (shard, shards) = match args.text("shard") {
        None => (0, 1),
        Some(t) => t
            .split_once('/')
            .and_then(|(a, b)| Some((a.parse::<u64>().ok()?, b.parse::<u64>().ok()?)))
            .filter(|(a, b)| a < b)
            .ok_or_else(|| format!("--shard: cannot understand {t:?}; use e.g. 0/20 to 19/20"))?,
    };
    let name = args.text("name").unwrap_or_else(|| "test".into());
    let out = args.text("out");
    let ledger = args.text("ledger");
    args.finish()?;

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
                "both engines search exactly the same tree (bench {}); there is nothing to test.\n\
                 For a pure speedup compare the speed instead, or use --allow-equal",
                a.total
            ));
        }
        let changed: Vec<&str> = a
            .variants
            .iter()
            .zip(&b.variants)
            .filter(|(x, y)| x.1 != y.1)
            .map(|(x, _)| x.0.as_str())
            .collect();
        if changed.len() < a.variants.len() {
            println!("The change affects only: {}", changed.join(", "));
        }
    }
    let mut scale = 1.0;
    if let Some(reference) = scale_to {
        let nps = signatures[1]
            .as_ref()
            .ok_or("the base engine has no benchmark to scale by")?
            .nps;
        scale = reference as f64 / nps as f64;
        common.game.control = common.game.control.map(|c| c.scaled(scale));
    }

    // The run directory.
    let started = clock::now();
    let dir =
        PathBuf::from(out.unwrap_or_else(|| format!("runs/{}-{name}", clock::stamp(started))));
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
        ("shard", vec![shard, shards].into()),
        (
            "nps",
            signatures[1].as_ref().map_or(Json::Null, |s| s.nps.into()),
        ),
        ("cpu", cpu_name().into()),
        ("concurrency", common.workers.into()),
    ]);
    let manifest_path = dir.join("manifest.json");
    let mut tally = Tally::default();
    let mut finished: BTreeSet<u64> = BTreeSet::new();
    if manifest_path.exists() {
        if !resume {
            return Err(format!(
                "{} already exists; use --resume to continue it",
                dir.display()
            ));
        }
        let old = read_json(&manifest_path)?;
        same_run(&old, &manifest).map_err(|e| format!("cannot resume {}: {e}", dir.display()))?;
        if old.get("shard") != manifest.get("shard") {
            return Err("cannot resume with a different shard".into());
        }
        for p in read_pairs(&dir)? {
            if finished.insert(p.index) {
                tally.add(&p);
            }
        }
        println!("Resuming after {} pairs.", finished.len());
    } else {
        std::fs::create_dir_all(&dir)
            .map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
        std::fs::write(&manifest_path, manifest.pretty())
            .map_err(|e| format!("cannot write manifest: {e}"))?;
    }

    // The plan, before spending any time on it.
    let schedule = Schedule::new(&common.book, &common.variants, common.seed)?;
    println!(
        "{name}: {} against {}",
        binaries[0].label, binaries[1].label
    );
    println!(
        "{} on {} threads, {} variants, book {} ({} distinct pairs), seed {}",
        common.game.control[0],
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
            // A pair's average score varies by about 0.045 in typical matches.
            t.expected_games(t.elo0, 0.045),
            t.expected_games(0.5 * (t.elo0 + t.elo1), 0.045)
        );
    }
    println!("Writing to {}\n", dir.display());

    let timed = common.game.control.iter().any(|c| c.is_timed());
    let _lock = match (timed, force) {
        (true, false) => Some(MachineLock::acquire()?),
        _ => None,
    };
    if timed && load_average().is_some_and(|l| l > 1.5) {
        println!(
            "Warning: the machine is busy (load {:.1}); timed games will suffer.\n",
            load_average().unwrap_or(0.0)
        );
    }

    let mut log = OpenOptions::new()
        .create(true)
        .append(true)
        .open(dir.join("pairs.jsonl"))
        .map_err(|e| format!("cannot open the game log: {e}"))?;
    let budget = max_games.map_or(u64::MAX, |g| g.div_ceil(2));
    let mut assigned = finished.len() as u64;
    let mut index = shard;
    let next = || -> Option<Task> {
        while finished.contains(&index) {
            index += shards;
        }
        if assigned >= budget {
            return None;
        }
        assigned += 1;
        let (opening, first_white) = schedule.pair(index);
        let task = Task {
            index,
            opening: common.book.openings[opening].clone(),
            first_white,
            options: Default::default(),
        };
        index += shards;
        Some(task)
    };
    catch_interrupts();
    let begin = Instant::now();
    let mut shown = Instant::now();
    let mut write_error = None;
    let mut decided = false;
    let resumed = tally.pairs();
    let pool = Pool {
        engines: &engines,
        game: &common.game,
        workers: common.workers,
        pin: common.pin,
    };
    pool.run(next, |pair| {
        if let Err(e) = append(&mut log, &pair) {
            write_error = Some(e);
            return Next::Abort;
        }
        tally.add(&pair);
        if tally.first_void.is_some() {
            return Next::Abort;
        }
        let verdict = test.map_or(Verdict::Running, |t| t.verdict(&tally.total.penta));
        if shown.elapsed() > Duration::from_secs(10) || verdict != Verdict::Running && !decided {
            shown = Instant::now();
            let rate = (tally.pairs() - resumed) as f64 * 2.0 / begin.elapsed().as_secs_f64();
            println!("{}  {rate:.1} games/s", tally.line(test.as_ref()));
        }
        if verdict != Verdict::Running {
            decided = true;
        }
        if decided { Next::Drain } else { Next::Continue }
    });
    if let Some(e) = write_error {
        return Err(e);
    }
    let judgement = Judgement::of(&tally, test.as_ref());
    let interrupted =
        was_interrupted() && matches!(judgement, Judgement::Inconclusive | Judgement::Complete);
    println!("\n{}", tally.report(test.as_ref()));
    if interrupted {
        println!(
            "Interrupted. Continue with --resume --out {}",
            dir.display()
        );
    } else {
        println!("{}", judgement.explain());
    }
    save_result(&dir, &tally, test.as_ref(), &judgement)?;
    if let Some(path) = ledger.filter(|_| !interrupted) {
        append_ledger(&path, &manifest, &tally, test.as_ref(), &judgement)?;
    }
    Ok(if interrupted {
        130
    } else {
        judgement.exit_code()
    })
}

fn append(log: &mut File, pair: &Pair) -> Result<(), String> {
    let mut line = pair.to_json().compact();
    line.push('\n');
    log.write_all(line.as_bytes())
        .map_err(|e| format!("cannot write the game log: {e}"))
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
    let report = format!("{}\n{}\n", tally.report(test), judgement.explain());
    std::fs::write(dir.join("report.txt"), report).map_err(error)
}

/// Adds one line to the record of all tests, successful or not.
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
    let (first, _) = dirs
        .split_first()
        .ok_or("merge needs the directories of the runs")?;
    let manifest = read_json(&Path::new(first).join("manifest.json"))?;
    let mut tally = Tally::default();
    let mut seen = BTreeSet::new();
    let mut log = String::new();
    let mut duplicates = 0;
    for dir in &dirs {
        let m = read_json(&Path::new(dir).join("manifest.json"))?;
        same_run(&manifest, &m).map_err(|e| format!("{dir} is a different test: {e}"))?;
        let pairs = read_pairs(Path::new(dir))?;
        println!(
            "{dir}: {} pairs, {}",
            pairs.len(),
            m.get("cpu").and_then(Json::as_str).unwrap_or("?")
        );
        for p in pairs {
            if seen.insert(p.index) {
                log.push_str(&p.to_json().compact());
                log.push('\n');
                tally.add(&p);
            } else {
                duplicates += 1;
            }
        }
    }
    if duplicates > 0 {
        println!("Ignored {duplicates} pairs that occurred twice.");
    }
    let test = sprt_from_manifest(&manifest)?;
    let judgement = Judgement::of(&tally, test.as_ref());
    println!("\n{}\n{}", tally.report(test.as_ref()), judgement.explain());
    if let Some(out) = out {
        let dir = Path::new(&out);
        let error = |e: std::io::Error| format!("cannot write {out}: {e}");
        std::fs::create_dir_all(dir).map_err(error)?;
        std::fs::write(dir.join("manifest.json"), manifest.pretty()).map_err(error)?;
        std::fs::write(dir.join("pairs.jsonl"), log).map_err(error)?;
        save_result(dir, &tally, test.as_ref(), &judgement)?;
    }
    if let Some(path) = ledger {
        append_ledger(&path, &manifest, &tally, test.as_ref(), &judgement)?;
    }
    Ok(judgement.exit_code())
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
                    field("name"),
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
