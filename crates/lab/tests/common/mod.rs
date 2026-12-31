//! What the tests of the `lab` program have in common.
//!
//! The tests run the real program against `examples/fake_engine.rs`, an engine
//! that misbehaves on command. Every test has a [`Room`] of its own, a folder
//! with an opening book and with engines that are small shell scripts around the
//! fake one, so tests can run side by side without noticing each other.
//!
//! Whatever a test is about, two things are always checked: that the program
//! comes to an end, and that no engine is left behind.

// Every test program uses only a part of this.
#![allow(dead_code)]

#[path = "../../src/json.rs"]
pub mod json;

use json::Json;
use std::collections::BTreeMap;
use std::fs::{self, File};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::mpsc::channel;
use std::time::{Duration, Instant};

/// Far more than any single run takes, even on a busy machine.
const DEADLINE: Duration = Duration::from_secs(120);

/// Variable in the environment of all processes that belong to a room.
const TAG: &str = "LAB_TEST_ROOM";

pub const LAB: &str = env!("CARGO_BIN_EXE_lab");

/// Untimed games in the variant Chess, where the fake engine knows how to lose.
pub const CHESS: &str = "--book book.txt --variants Chess --tc nodes=100";

pub struct Room {
    dir: PathBuf,
    tag: String,
    runs: AtomicU32,
}

/// How a run of the program ended.
#[derive(Debug)]
pub struct Outcome {
    /// Exit code, or minus the number of the signal that killed it.
    pub code: i32,
    /// Everything it printed, errors included.
    pub text: String,
    pub took: Duration,
}

impl Outcome {
    /// Checks the exit code and that the output contains some texts.
    #[track_caller]
    pub fn expect(&self, code: i32, texts: &[&str]) -> &Outcome {
        let missing = texts.iter().find(|t| !self.text.contains(**t));
        if self.code != code || missing.is_some() {
            panic!(
                "expected exit code {code} and {missing:?}, got exit code {} and\n{}",
                self.code, self.text
            );
        }
        self
    }
}

pub fn send_signal(pid: u32, signal: i32) {
    unsafe extern "C" {
        fn kill(pid: i32, signal: i32) -> i32;
    }
    // SAFETY: no memory is involved.
    unsafe { kill(pid as i32, signal) };
}

/// Waits for something that is bound to happen soon.
#[track_caller]
pub fn wait_until(what: &str, condition: impl Fn() -> bool) {
    let start = Instant::now();
    while !condition() {
        assert!(start.elapsed() < DEADLINE, "still waiting: {what}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

impl Room {
    pub fn new(name: &str) -> Room {
        let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("book.txt"), chess_book(400)).unwrap();
        Room {
            tag: format!("{TAG}={name}-{}", std::process::id()),
            dir,
            runs: AtomicU32::new(0),
        }
    }

    pub fn path(&self, name: &str) -> PathBuf {
        self.dir.join(name)
    }

    pub fn read(&self, name: &str) -> String {
        let path = self.path(name);
        fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
    }

    pub fn write(&self, name: &str, text: &str) {
        fs::write(self.path(name), text).unwrap();
    }

    /// Makes an engine with these habits, which are described in the fake
    /// engine's source.
    pub fn engine(&self, name: &str, habits: &[&str]) {
        self.script(name, &format!("exec {}", fake_engine(habits)));
    }

    /// Makes an engine from a shell script.
    pub fn script(&self, name: &str, text: &str) {
        self.write(name, &format!("#!/bin/sh\n{text}\n"));
        let mode = fs::Permissions::from_mode(0o755);
        fs::set_permissions(self.path(name), mode).unwrap();
    }

    /// Runs the program in this room. The arguments are separated by spaces.
    pub fn lab(&self, args: &str) -> Outcome {
        self.lab_after(":", args)
    }

    /// The same after some preparation in the shell, for example a limit.
    pub fn lab_after(&self, preparation: &str, args: &str) -> Outcome {
        let words: Vec<&str> = args.split_whitespace().collect();
        self.lab_words(preparation, &words)
    }

    pub fn lab_words(&self, preparation: &str, words: &[&str]) -> Outcome {
        self.run(preparation, words, false)
    }

    /// Without the seed that is added otherwise.
    pub fn lab_as_it_is(&self, words: &[&str]) -> Outcome {
        self.start(":", words, false)
    }

    /// Runs are to be compared with each other here, so they all get the same
    /// seed unless a test chooses one.
    fn with_seed<'a>(words: &[&'a str]) -> Vec<&'a str> {
        let mut words = words.to_vec();
        let plays = matches!(words.first(), Some(&"sprt" | &"match"));
        if plays && !words.contains(&"--seed") && !words.contains(&"--resume") {
            words.extend(["--seed", "1"]);
        }
        words
    }

    /// Runs the program like a shell with job control does, as a process group of
    /// its own. The terminal sends the signal of Ctrl-C to all processes of such a
    /// group.
    pub fn lab_in_terminal(&self, args: &str) -> Outcome {
        let words: Vec<&str> = args.split_whitespace().collect();
        self.run(":", &words, true)
    }

    fn run(&self, preparation: &str, words: &[&str], own_group: bool) -> Outcome {
        self.start(preparation, &Self::with_seed(words), own_group)
    }

    fn start(&self, preparation: &str, words: &[&str], own_group: bool) -> Outcome {
        let n = self.runs.fetch_add(1, Ordering::Relaxed);
        let output = self.path(&format!("output-{n}.txt"));
        let file = File::create(&output).unwrap();
        let (name, value) = self.tag.split_once('=').unwrap();
        let start = Instant::now();
        let mut command = Command::new("sh");
        if own_group {
            command.process_group(0);
        }
        let mut child = command
            .args(["-c", &format!("{preparation}; exec \"$0\" \"$@\""), LAB])
            .args(words)
            .current_dir(&self.dir)
            // Where the lock for timed matches is. Real ones shall not mind.
            .env("TMPDIR", &self.dir)
            .env("LAB", LAB)
            .env(name, value)
            .stdin(Stdio::null())
            .stdout(file.try_clone().unwrap())
            .stderr(file)
            .spawn()
            .unwrap();
        let pid = child.id();
        let (tx, rx) = channel();
        std::thread::spawn(move || tx.send(child.wait()));
        let ended = rx.recv_timeout(DEADLINE);
        if ended.is_err() {
            send_signal(pid, 9);
        }
        let text = String::from_utf8_lossy(&fs::read(&output).unwrap()).into_owned();
        let Ok(status) = ended else {
            panic!("no end in sight: lab {}\n{text}", words.join(" "));
        };
        let status = status.unwrap();
        let took = start.elapsed();
        // What has been killed needs a moment to disappear, and more than that if the
        // program was killed itself and could not wait for its engines.
        let patience = match status.signal() {
            Some(_) => DEADLINE,
            None => Duration::from_secs(2),
        };
        let end = Instant::now();
        while !self.processes().is_empty() && end.elapsed() < patience {
            std::thread::sleep(Duration::from_millis(5));
        }
        let left = self.processes();
        assert!(left.is_empty(), "left behind: {left:?}\n{text}");
        Outcome {
            code: status
                .code()
                .unwrap_or_else(|| -status.signal().unwrap_or(0)),
            text,
            took,
        }
    }

    /// Command lines of the processes that belong to this room.
    pub fn processes(&self) -> Vec<String> {
        let mut found = Vec::new();
        for entry in fs::read_dir("/proc").into_iter().flatten().flatten() {
            let read = |what: &str| fs::read(entry.path().join(what)).unwrap_or_default();
            let mut environment = read("environ");
            environment.push(0);
            let wanted = format!("{}\0", self.tag);
            if environment
                .windows(wanted.len())
                .any(|w| w == wanted.as_bytes())
            {
                let line = String::from_utf8_lossy(&read("cmdline")).replace('\0', " ");
                found.push(format!("{} {line}", entry.file_name().to_string_lossy()));
            }
        }
        found
    }

    pub fn json(&self, name: &str) -> Json {
        Json::parse(&self.read(name)).unwrap_or_else(|e| panic!("{name}: {e}"))
    }

    /// The recorded pairs of a run in the order of the log.
    pub fn log(&self, run: &str) -> Vec<Json> {
        self.read(&format!("{run}/pairs.jsonl"))
            .lines()
            .map(|l| Json::parse(l).unwrap_or_else(|e| panic!("{run}: {e} in {l}")))
            .collect()
    }

    /// The recorded pairs of a run by number, without the only part that is
    /// different every time, the thinking times.
    pub fn pairs(&self, run: &str) -> BTreeMap<u64, String> {
        let mut pairs = BTreeMap::new();
        for pair in self.log(run) {
            let number = uint(&pair, "pair");
            let before = pairs.insert(number, without(&pair, "ms").compact());
            assert!(before.is_none(), "{run} has pair {number} twice");
        }
        pairs
    }

    /// The verdict of a run as it is on record.
    pub fn verdict(&self, run: &str) -> String {
        text(&self.json(&format!("{run}/result.json")), "verdict").to_string()
    }

    /// The result of a run without what may differ between equal runs.
    pub fn result(&self, run: &str) -> String {
        let result = self.json(&format!("{run}/result.json"));
        without(&result, "out_of_turn").pretty()
    }
}

/// Command that starts the fake engine, for shell scripts.
pub fn fake_engine(habits: &[&str]) -> String {
    let path = Path::new(LAB)
        .with_file_name("examples")
        .join("fake_engine");
    // Cargo builds examples when it runs all tests of the package, but not for
    // `--test <name>` alone.
    let source = concat!(env!("CARGO_MANIFEST_DIR"), "/examples/fake_engine.rs");
    let changed = |file: &Path| fs::metadata(file).and_then(|m| m.modified()).ok();
    assert!(
        path.is_file() && changed(&path) >= changed(Path::new(source)),
        "{} is missing or out of date; run all tests, or `cargo build -p limitless-lab --example fake_engine`",
        path.display()
    );
    let mut words = vec![path.to_string_lossy().into_owned()];
    words.extend(habits.iter().map(|h| h.to_string()));
    let quoted: Vec<String> = words.iter().map(|w| format!("'{w}'")).collect();
    format!("{} \"$@\"", quoted.join(" "))
}

/// Removes a field at all levels.
fn without(json: &Json, name: &str) -> Json {
    match json {
        Json::Obj(fields) => Json::Obj(
            fields
                .iter()
                .filter(|(k, _)| k != name)
                .map(|(k, v)| (k.clone(), without(v, name)))
                .collect(),
        ),
        Json::Arr(items) => Json::Arr(items.iter().map(|i| without(i, name)).collect()),
        other => other.clone(),
    }
}

#[track_caller]
pub fn text<'a>(json: &'a Json, key: &str) -> &'a str {
    let value = json.get(key).and_then(Json::as_str);
    value.unwrap_or_else(|| panic!("no text {key:?} in {}", json.compact()))
}

#[track_caller]
pub fn uint(json: &Json, key: &str) -> u64 {
    let value = json.get(key).and_then(Json::as_u64);
    value.unwrap_or_else(|| panic!("no number {key:?} in {}", json.compact()))
}

#[track_caller]
pub fn list<'a>(json: &'a Json, key: &str) -> &'a [Json] {
    let value = json.get(key).and_then(Json::as_arr);
    value.unwrap_or_else(|| panic!("no list {key:?} in {}", json.compact()))
}

/// Openings for the variant Chess, all with White to move, in which both kings
/// can still be mated quickly by an opponent who does not object.
pub fn chess_book(size: usize) -> String {
    // One or two moves of a side on the left, given the ranks where its pawns
    // begin and get to with one and two steps, and the rank of its officers.
    let moves = |first: u32, one: u32, two: u32, back: u32| -> Vec<Vec<String>> {
        let pawn = |x: u32, y: u32| format!("{x},{first}>{x},{y}");
        let knight = |x: u32| format!("2,{back}>{x},{one}");
        let mut single = Vec::new();
        for x in 1..=3 {
            single.extend([pawn(x, one), pawn(x, two)]);
        }
        single.extend([knight(1), knight(3)]);
        let mut all: Vec<Vec<String>> = single.iter().map(|m| vec![m.clone()]).collect();
        for (i, a) in single.iter().enumerate() {
            for b in &single[i + 1..] {
                let (from_a, to_a) = a.split_once('>').unwrap();
                let (from_b, to_b) = b.split_once('>').unwrap();
                if from_a != from_b && to_a != to_b {
                    all.push(vec![a.clone(), b.clone()]);
                }
            }
        }
        all
    };
    let (white, black) = (moves(2, 3, 4, 1), moves(7, 6, 5, 8));
    let mut lines = Vec::new();
    for w in &white {
        for b in black.iter().filter(|b| b.len() == w.len()) {
            let plies = w.iter().zip(b).flat_map(|(w, b)| [w.as_str(), b]);
            lines.push(format!("Chess\t{}", plies.collect::<Vec<_>>().join(" ")));
        }
    }
    assert!(lines.len() >= size, "only {} openings", lines.len());
    lines.truncate(size);
    lines.join("\n") + "\n"
}
