//! The text protocol: UCI, with positions and moves in ICN.
//!
//! ```text
//! position icn <ICN> [moves <move> ...]
//! position variant <code> [moves <move> ...]
//! go [wtime ms] [btime ms] [winc ms] [binc ms] [movestogo n] [movetime ms] [depth n] [nodes n] [infinite]
//! bestmove 5,2>5,4
//! ```
//!
//! `ponder`, `searchmoves` and `mate` are not supported.
//!
//! Besides the standard commands there are `bench [depth]`, `perft <depth>` (for
//! boards with borders all around), `eval`, `d` (show the position) and `params`
//! (list the tunable parameters).

use crate::eval::Evaluator;
use crate::icn;
use crate::movegen::perft;
use crate::params;
use crate::piece::Color;
use crate::position::Position;
use crate::search::clock::Clock;
use crate::search::{Engine, Limits, Options, Report, Verdict};
use crate::time::Instant;
use std::io::{BufRead, Write};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

/// Version, with the commit it was built from if known.
pub fn version() -> String {
    let mut v = env!("CARGO_PKG_VERSION").to_string();
    if let Some(commit) = option_env!("LIMITLESS_COMMIT").filter(|c| !c.is_empty()) {
        v.push('-');
        v.push_str(commit);
    }
    v
}

/// Formats a report as an `info` line.
pub fn info_line(r: &Report) -> String {
    let ms = r.time.as_millis().max(1);
    let score = match r.mate_in() {
        Some(m) => format!("mate {m}"),
        None => format!("cp {}", r.score),
    };
    format!(
        "info depth {} seldepth {} score {score} nodes {} nps {} hashfull {} time {} pv {}",
        r.depth,
        r.seldepth,
        r.nodes,
        r.nodes as u128 * 1000 / ms,
        r.fill,
        r.time.as_millis(),
        r.pv.join(" ")
    )
}

/// Parses everything after `position`.
pub fn parse_position(text: &str) -> Result<Position, String> {
    let (kind, rest) = split_command(text);
    if rest.is_empty() {
        return Err("position needs arguments".into());
    }
    // Tags may contain anything, even this word.
    let tags = rest.rfind(']').map_or(0, |i| i + 1);
    let (start, moves) = match rest[tags..].find(" moves") {
        Some(i) => (&rest[..tags + i], &rest[tags + i + " moves".len()..]),
        None => (rest, ""),
    };
    let mut pos = match kind {
        "icn" => Position::from_icn(start)?,
        "variant" => {
            let v = crate::variants::find(start.trim())
                .ok_or_else(|| format!("unknown variant {start:?}"))?;
            Position::new(&v.setup())?
        }
        other => return Err(format!("unknown position type {other:?}")),
    };
    play_moves(&mut pos, moves)?;
    Ok(pos)
}

fn play_moves(pos: &mut Position, moves: &str) -> Result<(), String> {
    for text in moves.split_whitespace() {
        let mv = icn::parse_move(text)
            .and_then(|m| pos.find_move(m))
            .ok_or_else(|| format!("illegal move {text}"))?;
        pos.play(mv);
    }
    Ok(())
}

/// Parses everything after `go`. Unknown words are errors: a typo must not turn
/// into a search with the wrong limits.
pub fn parse_limits(text: &str, turn: Color) -> Result<Limits, String> {
    let mut limits = Limits::default();
    let (mut time, mut increment) = ([None; 2], [0u64; 2]);
    let mut moves_to_go = None;
    let mut words = text.split_whitespace();
    while let Some(word) = words.next() {
        if word == "infinite" {
            continue;
        }
        let value: i64 = words
            .next()
            .and_then(|w| w.parse().ok())
            .ok_or_else(|| format!("go {word} needs a number"))?;
        let positive = value.max(0) as u64;
        match word {
            "wtime" => time[0] = Some(positive),
            "btime" => time[1] = Some(positive),
            "winc" => increment[0] = positive,
            "binc" => increment[1] = positive,
            "movestogo" => moves_to_go = (value > 0).then_some(value as u64),
            "movetime" => limits.move_time = Some(Duration::from_millis(positive)),
            "depth" => limits.depth = Some(value.clamp(1, 1000) as i32),
            "nodes" => limits.nodes = Some(positive.max(1)),
            _ => {
                return Err(format!(
                    "unknown search limit {word:?}; known are wtime, btime, winc, binc, \
                     movestogo, movetime, depth, nodes and infinite"
                ));
            }
        }
    }
    if let Some(t) = time[turn.index()] {
        limits.clock = Some(Clock {
            remaining: Duration::from_millis(t),
            increment: Duration::from_millis(increment[turn.index()]),
            moves_to_go,
        });
    } else if time[turn.other().index()].is_some() {
        return Err("the clock of the side to move is missing".into());
    }
    Ok(limits)
}

/// Splits a line into the command and the rest.
fn split_command(line: &str) -> (&str, &str) {
    let line = line.trim();
    let (command, rest) = line.split_once(char::is_whitespace).unwrap_or((line, ""));
    (command, rest.trim_start())
}

/// Text of a search result; `(none)` if there is no legal move.
fn best_move(pos: &Position, v: &Verdict) -> String {
    match v.best {
        Some(mv) => icn::write_move(pos, mv),
        None => "(none)".into(),
    }
}

/// Decides which search a `stop` is meant for.
///
/// Commands are read by one thread and executed by another, so a `stop` can be
/// read before the search it refers to has begun, or when that search has just
/// ended by itself. A bare flag would lose the request in the first case and end
/// the *next* search in the second.
#[derive(Default)]
struct Interrupts {
    state: Mutex<Requests>,
    /// The engine's own flag.
    flag: Arc<AtomicBool>,
}

#[derive(Default)]
struct Requests {
    /// Number of `go` commands read so far.
    issued: u64,
    /// Number of searches finished so far.
    finished: u64,
    /// The latest search that has been asked to stop.
    stopped: u64,
    /// The running search has no limit of its own.
    endless: bool,
    /// There will be no more commands.
    closed: bool,
}

impl Interrupts {
    fn update(&self, change: impl FnOnce(&mut Requests)) {
        let mut r = self.state.lock().unwrap_or_else(|e| e.into_inner());
        change(&mut r);
        let stop = r.stopped > r.finished || r.closed && r.endless;
        self.flag.store(stop, Relaxed);
    }

    fn go_was_read(&self) {
        self.update(|r| r.issued += 1);
    }

    fn stop_was_read(&self) {
        self.update(|r| r.stopped = r.issued);
    }

    /// Input has ended. Searches with a limit may finish; for one without there
    /// is nobody left to end it.
    fn input_ended(&self) {
        self.update(|r| r.closed = true);
    }

    fn search_begins(&self, endless: bool) {
        self.update(|r| r.endless = endless);
    }

    /// Whether a search is running or about to begin.
    fn is_busy(&self) -> bool {
        let r = self.state.lock().unwrap_or_else(|e| e.into_inner());
        r.issued > r.finished
    }

    fn search_ended(&self) {
        self.update(|r| {
            r.finished += 1;
            r.endless = false;
        });
    }
}

struct Session {
    engine: Engine,
    pos: Position,
    /// The command that led to the current position. During a game each command
    /// repeats the previous one and adds a move or two, so only those have to be
    /// played.
    shown: String,
    interrupts: Arc<Interrupts>,
}

/// Runs the protocol on standard input and output until `quit` or end of input.
pub fn run() {
    let (tx, rx) = mpsc::channel::<String>();
    let engine = Engine::new(Options::default());
    let interrupts = Arc::new(Interrupts {
        flag: engine.stop_flag(),
        ..Interrupts::default()
    });
    let mut session = Session {
        engine,
        pos: Position::new(&crate::variants::all()[0].setup()).expect("the first variant is valid"),
        interrupts: interrupts.clone(),
        shown: String::new(),
    };
    // Reading happens on its own thread, so that `stop` gets through while the
    // main thread is searching.
    std::thread::spawn(move || {
        for line in std::io::stdin().lock().split(b'\n') {
            let Ok(line) = line else { break };
            // Names of players come in all sorts of encodings.
            let line = String::from_utf8_lossy(&line).trim().to_string();
            match split_command(&line).0 {
                "stop" => {
                    interrupts.stop_was_read();
                    continue;
                }
                // The answer must not wait for the end of a search. At other times it
                // must, namely for everything that was asked for before.
                "isready" if interrupts.is_busy() => {
                    say("readyok");
                    continue;
                }
                "go" => interrupts.go_was_read(),
                "quit" => {
                    interrupts.stop_was_read();
                    let _ = tx.send(line);
                    return;
                }
                _ => {}
            }
            if tx.send(line).is_err() {
                return;
            }
        }
        interrupts.input_ended();
        let _ = tx.send("quit".into());
    });
    while let Ok(line) = rx.recv() {
        if split_command(&line).0 == "quit" {
            return;
        }
        session.execute(&line);
    }
}

fn say(text: &str) {
    let mut out = std::io::stdout().lock();
    let _ = writeln!(out, "{text}").and_then(|()| out.flush());
}

impl Session {
    pub fn execute(&mut self, line: &str) {
        let (command, rest) = split_command(line);
        let result = match command {
            "" | "stop" => Ok(()),
            "uci" => {
                self.introduce();
                Ok(())
            }
            "isready" => {
                say("readyok");
                Ok(())
            }
            "ucinewgame" => {
                self.engine.new_game();
                Ok(())
            }
            "setoption" => self.set_option(rest),
            "position" => self.set_position(rest.trim()),
            "go" => self.go(rest),
            "bench" => self.bench(rest),
            "perft" => self.perft(rest),
            "eval" => {
                let v = Evaluator::new().evaluate(&self.pos);
                say(&format!("{v} cp for the side to move"));
                Ok(())
            }
            "d" => {
                say(&self.pos.setup().to_string());
                Ok(())
            }
            "params" => {
                for p in params::all() {
                    say(&format!(
                        "{} {} {} {} {}",
                        p.name, p.default, p.min, p.max, p.step
                    ));
                }
                Ok(())
            }
            _ => Err(format!("unknown command {command:?}")),
        };
        if let Err(message) = result {
            say(&format!("info string error: {message}"));
        }
    }

    fn introduce(&self) {
        say(&format!("id name Limitless {}", version()));
        say("id author the Limitless authors");
        say("option name Hash type spin default 32 min 1 max 65536");
        say("option name Threads type spin default 1 min 1 max 256");
        say("option name Move Overhead type spin default 10 min 0 max 5000");
        say("option name Nodes per ms type spin default 0 min 0 max 1000000");
        if cfg!(feature = "tune") {
            for p in params::all() {
                say(&format!(
                    "option name {} type spin default {} min {} max {}",
                    p.name, p.default, p.min, p.max
                ));
            }
        }
        say("uciok");
    }

    fn set_option(&mut self, text: &str) -> Result<(), String> {
        let text = text
            .trim()
            .strip_prefix("name ")
            .ok_or("setoption needs a name")?;
        let (name, value) = text.split_once(" value ").unwrap_or((text, ""));
        let (name, value) = (name.trim(), value.trim());
        let number = |low: usize, high: usize| -> Result<usize, String> {
            let n: usize = value
                .parse()
                .map_err(|_| format!("option {name} needs a number, got {value:?}"))?;
            Ok(n.clamp(low, high))
        };
        let mut options = self.engine.options().clone();
        match name.to_ascii_lowercase().as_str() {
            "hash" => options.hash_mb = number(1, 65536)?,
            "threads" => options.threads = number(1, 256)?,
            "move overhead" => options.overhead = Duration::from_millis(number(0, 5000)? as u64),
            "nodes per ms" => options.nodes_per_ms = number(0, 1_000_000)? as u64,
            _ => {
                let v = value
                    .parse()
                    .map_err(|_| format!("option {name} needs a number, got {value:?}"))?;
                return params::set(name, v);
            }
        }
        self.engine.set_options(options)
    }

    fn set_position(&mut self, text: &str) -> Result<(), String> {
        let added = text
            .strip_prefix(self.shown.as_str())
            .filter(|t| t.starts_with(' ') && self.shown.contains(" moves "));
        let known = std::mem::take(&mut self.shown);
        if let Some(moves) = added {
            let mut next = self.pos.clone();
            play_moves(&mut next, moves)?;
            self.pos = next;
        } else if known.is_empty() || known != text {
            self.pos = parse_position(text)?;
        }
        self.shown = text.to_string();
        Ok(())
    }

    fn go(&mut self, text: &str) -> Result<(), String> {
        let limits = match parse_limits(text, self.pos.turn()) {
            Ok(l) => l,
            Err(e) => {
                // The other side waits for an answer, so give one.
                say(&format!("info string error: {e}"));
                Limits {
                    nodes: Some(1000),
                    ..Limits::default()
                }
            }
        };
        self.interrupts.search_begins(limits.is_endless());
        let mut last = (0, Vec::new());
        let verdict = self.engine.search(&self.pos, &limits, |r| {
            say(&info_line(r));
            last = (r.score, r.pv.clone());
        });
        // The search was cut short but has found something new. Whoever measures time
        // by nodes needs to know how many it were in the end.
        let r = &verdict.report;
        let news = (r.score, &r.pv) != (last.0, &last.1);
        if !r.pv.is_empty() && news || self.engine.options().nodes_per_ms > 0 {
            say(&info_line(r));
        }
        // Without a limit, it is over only when somebody says so.
        while limits.is_endless() && !self.interrupts.flag.load(Relaxed) {
            std::thread::sleep(Duration::from_millis(2));
        }
        self.interrupts.search_ended();
        say(&format!("bestmove {}", best_move(&self.pos, &verdict)));
        Ok(())
    }

    fn perft(&mut self, text: &str) -> Result<(), String> {
        let depth = text.trim().parse().map_err(|_| "perft needs a depth")?;
        if !self.pos.is_countable() {
            return Err("moves can only be counted on a board with borders all around".into());
        }
        let start = Instant::now();
        let n = perft(&mut self.pos, depth);
        let seconds = start.elapsed().as_secs_f64();
        say(&format!("{n} nodes in {seconds:.3} s"));
        Ok(())
    }

    fn bench(&mut self, text: &str) -> Result<(), String> {
        let depth = match text.trim() {
            "" => crate::bench::DEFAULT_DEPTH,
            t => t.parse().map_err(|_| "bench needs a depth")?,
        };
        let result = crate::bench::run(depth, |v| {
            say(&format!("{:<20} {:>10}", v.code, v.nodes));
        });
        say(&format!("{} nodes {} nps", result.nodes(), result.nps()));
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn positions_and_moves() {
        let p = parse_position("variant Classical moves 5,2>5,4 5,7>5,5").unwrap();
        assert_eq!(p.turn(), Color::White);
        let q = parse_position(&format!("icn {} moves 7,1>6,3", p.setup())).unwrap();
        assert_eq!(q.turn(), Color::Black);
        for bad in [
            "",
            "icn",
            "fen x",
            "variant nope",
            "variant Classical moves 1,1>1,9",
            "variant Classical moves x",
        ] {
            assert!(parse_position(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn continuing_a_game_equals_starting_over() {
        let mut s = Session {
            engine: Engine::new(Options {
                hash_mb: 1,
                ..Options::default()
            }),
            pos: parse_position("variant Core").unwrap(),
            shown: String::new(),
            interrupts: Arc::default(),
        };
        let steps = [
            "variant Classical",
            "variant Classical moves 5,2>5,4",
            "variant Classical moves 5,2>5,4 5,7>5,5",
            "variant Classical moves 5,2>5,4 5,7>5,5",
            "variant Classical moves 5,2>5,4 5,7>5,5 7,1>6,3 2,8>3,6",
            // Taking back, and a different game that begins with the same text.
            "variant Classical moves 5,2>5,4",
            "variant Classical_Plus moves 5,2>5,4",
        ];
        for text in steps {
            s.set_position(text).unwrap();
            let fresh = parse_position(text).unwrap();
            assert_eq!(s.pos.setup(), fresh.setup(), "{text}");
            assert_eq!(s.pos.key(), fresh.key(), "{text}");
            assert_eq!(s.pos.repetitions(), fresh.repetitions(), "{text}");
        }
        // After an error, nothing is taken for granted.
        assert!(s.set_position("variant Classical moves 1,1>9,9").is_err());
        s.set_position("variant Classical moves 5,2>5,4").unwrap();
        assert_eq!(s.pos.turn(), Color::Black);
    }

    #[test]
    fn a_stop_ends_the_right_search() {
        let i = Interrupts::default();
        let stopped = || i.flag.load(Relaxed);
        // Read before the search has begun.
        i.go_was_read();
        i.stop_was_read();
        i.search_begins(true);
        assert!(stopped());
        i.search_ended();
        assert!(!stopped());
        // Too late: the search ended by itself. The next one must not suffer.
        i.stop_was_read();
        i.go_was_read();
        i.search_begins(false);
        assert!(!stopped());
        // Two searches queued up; only the first is stopped.
        i.stop_was_read();
        i.go_was_read();
        assert!(stopped());
        i.search_ended();
        i.search_begins(false);
        assert!(!stopped());
        // End of input leaves limited searches alone, but not endless ones.
        i.input_ended();
        assert!(!stopped());
        i.search_ended();
        i.search_begins(true);
        assert!(stopped());
    }

    #[test]
    fn limits() {
        let l = parse_limits("wtime 1000 btime 2000 winc 10 binc 20", Color::Black).unwrap();
        let c = l.clock.unwrap();
        assert_eq!(
            (c.remaining.as_millis(), c.increment.as_millis()),
            (2000, 20)
        );
        let l = parse_limits("nodes 500 depth 4", Color::White).unwrap();
        assert_eq!((l.nodes, l.depth, l.clock), (Some(500), Some(4), None));
        assert!(
            parse_limits("infinite", Color::White)
                .unwrap()
                .depth
                .is_none()
        );
        // A flag that has already fallen is still a clock, not "no limit".
        assert!(
            parse_limits("wtime -5", Color::White)
                .unwrap()
                .clock
                .is_some()
        );
        for bad in ["dept 5", "depth", "depth x", "wtime 100 junk 3"] {
            assert!(parse_limits(bad, Color::White).is_err(), "{bad}");
        }
    }
}
