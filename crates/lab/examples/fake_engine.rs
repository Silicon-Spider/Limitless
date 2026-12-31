//! A chess engine that misbehaves on command, for testing the match runner.
//!
//! It speaks the protocol of the real engine and knows the rules, but moves at
//! once and without thinking. How it plays depends on nothing but the game so far
//! and its arguments, so its games are the same every time. The arguments are its
//! habits:
//!
//! ```text
//! fake_engine [<habit>...] [bench <depth>]
//! <habit> is <what>[:<value>][@<condition>=<value>]...
//! ```
//!
//! A habit shows whenever a move is due, unless conditions say otherwise:
//!
//! ```text
//! on=<command>       when this command arrives instead of `go`; `bench` works too,
//!                    and the end of the input counts as `quit`
//! game=<n>           only in the n-th game of this process
//! move=<n>           only at its own n-th move of a game
//! from=<n>           only from its n-th move on; of several habits of the same
//!                    kind, the first one shows that is due
//! opening=<a>/<b>    only in games that begin with these moves
//! once=<file>        only if the file does not exist; creates it
//! ```
//!
//! Habits that keep it from answering, or delay the answer:
//!
//! ```text
//! hang               neither reads nor writes anything ever again
//! exit:<code>        ends in an orderly way
//! crash              ends by a signal
//! panic:<text>       ends the way a program with a bug does, saying so
//! close              closes its output but lives on
//! wait:<ms>          does nothing for a while
//! flood[:<text>]     prints an `info` line, or the text, without end
//! chatter            does so from now on in the background and plays on
//! noise              prints binary garbage first
//! stderr:<kB>        writes this much to the error output first
//! run:<command>      runs a shell command first, which finds the process id of
//!                    the match runner in $RUNNER
//! ```
//!
//! Habits that change the answer:
//!
//! ```text
//! illegal            moves a piece to a square it cannot reach
//! say:<text>         gives the text as its move
//! score:<text>       claims this score, e.g. `cp 300` or `mate -2`
//! ```
//!
//! Without any habit it returns to earlier positions, so that games soon end in
//! a draw, but it mates when it can. The rest is about how it plays:
//!
//! ```text
//! random             draws its moves at random
//! lose:<percent>     walks into a mate in this share of its games, if the
//!                    variant is Chess
//! seed:<n>           other random numbers
//! bench:<list>       has a benchmark with these results, e.g. `Chess=10,Core=25`
//! log:<file>         writes down every command it receives
//! tunable:<list>     has parameters, each given by name, default, smallest and
//!                    largest value and step, e.g. `lose/40/0/100/20,idle/5/0/9/1`.
//!                    A parameter with the name of a habit is the value of that
//!                    habit; others have no effect
//! ```
//!
//! Habits can also be acquired with `setoption name Habit value <habit>`. With
//! `real` as its only argument, this is the real engine after all.

use limitless::eval::Evaluator;
use limitless::icn::{self, MoveText, write_move};
use limitless::movegen::Breadth;
use limitless::piece::{Color, Kind};
use limitless::position::{Move, Position};
use limitless::protocol::parse_position;
use limitless::rng::Rng;
use limitless::zobrist;
use std::io::{BufRead, Write};
use std::process::{Command, Stdio, exit};
use std::time::Duration;

const KNOWN: [&str; 20] = [
    "hang", "exit", "crash", "panic", "close", "wait", "flood", "chatter", "noise", "stderr",
    "run", "illegal", "say", "score", "random", "lose", "seed", "bench", "log", "tunable",
];
const CONDITIONS: [&str; 6] = ["on", "game", "move", "from", "opening", "once"];

#[derive(Clone, Debug, Default)]
struct Habit {
    what: String,
    value: String,
    conditions: Vec<(String, String)>,
}

impl Habit {
    fn parse(text: &str) -> Result<Habit, String> {
        let mut habit = Habit::default();
        let mut rest = text;
        while let Some((head, condition)) = rest.rsplit_once('@') {
            let (name, value) = condition
                .split_once('=')
                .filter(|(n, _)| CONDITIONS.contains(n))
                .ok_or_else(|| format!("unknown condition {condition:?}"))?;
            habit.conditions.push((name.into(), value.into()));
            rest = head;
        }
        let (what, value) = rest.split_once(':').unwrap_or((rest, ""));
        if !KNOWN.contains(&what) {
            return Err(format!("unknown habit {what:?}"));
        }
        (habit.what, habit.value) = (what.into(), value.into());
        Ok(habit)
    }

    fn number(&self) -> u64 {
        self.value.parse().unwrap_or_else(|_| {
            usage(&format!(
                "{} needs a number, not {:?}",
                self.what, self.value
            ))
        })
    }
}

fn usage(problem: &str) -> ! {
    eprintln!("fake_engine: {problem}");
    exit(2)
}

fn say(text: &str) {
    let mut out = std::io::stdout().lock();
    let _ = writeln!(out, "{text}").and_then(|()| out.flush());
}

fn sleep_forever() -> ! {
    loop {
        std::thread::sleep(Duration::from_secs(3600));
    }
}

#[cfg(unix)]
fn close_output() {
    use std::os::fd::{FromRawFd, OwnedFd};
    // SAFETY: nobody uses this output again; a later `say` fails and is ignored.
    drop(unsafe { OwnedFd::from_raw_fd(1) });
}

#[cfg(not(unix))]
fn close_output() {
    usage("cannot close the output on this system");
}

#[cfg(unix)]
fn parent() -> u32 {
    std::os::unix::process::parent_id()
}

#[cfg(not(unix))]
fn parent() -> u32 {
    0
}

const CHATTER: &str = "info depth 1 score cp 1 nodes 1 pv 1,1>1,2";

/// Prints the same thing until nobody listens any more.
fn flood(text: &str) -> ! {
    let chunk = text.repeat(1 + 8192 / text.len().max(1));
    let mut out = std::io::stdout().lock();
    while out.write_all(chunk.as_bytes()).is_ok() {}
    exit(0)
}

struct Fake {
    habits: Vec<Habit>,
    /// The last `position` command, and what it describes.
    known: String,
    pos: Position,
    /// Moves of the current game, including the opening.
    history: Vec<String>,
    games: u64,
    /// Own moves in the current game.
    moves: u64,
    /// Whether it means to lose the current game.
    losing: bool,
}

impl Fake {
    fn learn(&mut self, habit: &str) {
        match Habit::parse(habit) {
            Ok(h) => self.habits.push(h),
            Err(e) => usage(&e),
        }
    }

    /// Names of the parameters, and the numbers that describe them.
    fn parameters(&self) -> Vec<(String, String)> {
        let list = self.trait_of("tunable").map_or("", |h| &h.value);
        let entries = list.split(',').filter_map(|p| p.split_once('/'));
        entries
            .map(|(name, numbers)| (name.into(), numbers.replace('/', " ")))
            .collect()
    }

    fn set_parameter(&mut self, name: &str, value: &str) {
        self.habits.retain(|h| h.what != name);
        if KNOWN.contains(&name) {
            self.learn(&format!("{name}:{value}"));
        }
    }

    fn trait_of(&self, what: &str) -> Option<&Habit> {
        self.habits.iter().find(|h| h.what == what)
    }

    /// Whether the time has come for a habit.
    fn is_due(&self, habit: &Habit, command: &str) -> bool {
        let get = |name: &str| {
            let hit = habit.conditions.iter().find(|(n, _)| n == name);
            hit.map(|(_, v)| v.as_str())
        };
        let same = |name: &str, n: u64| get(name).is_none_or(|v| v.parse() == Ok(n));
        let begins = |moves: &str| {
            let moves: Vec<&str> = moves.split('/').collect();
            self.history.len() >= moves.len() && self.history.iter().zip(moves).all(|(a, b)| a == b)
        };
        get("on").unwrap_or("go") == command
            && same("game", self.games)
            && same("move", self.moves)
            && get("from").is_none_or(|v| v.parse().is_ok_and(|n: u64| self.moves >= n))
            && get("opening").is_none_or(begins)
            // Last, because asking creates the file.
            && get("once").is_none_or(|f| std::fs::File::create_new(f).is_ok())
    }

    fn chance(&self, percent: u64) -> bool {
        let seed = self.trait_of("seed").map_or(0, Habit::number);
        let game = zobrist::text(&format!("{:?} {}", self.history, self.pos.setup()));
        Rng::for_index(seed, game).below(100) < percent
    }

    /// Lets the habits show that are due on a command. Returns those that change
    /// the answer.
    fn misbehave(&mut self, command: &str) -> Vec<Habit> {
        let mut rest = Vec::new();
        for habit in self.habits.clone() {
            if !self.is_due(&habit, command) {
                continue;
            }
            match habit.what.as_str() {
                "hang" => sleep_forever(),
                "exit" => exit(habit.number() as i32),
                "crash" => std::process::abort(),
                "panic" => panic!("{}", habit.value),
                "close" => close_output(),
                "wait" => std::thread::sleep(Duration::from_millis(habit.number())),
                "flood" if habit.value.is_empty() => flood(&format!("{CHATTER}\n")),
                "flood" => flood(&habit.value),
                "chatter" => {
                    let lines = [CHATTER; 1000].join("\n");
                    std::thread::spawn(move || {
                        loop {
                            say(&lines);
                        }
                    });
                }
                "noise" => {
                    let mut out = std::io::stdout().lock();
                    let garbage: Vec<u8> = (0..200_000u32)
                        .map(|i| (i.wrapping_mul(i) / 7) as u8)
                        .collect();
                    let _ = out.write_all(&garbage);
                    let _ = out.write_all(b"\n\xff\xfe\0info score cp \xc3\x28\n\r\n   \ninfo\n");
                    let _ = out.write_all(b"info depth score nodes x score cp\ninfo score mate\n");
                    let _ = out.write_all(b"info depth -1 nodes 99999999999999999999999\n");
                }
                "stderr" => {
                    let line = "fake_engine has a lot to complain about\n".repeat(26);
                    for _ in 0..habit.number() {
                        let _ = std::io::stderr().write_all(line.as_bytes());
                    }
                }
                "run" => {
                    let done = Command::new("sh")
                        .args(["-c", &habit.value])
                        .env("RUNNER", parent().to_string())
                        .stdin(Stdio::null())
                        .stdout(Stdio::null())
                        .status();
                    if let Err(e) = done {
                        usage(&format!("cannot run {:?}: {e}", habit.value));
                    }
                }
                _ => rest.push(habit),
            }
        }
        rest
    }

    /// Follows a command. Returns false when it is time to go.
    fn execute(&mut self, line: &str) -> bool {
        if let Some(log) = self.trait_of("log") {
            let file = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(&log.value);
            let _ = file.and_then(|mut f| f.write_all(format!("{line}\n").as_bytes()));
        }
        let (command, rest) = line.split_once(' ').unwrap_or((line, ""));
        match command {
            "ucinewgame" => {
                self.games += 1;
                self.moves = 0;
            }
            "position" => {
                if let Err(e) = self.set_position(rest) {
                    usage(&format!("{line:?}: {e}"));
                }
            }
            "go" => self.moves += 1,
            "setoption" => {
                if let Some(habit) = rest.strip_prefix("name Habit value ") {
                    self.learn(habit);
                }
                for (name, _) in self.parameters() {
                    if let Some(value) = rest.strip_prefix(&format!("name {name} value ")) {
                        self.set_parameter(&name, value);
                    }
                }
            }
            "params" => {
                for (name, numbers) in self.parameters() {
                    say(&format!("{name} {numbers}"));
                }
            }
            _ => {}
        }
        let changes = self.misbehave(command);
        match command {
            "uci" => {
                say("id name Fake\noption name Habit type string");
                for (name, _) in self.parameters() {
                    say(&format!("option name {name} type spin"));
                }
                say("uciok");
            }
            "isready" => say("readyok"),
            "go" => self.go(&changes),
            "quit" => return false,
            _ => {}
        }
        true
    }

    fn set_position(&mut self, text: &str) -> Result<(), String> {
        // Usually the game has only gone on by a move or two.
        let added = text
            .strip_prefix(&self.known)
            .filter(|a| a.starts_with(' '));
        let added = match added {
            Some(added) if !self.known.is_empty() => added,
            _ => {
                let (start, moves) = text.split_once(" moves").unwrap_or((text, ""));
                self.pos = parse_position(start)?;
                self.history.clear();
                moves
            }
        };
        for m in added.split_whitespace().filter(|m| *m != "moves") {
            let mv = icn::parse_move(m).and_then(|m| self.pos.find_move(m));
            self.pos
                .play(mv.ok_or_else(|| format!("illegal move {m}"))?);
            self.history.push(m.into());
        }
        self.known = text.into();
        Ok(())
    }

    fn go(&mut self, changes: &[Habit]) {
        let change = |what: &str| changes.iter().find(|h| h.what == what);
        if self.moves == 1 {
            self.losing = change("lose").is_some_and(|h| self.chance(h.number()));
        }
        let moves = self.pos.legal_candidates(Breadth::Wide);
        let choice = if change("random").is_some() {
            let seed = self.trait_of("seed").map_or(0, Habit::number);
            let mut rng = Rng::for_index(seed, zobrist::text(&self.history.join(" ")));
            (!moves.is_empty()).then(|| *rng.pick(&moves))
        } else {
            self.choose(&moves)
        };
        let mut answer = choice.map_or("(none)".into(), |mv| write_move(&self.pos, mv));
        if change("illegal").is_some() {
            let piece = self.pos.pieces(self.pos.turn()).next().expect("a piece");
            let from = self.pos.node(piece).at;
            let to = from.offset(40, 17);
            answer = format!("{from}>{to}");
        }
        if let Some(h) = change("say") {
            answer = h.value.clone();
        }
        let score = match change("score") {
            Some(h) => h.value.clone(),
            None => format!("cp {}", Evaluator::new().evaluate(&self.pos)),
        };
        say(&format!(
            "info depth {} score {score} nodes {} time 0 pv {answer}\nbestmove {answer}",
            self.moves,
            moves.len()
        ));
    }

    /// The move of an engine without special habits.
    fn choose(&mut self, moves: &[Move]) -> Option<Move> {
        let us = self.pos.turn();
        let mate = moves.iter().find(|mv| {
            self.pos.make(**mv);
            let mate = self.pos.in_check(us.other()) && !self.pos.has_legal_move();
            self.pos.unmake();
            mate
        });
        if mate.is_some() {
            return mate.copied();
        }
        // Clear the way for the queen, or lay the king bare.
        let plan: &[&str] = match (us, self.losing) {
            (Color::White, false) => &["5,2>5,4"],
            (_, false) => &["5,7>5,5"],
            (Color::White, true) => &["6,2>6,3", "7,2>7,4"],
            (_, true) => &["6,7>6,6", "7,7>7,5"],
        };
        for text in plan {
            let mv = icn::parse_move(text).and_then(|m| self.pos.find_move(m));
            if mv.is_some() {
                return mv;
            }
        }
        // Take the last move back.
        let last = self.history.len().checked_sub(2).map(|i| &self.history[i]);
        if let Some(m) = last.and_then(|text| icn::parse_move(text)) {
            let back = MoveText {
                from: m.to,
                to: m.from,
                promo: None,
            };
            if let Some(mv) = self.pos.find_move(back).filter(|mv| mv.is_quiet()) {
                return Some(mv);
            }
        }
        // Otherwise go for a walk with the leftmost piece that has no special
        // rights to lose. Moving on the left does not get in the queen's way.
        let from = |mv: &Move| self.pos.node(mv.id).at;
        moves
            .iter()
            .filter(|mv| {
                let node = self.pos.node(mv.id);
                mv.is_quiet() && !node.special && node.piece.kind() != Kind::Pawn
            })
            .min_by_key(|mv| (from(mv), mv.to))
            .or_else(|| moves.iter().min_by_key(|mv| (from(mv), mv.to)))
            .copied()
    }

    fn bench(&mut self) -> ! {
        self.misbehave("bench");
        let Some(results) = self.trait_of("bench") else {
            usage("no benchmark");
        };
        let mut total = 0;
        for entry in results.value.split(',') {
            let (code, nodes) = entry
                .split_once('=')
                .and_then(|(c, n)| Some((c, n.parse::<u64>().ok()?)))
                .unwrap_or_else(|| usage(&format!("bad benchmark result {entry:?}")));
            say(&format!("{code:<20} {nodes:>10}"));
            total += nodes;
        }
        say(&format!("{total} nodes 1000000 nps"));
        exit(0)
    }
}

fn main() {
    let mut words: Vec<String> = std::env::args().skip(1).collect();
    let bench = words.iter().position(|w| w == "bench");
    words.truncate(bench.unwrap_or(words.len()));
    if words == ["real"] && bench.is_none() {
        limitless::protocol::run();
        return;
    }
    let start = limitless::variants::all()[0].setup();
    let mut fake = Fake {
        habits: Vec::new(),
        known: String::new(),
        pos: Position::new(&start).expect("the first variant is valid"),
        history: Vec::new(),
        games: 0,
        moves: 0,
        losing: false,
    };
    for word in &words {
        fake.learn(word);
    }
    if bench.is_some() {
        fake.bench();
    }
    let mut input = std::io::stdin().lock().lines();
    loop {
        let line = match input.next() {
            Some(Ok(line)) => line.trim().to_string(),
            _ => "quit".into(),
        };
        if !fake.execute(&line) {
            return;
        }
    }
}
