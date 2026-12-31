//! Running engines as child processes.
//!
//! Engines are strangers: they may crash, hang, print nonsense or answer late.
//! Everything that can go wrong is an [`EngineError`], never a panic, because
//! an SPRT that dies after 20,000 games is worse than one that records a loss.

use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
use std::time::{Duration, Instant};

/// How to start an engine.
#[derive(Clone, Debug, PartialEq)]
pub struct EngineConfig {
    /// Short name for reports.
    pub name: String,
    pub path: String,
    /// Options sent before every game, in order.
    pub options: Vec<(String, String)>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum EngineError {
    /// The process could not be started or did not complete the handshake.
    Start(String),
    /// The process ended or closed its output.
    Crashed,
    /// No answer within the allowed time.
    Timeout,
    /// An answer that makes no sense.
    Protocol(String),
}

impl std::fmt::Display for EngineError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            EngineError::Start(m) => write!(f, "cannot start engine: {m}"),
            EngineError::Crashed => write!(f, "engine crashed"),
            EngineError::Timeout => write!(f, "engine did not answer"),
            EngineError::Protocol(m) => write!(f, "protocol error: {m}"),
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
    /// Centipawns, with mates mapped to large values.
    pub fn cp(self) -> i32 {
        match self {
            Score::Cp(v) => v,
            Score::Mate(m) if m > 0 => 30_000 - m,
            Score::Mate(m) => -30_000 - m,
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

pub struct Engine {
    pub config: EngineConfig,
    child: Child,
    input: ChildStdin,
    /// Output lines with their arrival time.
    output: Receiver<(Instant, String)>,
    /// Name the engine reported during the handshake.
    pub id: String,
    /// `option` lines of the handshake.
    pub option_lines: Vec<String>,
}

const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(20);

/// Restricts a process to one processor core. Best effort.
fn pin(pid: u32, core: usize) {
    #[cfg(target_os = "linux")]
    {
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
    let _ = (pid, core);
}

impl Engine {
    /// Starts an engine, optionally tied to one processor core.
    pub fn start(config: &EngineConfig, core: Option<usize>) -> Result<Engine, EngineError> {
        let mut command = Command::new(&config.path);
        command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit());
        // A Ctrl-C in the terminal is meant for us; engines that also received
        // it would look as if they had crashed.
        #[cfg(unix)]
        std::os::unix::process::CommandExt::process_group(&mut command, 0);
        let mut child = command
            .spawn()
            .map_err(|e| EngineError::Start(format!("{}: {e}", config.path)))?;
        if let Some(core) = core {
            pin(child.id(), core);
        }
        let input = child.stdin.take().unwrap();
        let stdout = child.stdout.take().unwrap();
        let (tx, output) = channel();
        std::thread::spawn(move || {
            let mut reader = BufReader::new(stdout);
            let mut line = Vec::new();
            // Read bytes, not strings: invalid UTF-8 must not end the game.
            while let Ok(n) = reader.read_until(b'\n', &mut line) {
                let now = Instant::now();
                if n == 0
                    || tx
                        .send((now, String::from_utf8_lossy(&line).trim().to_string()))
                        .is_err()
                {
                    break;
                }
                line.clear();
            }
        });
        let mut engine = Engine {
            config: config.clone(),
            child,
            input,
            output,
            id: String::new(),
            option_lines: Vec::new(),
        };
        engine
            .handshake()
            .map_err(|e| EngineError::Start(format!("{}: no UCI handshake ({e})", config.path)))?;
        Ok(engine)
    }

    fn handshake(&mut self) -> Result<(), EngineError> {
        self.send("uci")?;
        let deadline = Instant::now() + HANDSHAKE_TIMEOUT;
        loop {
            let (_, line) = self.line(deadline)?;
            if line == "uciok" {
                break;
            } else if let Some(name) = line.strip_prefix("id name ") {
                self.id = name.to_string();
            } else if line.starts_with("option ") {
                self.option_lines.push(line);
            }
        }
        for (name, value) in self.config.options.clone() {
            self.send(&format!("setoption name {name} value {value}"))?;
        }
        self.sync()
    }

    pub fn send(&mut self, command: &str) -> Result<(), EngineError> {
        self.input
            .write_all(format!("{command}\n").as_bytes())
            .and_then(|()| self.input.flush())
            .map_err(|_| EngineError::Crashed)
    }

    fn line(&mut self, deadline: Instant) -> Result<(Instant, String), EngineError> {
        let left = deadline.saturating_duration_since(Instant::now());
        match self.output.recv_timeout(left) {
            Ok(v) => Ok(v),
            Err(RecvTimeoutError::Timeout) => Err(EngineError::Timeout),
            Err(RecvTimeoutError::Disconnected) => Err(EngineError::Crashed),
        }
    }

    /// Waits until the engine has processed everything sent so far.
    pub fn sync(&mut self) -> Result<(), EngineError> {
        self.send("isready")?;
        let deadline = Instant::now() + HANDSHAKE_TIMEOUT;
        while self.line(deadline)?.1 != "readyok" {}
        Ok(())
    }

    pub fn set_option(&mut self, name: &str, value: &str) -> Result<(), EngineError> {
        self.send(&format!("setoption name {name} value {value}"))
    }

    pub fn new_game(&mut self) -> Result<(), EngineError> {
        self.send("ucinewgame")?;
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
        self.send(&format!("position {position}"))?;
        let start = Instant::now();
        self.send(&format!("go {limits}"))?;
        let deadline = start + patience;
        let mut reply = Reply {
            best: String::new(),
            score: None,
            depth: 0,
            nodes: 0,
            elapsed: Duration::ZERO,
        };
        loop {
            let (arrived, line) = self.line(deadline)?;
            if let Some(rest) = line.strip_prefix("bestmove") {
                reply.elapsed = arrived.saturating_duration_since(start);
                reply.best = rest.split_whitespace().next().unwrap_or("").to_string();
                if reply.best.is_empty() {
                    return Err(EngineError::Protocol("empty bestmove".into()));
                }
                return Ok(reply);
            }
            if line.starts_with("info ") {
                parse_info(&line, &mut reply);
            }
        }
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        let _ = self.send("quit");
        // Give it a moment to leave on its own, then insist.
        for _ in 0..20 {
            if let Ok(Some(_)) = self.child.try_wait() {
                return;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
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

#[cfg(test)]
mod tests {
    use super::*;

    /// A fake engine written as a shell script.
    fn fake(script: &str) -> EngineConfig {
        use std::os::unix::fs::PermissionsExt;
        static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let path =
            std::env::temp_dir().join(format!("lab-fake-engine-{}-{n}.sh", std::process::id()));
        std::fs::write(&path, format!("#!/bin/sh\n{script}\n")).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        EngineConfig {
            name: "fake".into(),
            path: path.to_string_lossy().into_owned(),
            options: vec![("Hash".into(), "1".into())],
        }
    }

    const HELLO: &str = r#"
while read -r line; do
  case "$line" in
    uci) echo "id name Fake 1"; echo "option name Hash type spin"; echo "uciok";;
    isready) echo "readyok";;
    quit) exit 0;;
    go*) GO ;;
  esac
done"#;

    fn with_go(action: &str) -> EngineConfig {
        fake(&HELLO.replace("GO", action))
    }

    const PATIENCE: Duration = Duration::from_millis(400);

    #[test]
    fn normal_conversation() {
        let mut e = Engine::start(&with_go(
            r#"echo "info depth 3 nodes 1234 score cp -17 pv 1,2>1,4"; echo "bestmove 1,2>1,4 ponder x""#,
        ), None)
        .unwrap();
        assert_eq!(e.id, "Fake 1");
        assert_eq!(e.option_lines.len(), 1);
        e.new_game().unwrap();
        let r = e.go("icn K1,1", "depth 3", PATIENCE).unwrap();
        assert_eq!(r.best, "1,2>1,4");
        assert_eq!((r.score, r.depth, r.nodes), (Some(Score::Cp(-17)), 3, 1234));
    }

    #[test]
    fn hanging_crashing_and_missing_engines_are_errors() {
        let mut e = Engine::start(&with_go("sleep 5"), None).unwrap();
        assert_eq!(e.go("x", "depth 1", PATIENCE), Err(EngineError::Timeout));
        let mut e = Engine::start(&with_go("exit 3"), None).unwrap();
        assert_eq!(e.go("x", "depth 1", PATIENCE), Err(EngineError::Crashed));
        let mut e = Engine::start(&with_go("echo bestmove"), None).unwrap();
        assert!(matches!(
            e.go("x", "depth 1", PATIENCE),
            Err(EngineError::Protocol(_))
        ));
        let missing = EngineConfig {
            name: "none".into(),
            path: "/nonexistent/engine".into(),
            options: vec![],
        };
        assert!(matches!(
            Engine::start(&missing, None),
            Err(EngineError::Start(_))
        ));
        assert!(matches!(
            Engine::start(&fake("exit 0"), None),
            Err(EngineError::Start(_))
        ));
    }

    #[test]
    fn mate_scores_dominate_centipawns() {
        assert!(Score::Mate(3).cp() > Score::Mate(5).cp());
        assert!(Score::Mate(-3).cp() < Score::Mate(-5).cp());
        assert!(Score::Mate(50).cp() > Score::Cp(9000).cp());
    }
}
