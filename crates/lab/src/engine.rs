//! Running engines as child processes.
//!
//! Engines are strangers: they may crash, hang, print nonsense or answer late.
//! Everything that can go wrong is an [`EngineError`], never a panic, because
//! an SPRT that dies after 20,000 games is worse than one that records a loss.
//! For the same reason nothing here waits without a deadline, not even for an
//! engine that never stops talking, and only so much of what an engine prints is
//! kept.
//!
//! Engines must not outlive the match either. One that hangs and stays behind
//! takes a processor away from all later tests.

use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, ErrorKind, Read, Write};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, SyncSender, channel, sync_channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// How to start an engine.
#[derive(Clone, Debug, PartialEq)]
pub struct EngineConfig {
    /// Short name for reports.
    pub name: String,
    pub path: String,
    /// Options sent once, after the engine has been started, in order.
    pub options: Vec<(String, String)>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum EngineError {
    /// The process could not be started or did not complete the handshake.
    Start(String),
    /// The process ended or closed the connection; the text says what is known
    /// about it.
    Crashed(String),
    /// No answer within this time.
    Timeout(Duration),
    /// An answer that makes no sense.
    Protocol(String),
    /// The match is over and nobody waits for the answer any more. This is not
    /// the engine's fault.
    Interrupted,
}

impl std::fmt::Display for EngineError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            EngineError::Start(m) => write!(f, "cannot start engine: {m}"),
            EngineError::Crashed(m) => write!(f, "engine {m}"),
            EngineError::Timeout(t) => write!(f, "no answer within {:.1} s", t.as_secs_f64()),
            EngineError::Protocol(m) => write!(f, "protocol error: {m}"),
            EngineError::Interrupted => write!(f, "interrupted"),
        }
    }
}

/// Evaluation reported by an engine, from its own point of view.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Score {
    Cp(i32),
    /// Mate in this many moves; negative when being mated.
    Mate(i32),
}

impl Score {
    /// Centipawns, with mates mapped to larger values than anything else.
    /// Engines can claim what they like, so the numbers are brought into range.
    pub fn cp(self) -> i32 {
        const MATE: i32 = 30_000;
        const LONGEST: i32 = 1000;
        match self {
            Score::Cp(v) => v.clamp(LONGEST + 1 - MATE, MATE - LONGEST - 1),
            Score::Mate(m) if m > 0 => MATE - m.min(LONGEST),
            Score::Mate(m) => -MATE - m.max(-LONGEST),
        }
    }
}

/// Answer to a `go` command.
#[derive(Clone, Debug, PartialEq)]
pub struct Reply {
    pub best: String,
    pub score: Option<Score>,
    pub depth: u32,
    pub nodes: u64,
    /// Time between sending `go` and receiving `bestmove`.
    pub elapsed: Duration,
}

// ---------------------------------------------------------------------------
// Processes
// ---------------------------------------------------------------------------

/// Time for everything that needs no thinking, such as starting up.
pub const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(20);
/// Longer lines are cut into pieces.
const LONGEST_LINE: u64 = 64 * 1024;
/// So many lines wait for somebody to read them. An engine that prints more has
/// to wait itself.
const UNREAD_LINES: usize = 256;
/// So many bytes of the error output are remembered for reports.
const LAST_WORDS: usize = 2000;

/// A child process that is talked to line by line.
pub struct Process<'a> {
    child: Child,
    input: Option<ChildStdin>,
    /// Output lines with their arrival time.
    output: Receiver<(Instant, String)>,
    /// The last part of its error output, and a channel that is closed when
    /// there is no more to come.
    complaints: (Arc<Mutex<Vec<u8>>>, Receiver<()>),
    /// Set when the match is over; ends all waiting.
    stop: &'a AtomicBool,
    /// It has let us down and is not asked to leave but thrown out.
    broken: bool,
}

/// Numbers of the processors in the order in which they should be given work,
/// from the lists of processors that share a core with each of them. Two on the
/// same core slow each other down, and on many machines these are neighbours, so
/// every core gets one game before any gets a second one.
fn best_order(siblings: impl Iterator<Item = String>) -> Vec<usize> {
    let mut seen: BTreeMap<String, usize> = BTreeMap::new();
    let mut order: Vec<(usize, usize)> = siblings
        .enumerate()
        .map(|(number, core)| {
            let n = seen.entry(core).or_default();
            *n += 1;
            (*n, number)
        })
        .collect();
    order.sort();
    order.into_iter().map(|(_, number)| number).collect()
}

/// Restricts a process to one processor, for the `nth` game at a time. Best
/// effort.
fn pin(pid: u32, nth: usize) {
    #[cfg(target_os = "linux")]
    {
        let siblings = |i: usize| {
            let folder = format!("/sys/devices/system/cpu/cpu{i}/topology");
            std::fs::read_to_string(format!("{folder}/thread_siblings_list")).ok()
        };
        let order = best_order((0..).map_while(siblings));
        let core = order.get(nth).copied().unwrap_or(nth);
        unsafe extern "C" {
            fn sched_setaffinity(pid: i32, size: usize, mask: *const u64) -> i32;
        }
        let mut mask = [0u64; 16];
        if core < 64 * mask.len() {
            mask[core / 64] = 1 << (core % 64);
            // SAFETY: the mask is valid for the size passed, and the call only
            // reads it.
            unsafe { sched_setaffinity(pid as i32, std::mem::size_of_val(&mask), mask.as_ptr()) };
        }
    }
    #[cfg(not(target_os = "linux"))]
    let _ = (pid, nth);
}

/// Arranges that signals end an engine when they should, and only then.
#[cfg(unix)]
fn isolate(command: &mut Command) {
    use std::os::unix::process::CommandExt;
    // A Ctrl-C in the terminal is meant for us; engines that also received it
    // would look as if they had crashed. The group includes whatever the engine
    // starts, such as the real engine if this is only a script around it.
    command.process_group(0);
    // If we are killed ourselves, nobody is left to end an engine that hangs.
    #[cfg(target_os = "linux")]
    {
        unsafe extern "C" {
            fn prctl(option: i32, ...) -> i32;
        }
        const PR_SET_PDEATHSIG: i32 = 1;
        const SIGKILL: std::ffi::c_ulong = 9;
        // SAFETY: a plain system call without pointers, which is allowed
        // between fork and exec.
        unsafe {
            command.pre_exec(|| {
                prctl(PR_SET_PDEATHSIG, SIGKILL);
                Ok(())
            });
        }
    }
}

#[cfg(not(unix))]
fn isolate(_: &mut Command) {}

/// Ends a process and everything it has started.
fn kill_group(leader: &mut Child) {
    #[cfg(unix)]
    {
        unsafe extern "C" {
            fn kill(pid: i32, signal: i32) -> i32;
        }
        // SAFETY: no memory is involved. 9 is SIGKILL on every Unix, and a
        // negative number means the group that `isolate` has created.
        unsafe { kill(-(leader.id() as i32), 9) };
    }
    let _ = leader.kill();
}

/// Makes writing to a full pipe an error instead of a wait without end.
fn do_not_block(pipe: &ChildStdin) {
    #[cfg(unix)]
    {
        use std::os::fd::AsRawFd;
        unsafe extern "C" {
            fn fcntl(fd: i32, command: i32, ...) -> i32;
        }
        const F_SETFL: i32 = 4;
        const O_NONBLOCK: i32 = if cfg!(target_os = "linux") { 0o4000 } else { 4 };
        // SAFETY: the descriptor is open, and no memory is involved.
        unsafe { fcntl(pipe.as_raw_fd(), F_SETFL, O_NONBLOCK) };
    }
    #[cfg(not(unix))]
    let _ = pipe;
}

/// Delivers the output line by line until the process closes it. Reads bytes,
/// not strings: invalid UTF-8 must not end the game.
fn read_lines(output: impl Read, lines: SyncSender<(Instant, String)>) {
    let mut output = BufReader::new(output);
    let mut line = Vec::new();
    while let Ok(1..) = output
        .by_ref()
        .take(LONGEST_LINE)
        .read_until(b'\n', &mut line)
    {
        let now = Instant::now();
        let text = String::from_utf8_lossy(&line).trim().to_string();
        if lines.send((now, text)).is_err() {
            break;
        }
        line.clear();
    }
}

/// Passes the error output on to ours and remembers the last part of it.
fn read_complaints(mut errors: impl Read, tail: Arc<Mutex<Vec<u8>>>, _open: Sender<()>) {
    let mut chunk = [0; 4096];
    loop {
        let n = match errors.read(&mut chunk) {
            Ok(0) => return,
            Ok(n) => n,
            Err(e) if e.kind() == ErrorKind::Interrupted => continue,
            Err(_) => return,
        };
        let _ = std::io::stderr().write_all(&chunk[..n]);
        let mut tail = tail.lock().unwrap();
        tail.extend_from_slice(&chunk[..n]);
        let excess = tail.len().saturating_sub(LAST_WORDS);
        tail.drain(..excess);
    }
}

impl<'a> Process<'a> {
    /// Starts a program, optionally tied to one processor core.
    pub fn start(
        path: &str,
        args: &[&str],
        core: Option<usize>,
        stop: &'a AtomicBool,
    ) -> Result<Process<'a>, EngineError> {
        let mut command = Command::new(path);
        command
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        isolate(&mut command);
        let begin = Instant::now();
        let mut child = loop {
            match command.spawn() {
                Ok(child) => break child,
                // Somebody is still writing the file.
                Err(e)
                    if e.kind() == ErrorKind::ExecutableFileBusy
                        && begin.elapsed() < Duration::from_secs(2) =>
                {
                    std::thread::sleep(Duration::from_millis(10));
                }
                Err(e) => return Err(EngineError::Start(format!("{path}: {e}"))),
            }
        };
        if let Some(core) = core {
            pin(child.id(), core);
        }
        let input = child.stdin.take().expect("piped");
        do_not_block(&input);
        let (lines, output) = sync_channel(UNREAD_LINES);
        let stdout = child.stdout.take().expect("piped");
        std::thread::spawn(move || read_lines(stdout, lines));
        let tail = Arc::new(Mutex::new(Vec::new()));
        let (open, closed) = channel();
        let stderr = child.stderr.take().expect("piped");
        let shared = tail.clone();
        std::thread::spawn(move || read_complaints(stderr, shared, open));
        Ok(Process {
            child,
            input: Some(input),
            output,
            complaints: (tail, closed),
            stop,
            broken: false,
        })
    }

    /// Tells the process that nothing more will be said to it.
    pub fn close_input(&mut self) {
        self.input = None;
    }

    pub fn send(&mut self, line: &str) -> Result<(), EngineError> {
        let start = Instant::now();
        let text = format!("{line}\n");
        let mut rest = text.as_bytes();
        while let (Some(input), false) = (&mut self.input, rest.is_empty()) {
            match input.write(rest) {
                Ok(n) => rest = &rest[n..],
                Err(e) if e.kind() == ErrorKind::Interrupted => {}
                // The pipe is full because the engine has stopped reading.
                Err(e) if e.kind() == ErrorKind::WouldBlock => {
                    if self.stop.load(Ordering::Relaxed) {
                        return Err(EngineError::Interrupted);
                    }
                    if start.elapsed() > HANDSHAKE_TIMEOUT {
                        self.broken = true;
                        return Err(EngineError::Timeout(HANDSHAKE_TIMEOUT));
                    }
                    std::thread::sleep(Duration::from_millis(1));
                }
                Err(_) => return Err(self.post_mortem()),
            }
        }
        Ok(())
    }

    /// The next line of output, if it arrives within `patience` after `start`.
    pub fn line(
        &mut self,
        start: Instant,
        patience: Duration,
    ) -> Result<(Instant, String), EngineError> {
        /// How often to look whether the match is over.
        const NAP: Duration = Duration::from_millis(100);
        loop {
            if self.stop.load(Ordering::Relaxed) {
                return Err(EngineError::Interrupted);
            }
            let left = patience.saturating_sub(start.elapsed());
            match self.output.recv_timeout(left.min(NAP)) {
                Ok((arrived, line)) if arrived.saturating_duration_since(start) <= patience => {
                    return Ok((arrived, line));
                }
                Err(RecvTimeoutError::Timeout) if !left.is_zero() => {}
                Err(RecvTimeoutError::Disconnected) => return Err(self.post_mortem()),
                // Silence, or a line that came too late: talking without end is
                // no answer either.
                _ => {
                    self.broken = true;
                    return Err(EngineError::Timeout(patience));
                }
            }
        }
    }

    /// Finds out how a process ended that does not answer any more.
    fn post_mortem(&mut self) -> EngineError {
        self.broken = true;
        // The connection is closed, so if the end is coming it is near.
        let start = Instant::now();
        let mut text = loop {
            match self.child.try_wait() {
                Ok(Some(status)) => break format!("ended ({status})"),
                _ if start.elapsed() > Duration::from_secs(1) => {
                    break "closed the connection".to_string();
                }
                _ => std::thread::sleep(Duration::from_millis(1)),
            }
        };
        let (tail, closed) = &self.complaints;
        let _ = closed.recv_timeout(Duration::from_millis(500));
        let tail = String::from_utf8_lossy(&tail.lock().unwrap()).into_owned();
        let lines: Vec<&str> = tail
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .collect();
        if !lines.is_empty() {
            let last = &lines[lines.len().saturating_sub(4)..];
            text.push_str(": ");
            text.push_str(&shorten(&last.join(" | "), 500));
        }
        EngineError::Crashed(text)
    }
}

impl Drop for Process<'_> {
    fn drop(&mut self) {
        if !self.broken && self.input.is_some() && self.send("quit").is_ok() {
            // Give it a moment to leave on its own, then insist.
            for _ in 0..20 {
                if let Ok(Some(_)) = self.child.try_wait() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(5));
            }
        }
        kill_group(&mut self.child);
        let _ = self.child.wait();
    }
}

/// The beginning of a text that somebody else has written and that may be of
/// any length.
pub fn shorten(text: &str, length: usize) -> String {
    match text.char_indices().nth(length) {
        Some((end, _)) => format!("{}...", &text[..end]),
        None => text.to_string(),
    }
}

// ---------------------------------------------------------------------------
// The protocol
// ---------------------------------------------------------------------------

pub struct Engine<'a> {
    process: Process<'a>,
}

impl<'a> Engine<'a> {
    /// Starts an engine, optionally tied to one processor core. All waiting for
    /// it ends when `stop` is set.
    pub fn start(
        config: &EngineConfig,
        core: Option<usize>,
        stop: &'a AtomicBool,
    ) -> Result<Engine<'a>, EngineError> {
        let mut engine = Engine {
            process: Process::start(&config.path, &[], core, stop)?,
        };
        let failure = |e: EngineError| match e {
            EngineError::Interrupted => e,
            EngineError::Protocol(problem) => {
                EngineError::Start(format!("{}: {problem}", config.path))
            }
            _ => EngineError::Start(format!("{}: no UCI handshake ({e})", config.path)),
        };
        let known = engine.handshake().map_err(failure)?;
        for (name, value) in &config.options {
            // A misspelt option would be ignored, and the match would compare
            // something else than intended.
            if !known.iter().any(|k| k.eq_ignore_ascii_case(name)) {
                return Err(EngineError::Start(format!(
                    "{}: there is no option {name:?}",
                    config.path
                )));
            }
            engine.set_option(name, value).map_err(failure)?;
        }
        engine.sync().map_err(failure)?;
        Ok(engine)
    }

    /// Greets the engine. Returns the names of its options.
    fn handshake(&mut self) -> Result<Vec<String>, EngineError> {
        const MANY: usize = 10_000;
        self.process.send("uci")?;
        let start = Instant::now();
        let mut options = Vec::new();
        loop {
            let (_, line) = self.process.line(start, HANDSHAKE_TIMEOUT)?;
            if line == "uciok" {
                return Ok(options);
            }
            if let Some(option) = line.strip_prefix("option name ")
                && options.len() < MANY
            {
                let name = option.split(" type ").next().unwrap_or("");
                options.push(name.trim().to_string());
            }
        }
    }

    /// Waits until the engine has processed everything sent so far. Fails if it
    /// did not understand all of it.
    pub fn sync(&mut self) -> Result<(), EngineError> {
        self.process.send("isready")?;
        let start = Instant::now();
        loop {
            let (_, line) = self.process.line(start, HANDSHAKE_TIMEOUT)?;
            if line == "readyok" {
                return Ok(());
            }
            check_complaint(&line)?;
        }
    }

    pub fn set_option(&mut self, name: &str, value: &str) -> Result<(), EngineError> {
        self.process
            .send(&format!("setoption name {name} value {value}"))
    }

    pub fn new_game(&mut self) -> Result<(), EngineError> {
        self.process.send("ucinewgame")?;
        self.sync()
    }

    /// Lets the engine think about a position. `limits` is the text after `go`.
    /// The engine is given up on after `patience`.
    pub fn go(
        &mut self,
        position: &str,
        limits: &str,
        patience: Duration,
    ) -> Result<Reply, EngineError> {
        self.process.send(&format!("position {position}"))?;
        let start = Instant::now();
        self.process.send(&format!("go {limits}"))?;
        let mut reply = Reply {
            best: String::new(),
            score: None,
            depth: 0,
            nodes: 0,
            elapsed: Duration::ZERO,
        };
        loop {
            let (arrived, line) = self.process.line(start, patience)?;
            if let Some(rest) = line.strip_prefix("bestmove") {
                reply.elapsed = arrived.saturating_duration_since(start);
                reply.best = rest.split_whitespace().next().unwrap_or("").to_string();
                if reply.best.is_empty() {
                    return Err(EngineError::Protocol("empty bestmove".into()));
                }
                return Ok(reply);
            }
            check_complaint(&line)?;
            if line.starts_with("info ") {
                parse_info(&line, &mut reply);
            }
        }
    }
}

/// Our engine says `info string error: ...` about a command that it cannot follow,
/// for example an option with an impossible value, and then goes on without it.
/// Whatever it plays after that is not what the match is about.
fn check_complaint(line: &str) -> Result<(), EngineError> {
    match line.strip_prefix("info string error: ") {
        Some(problem) => Err(EngineError::Protocol(shorten(problem, 500))),
        None => Ok(()),
    }
}

fn parse_info(line: &str, reply: &mut Reply) {
    let mut words = line.split_whitespace();
    while let Some(word) = words.next() {
        match word {
            "depth" => {
                if let Some(v) = words.next().and_then(|w| w.parse().ok()) {
                    reply.depth = v;
                }
            }
            "nodes" => {
                if let Some(v) = words.next().and_then(|w| w.parse().ok()) {
                    reply.nodes = v;
                }
            }
            "score" => {
                let kind = words.next();
                let value = words.next().and_then(|w| w.parse().ok());
                match (kind, value) {
                    (Some("cp"), Some(v)) => reply.score = Some(Score::Cp(v)),
                    (Some("mate"), Some(v)) => reply.score = Some(Score::Mate(v)),
                    _ => {}
                }
            }
            "pv" | "string" => break,
            _ => {}
        }
    }
}

/// An engine in the form of a shell script, for tests.
#[cfg(test)]
pub struct Script(pub String);

#[cfg(test)]
impl Script {
    pub fn new(text: &str) -> Script {
        use std::os::unix::fs::PermissionsExt;
        use std::sync::atomic::AtomicU32;
        static COUNT: AtomicU32 = AtomicU32::new(0);
        let n = COUNT.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!("lab-engine-{}-{n}.sh", std::process::id()));
        std::fs::write(&path, format!("#!/bin/sh\n{text}\n")).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        Script(path.to_string_lossy().into_owned())
    }

    /// Knows its manners and does this when told to move.
    pub fn polite(action: &str) -> Script {
        Script::new(
            &r#"
while read -r line; do
  case "$line" in
    uci) echo "id name Fake 1"; echo "option name Hash type spin"; echo "uciok";;
    isready) echo "readyok";;
    quit) exit 0;;
    go*) ACTION ;;
  esac
done"#
                .replace("ACTION", action),
        )
    }
}

#[cfg(test)]
impl Drop for Script {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    static NEVER: AtomicBool = AtomicBool::new(false);
    /// Longer than anything here takes, even if the machine is busy.
    const LONG: Duration = Duration::from_secs(20);
    /// For engines that make no use of the time anyway.
    const SHORT: Duration = Duration::from_millis(400);

    fn start<'a>(
        script: &Script,
        option: &str,
        stop: &'a AtomicBool,
    ) -> Result<Engine<'a>, EngineError> {
        let config = EngineConfig {
            name: "fake".into(),
            path: script.0.clone(),
            options: vec![(option.into(), "1".into())],
        };
        Engine::start(&config, None, stop)
    }

    fn with_go(action: &str) -> Engine<'static> {
        start(&Script::polite(action), "hash", &NEVER).unwrap()
    }

    #[test]
    fn normal_conversation() {
        let mut e = with_go(
            r#"echo "info depth 3 nodes 1234 score cp -17 pv 1,2>1,4"; echo "bestmove 1,2>1,4 ponder x""#,
        );
        e.new_game().unwrap();
        let r = e.go("icn K1,1", "depth 3", LONG).unwrap();
        assert_eq!(r.best, "1,2>1,4");
        assert_eq!((r.score, r.depth, r.nodes), (Some(Score::Cp(-17)), 3, 1234));
    }

    #[test]
    fn hanging_and_silly_engines_are_errors() {
        let mut e = with_go("sleep 60");
        let timeout = Err(EngineError::Timeout(SHORT));
        assert_eq!(e.go("x", "depth 1", SHORT), timeout);
        let mut e = with_go("echo bestmove");
        assert!(matches!(
            e.go("x", "depth 1", LONG),
            Err(EngineError::Protocol(_))
        ));
        for script in [Script("/nonexistent/engine".into()), Script::new("exit 0")] {
            let refused = start(&script, "hash", &NEVER);
            assert!(matches!(refused, Err(EngineError::Start(_))));
        }
    }

    /// A deadline must also hold for an engine that keeps the reader busy.
    #[test]
    fn talking_without_end_is_no_answer() {
        let timeout = Err(EngineError::Timeout(SHORT));
        let mut e = with_go(r#"while :; do echo "info depth 1 score cp 1"; done"#);
        assert_eq!(e.go("x", "depth 1", SHORT), timeout);
        // The same without line breaks.
        let mut e = with_go("cat /dev/zero");
        assert_eq!(e.go("x", "depth 1", SHORT), timeout);
    }

    #[test]
    fn reports_say_how_an_engine_ended() {
        let end = |action: &str| match with_go(action).go("x", "depth 1", LONG) {
            Err(EngineError::Crashed(text)) => text,
            other => panic!("{other:?}"),
        };
        assert_eq!(end("exit 3"), "ended (exit status: 3)");
        let text = end("echo; echo division by zero >&2; echo at line 7 >&2; exit 101");
        assert_eq!(
            text,
            "ended (exit status: 101): division by zero | at line 7"
        );
        assert!(end("kill -SEGV $$").starts_with("ended (signal: 11"));
        assert_eq!(end("exec >&-; sleep 60"), "closed the connection");
    }

    #[test]
    fn unknown_options_are_not_ignored() {
        let refused = start(&Script::polite("echo"), "Hush", &NEVER);
        let Err(EngineError::Start(text)) = refused else {
            panic!("the option was accepted");
        };
        assert!(text.ends_with("there is no option \"Hush\""), "{text}");
    }

    /// An engine that goes on after such a message does something else than it was
    /// told.
    #[test]
    fn complaints_of_an_engine_are_heard() {
        let script = Script::new(
            r#"
while read -r line; do
  case "$line" in
    uci) echo "option name Hash type spin"; echo "uciok";;
    setoption*) echo "info string error: option Hash needs a number";;
    isready) echo "readyok";;
    quit) exit 0;;
  esac
done"#,
        );
        let Err(EngineError::Start(text)) = start(&script, "Hash", &NEVER) else {
            panic!("the option was accepted");
        };
        assert!(text.ends_with(".sh: option Hash needs a number"), "{text}");
        let mut e = with_go(r#"echo "info string error: no such move"; echo "bestmove 1,2>1,3""#);
        let complaint = EngineError::Protocol("no such move".into());
        assert_eq!(e.go("x", "depth 1", LONG), Err(complaint));
        // Other remarks are nobody's business.
        let mut e = with_go(r#"echo "info string errors: none"; echo "bestmove 1,2>1,3""#);
        assert!(e.go("x", "depth 1", LONG).is_ok());
    }

    #[test]
    fn the_end_of_the_match_ends_all_waiting() {
        let stop = AtomicBool::new(false);
        let mut e = start(&Script::polite("sleep 60"), "hash", &stop).unwrap();
        let begin = Instant::now();
        std::thread::scope(|scope| {
            scope.spawn(|| stop.store(true, Ordering::Relaxed));
            let reply = e.go("x", "depth 1", 3 * LONG);
            assert_eq!(reply, Err(EngineError::Interrupted));
        });
        assert!(begin.elapsed() < LONG);
    }

    /// The pipe to an engine that does not read is full at some point.
    #[test]
    fn an_engine_that_does_not_read_cannot_block_us() {
        let stop = AtomicBool::new(false);
        let mut e = start(&Script::polite("sleep 60"), "hash", &stop).unwrap();
        e.process.send("go").unwrap();
        stop.store(true, Ordering::Relaxed);
        let long = "x".repeat(1 << 21);
        assert_eq!(e.process.send(&long), Err(EngineError::Interrupted));
    }

    #[test]
    fn scores_stay_in_order_and_in_range() {
        use Score::{Cp, Mate};
        let order = [
            Mate(-1),
            Mate(-3),
            Mate(-999),
            Cp(-9000),
            Cp(0),
            Cp(9000),
            Mate(50),
            Mate(5),
            Mate(3),
        ];
        assert!(order.windows(2).all(|w| w[0].cp() < w[1].cp()));
        for extreme in [i32::MIN, i32::MAX] {
            assert_eq!(Cp(extreme).cp().signum(), extreme.signum());
            assert_eq!(Mate(extreme).cp().signum(), extreme.signum());
            assert!(Cp(extreme).cp().abs() < Mate(extreme).cp().abs());
            assert!(Mate(extreme).cp().abs() <= 30_000);
        }
    }

    #[test]
    fn games_do_not_share_a_core_if_there_is_another_one() {
        let order = |list: &str| best_order(list.split(' ').map(String::from));
        // Virtual machines, ordinary ones, and those without shared cores.
        assert_eq!(order("0-1 0-1 2-3 2-3"), [0, 2, 1, 3]);
        assert_eq!(order("0,3 1,4 2,5 0,3 1,4 2,5"), [0, 1, 2, 3, 4, 5]);
        assert_eq!(order("0 1 2"), [0, 1, 2]);
        // Some processors have cores of two kinds.
        assert_eq!(order("0-1 0-1 2 3"), [0, 2, 3, 1]);
    }

    #[test]
    fn long_texts_are_shortened() {
        assert_eq!(shorten("äöü", 3), "äöü");
        assert_eq!(shorten("äöüß", 3), "äöü...");
    }
}
