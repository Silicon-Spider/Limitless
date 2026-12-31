//! The text protocol: UCI, with positions and moves in ICN.
//!
//! ```text
//! position icn <ICN> [moves <move> ...]
//! position variant <code> [moves <move> ...]
//! go [wtime ms] [btime ms] [winc ms] [binc ms] [movetime ms] [depth n] [nodes n] [infinite]
//! bestmove 5,2>5,4
//! ```
//!
//! Besides the standard commands there are `bench [depth]`, `perft <depth>`,
//! `eval`, `d` (show the position) and `params` (list the tunable parameters).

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
use std::sync::atomic::Ordering::Relaxed;
use std::sync::mpsc;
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
    let (kind, rest) = text
        .trim()
        .split_once(' ')
        .ok_or("position needs arguments")?;
    let (start, moves) = match rest.split_once(" moves") {
        Some((s, m)) => (s, m),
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
    for text in moves.split_whitespace() {
        let mv = icn::parse_move(text)
            .and_then(|m| pos.find_move(m))
            .ok_or_else(|| format!("illegal move {text}"))?;
        pos.play(mv);
    }
    Ok(pos)
}

/// Parses everything after `go`. Unknown words are errors: a typo must not turn
/// into a search with the wrong limits.
pub fn parse_limits(text: &str, turn: Color) -> Result<Limits, String> {
    let mut limits = Limits::default();
    let (mut time, mut increment) = ([None; 2], [0u64; 2]);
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
            "movetime" => limits.move_time = Some(Duration::from_millis(positive)),
            "depth" => limits.depth = Some(value.clamp(1, 1000) as i32),
            "nodes" => limits.nodes = Some(positive.max(1)),
            _ => return Err(format!("unknown search limit {word:?}")),
        }
    }
    if let Some(t) = time[turn.index()] {
        limits.clock = Some(Clock {
            remaining: Duration::from_millis(t),
            increment: Duration::from_millis(increment[turn.index()]),
        });
    }
    Ok(limits)
}

/// Text of a search result; `(none)` if there is no legal move.
fn best_move(pos: &Position, v: &Verdict) -> String {
    match v.best {
        Some(mv) => icn::write_move(pos, mv),
        None => "(none)".into(),
    }
}

struct Session {
    engine: Engine,
    pos: Position,
}

/// Runs the protocol on standard input and output until `quit` or end of input.
pub fn run() {
    let (tx, rx) = mpsc::channel::<String>();
    let mut session = Session {
        engine: Engine::new(Options::default()),
        pos: Position::new(&crate::variants::all()[0].setup()).expect("the first variant is valid"),
    };
    let stop = session.engine.stop_flag();
    // Reading happens on its own thread, so that `stop` gets through while the
    // main thread is searching.
    std::thread::spawn(move || {
        for line in std::io::stdin().lock().lines() {
            let Ok(line) = line else { break };
            let line = line.trim().to_string();
            match line.as_str() {
                "stop" => stop.store(true, Relaxed),
                "quit" => {
                    stop.store(true, Relaxed);
                    let _ = tx.send(line);
                    return;
                }
                _ => {
                    if tx.send(line).is_err() {
                        return;
                    }
                }
            }
        }
        // Input closed: whoever started us is gone, so there is nobody left to
        // think for.
        stop.store(true, Relaxed);
        let _ = tx.send("quit".into());
    });
    while let Ok(line) = rx.recv() {
        if line == "quit" {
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
        let (command, rest) = line.split_once(' ').unwrap_or((line, ""));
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
            "position" => parse_position(rest).map(|p| self.pos = p),
            "go" => self.go(rest),
            "bench" => self.bench(rest),
            "perft" => rest
                .trim()
                .parse()
                .map_err(|_| "perft needs a depth".into())
                .map(|depth: u32| {
                    let start = Instant::now();
                    let n = perft(&mut self.pos, depth);
                    say(&format!(
                        "{n} nodes in {:.3} s",
                        start.elapsed().as_secs_f64()
                    ));
                }),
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
            _ => {
                let v = value
                    .parse()
                    .map_err(|_| format!("option {name} needs a number, got {value:?}"))?;
                return params::set(name, v);
            }
        }
        self.engine.set_options(options);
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
        let verdict = self
            .engine
            .search(&self.pos, &limits, |r| say(&info_line(r)));
        // A `stop` that arrives from now on belongs to no search.
        self.engine.stop_flag().store(false, Relaxed);
        say(&format!("bestmove {}", best_move(&self.pos, &verdict)));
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
