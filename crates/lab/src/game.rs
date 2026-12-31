//! Playing games between two engines.
//!
//! The referee knows the rules but has no opinion: whether a game is decided is
//! judged only by what *both* engines say about it over several moves. An
//! adjudication rule that trusts one side lets a change that merely inflates
//! scores award itself wins.

use crate::engine::{Engine, EngineError, Reply, shorten};
use crate::json::{Json, object};
use crate::openings::Opening;
use limitless::icn;
use limitless::piece::Color;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

// ---------------------------------------------------------------------------
// Configuration
// ---------------------------------------------------------------------------

/// Exactly one kind of limit. They are never combined, because a forgotten
/// clock in the background would silently override the others.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum TimeControl {
    Clock { base: Duration, increment: Duration },
    MoveTime(Duration),
    Nodes(u64),
    Depth(u32),
}

impl TimeControl {
    /// `10+0.1` (seconds), `movetime=0.5` (seconds), `nodes=20000`, `depth=8`.
    pub fn parse(text: &str) -> Result<TimeControl, String> {
        let bad = || {
            format!(
                "cannot understand time control {text:?}; try 8+0.08, movetime=0.1, nodes=10000 or depth=6"
            )
        };
        let seconds = |t: &str| {
            t.parse::<f64>()
                .ok()
                // Nobody waits for more than a day.
                .filter(|v| (0.0..=86_400.0).contains(v))
                .map(Duration::from_secs_f64)
                .ok_or_else(bad)
        };
        if let Some(t) = text.strip_prefix("movetime=") {
            return Ok(TimeControl::MoveTime(seconds(t)?));
        }
        if let Some(n) = text.strip_prefix("nodes=") {
            return n.parse().map(TimeControl::Nodes).map_err(|_| bad());
        }
        if let Some(n) = text.strip_prefix("depth=") {
            return n.parse().map(TimeControl::Depth).map_err(|_| bad());
        }
        let (base, increment) = text.split_once('+').ok_or_else(bad)?;
        let base = seconds(base)?;
        if base.is_zero() {
            return Err(bad());
        }
        Ok(TimeControl::Clock {
            base,
            increment: seconds(increment)?,
        })
    }

    /// The same control on a machine that is `factor` times slower.
    pub fn scaled(self, factor: f64) -> TimeControl {
        match self {
            TimeControl::Clock { base, increment } => TimeControl::Clock {
                base: base.mul_f64(factor),
                increment: increment.mul_f64(factor),
            },
            TimeControl::MoveTime(t) => TimeControl::MoveTime(t.mul_f64(factor)),
            other => other,
        }
    }

    pub fn is_timed(self) -> bool {
        matches!(self, TimeControl::Clock { .. } | TimeControl::MoveTime(_))
    }
}

impl std::fmt::Display for TimeControl {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let s = |d: &Duration| (d.as_secs_f64() * 1e4).round() / 1e4;
        match self {
            TimeControl::Clock { base, increment } => write!(f, "{}+{}", s(base), s(increment)),
            TimeControl::MoveTime(t) => write!(f, "movetime={}", s(t)),
            TimeControl::Nodes(n) => write!(f, "nodes={n}"),
            TimeControl::Depth(n) => write!(f, "depth={n}"),
        }
    }
}

/// When to end games early.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Adjudication {
    /// A side wins when both engines have seen it ahead by this many centipawns
    /// for `win_moves` moves each. Zero turns the rule off.
    pub win_cp: i32,
    pub win_moves: u32,
    /// A draw is declared when both engines have seen a score within this many
    /// centipawns of zero for `draw_moves` moves each, late in the game.
    pub draw_cp: i32,
    pub draw_moves: u32,
    pub draw_after: u32,
    /// Games are stopped after this many plies...
    pub max_plies: u32,
    /// ... and won by a side that both engines see ahead by this much.
    pub cap_cp: i32,
}

impl Default for Adjudication {
    fn default() -> Adjudication {
        Adjudication {
            win_cp: 1200,
            win_moves: 4,
            draw_cp: 8,
            draw_moves: 8,
            draw_after: 100,
            max_plies: 400,
            cap_cp: 600,
        }
    }
}

impl Adjudication {
    /// Play everything out, up to the ply cap, which then means a draw.
    pub fn none(max_plies: u32) -> Adjudication {
        Adjudication {
            win_cp: 0,
            draw_moves: 0,
            max_plies,
            cap_cp: 0,
            ..Adjudication::default()
        }
    }

    pub fn describe(&self) -> String {
        format!(
            "win {}cp x{}, draw {}cp x{} from ply {}, cap {} plies at {}cp",
            self.win_cp,
            self.win_moves,
            self.draw_cp,
            self.draw_moves,
            self.draw_after,
            self.max_plies,
            self.cap_cp
        )
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct GameConfig {
    /// Per engine, so that time odds are possible.
    pub control: [TimeControl; 2],
    /// Overrun that is forgiven, for delays outside the engine's control.
    pub margin: Duration,
    pub adjudication: Adjudication,
    /// If set, clocks do not measure time but nodes, so many per millisecond.
    pub nodes_per_ms: Option<u64>,
}

impl GameConfig {
    /// Whether results depend on how fast this machine is at the moment.
    pub fn is_timed(&self) -> bool {
        self.nodes_per_ms.is_none() && self.control.iter().any(|c| c.is_timed())
    }

    /// What a move has cost according to the clock in use.
    fn time_used(&self, reply: &Reply) -> Duration {
        match self.nodes_per_ms {
            Some(n) => Duration::from_micros(reply.nodes.saturating_mul(1000) / n),
            None => reply.elapsed,
        }
    }
}

// ---------------------------------------------------------------------------
// Records
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FaultKind {
    /// Exceeded the clock. Counts as a loss.
    TimeLoss,
    /// Did not answer at all and was killed. Counts as a loss.
    Silent,
    /// The process died. The game does not count.
    Crash,
    /// An illegal move, or none although there was one. Does not count.
    Illegal,
}

impl FaultKind {
    pub fn name(self) -> &'static str {
        match self {
            FaultKind::TimeLoss => "time loss",
            FaultKind::Silent => "no answer",
            FaultKind::Crash => "crash",
            FaultKind::Illegal => "illegal move",
        }
    }

    fn parse(text: &str) -> Option<FaultKind> {
        [
            FaultKind::TimeLoss,
            FaultKind::Silent,
            FaultKind::Crash,
            FaultKind::Illegal,
        ]
        .into_iter()
        .find(|k| k.name() == text)
    }

    /// Whether games with this fault say nothing about strength.
    pub fn voids(self) -> bool {
        matches!(self, FaultKind::Crash | FaultKind::Illegal)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Fault {
    /// Index of the engine at fault.
    pub engine: usize,
    pub kind: FaultKind,
    pub detail: String,
}

/// Reason given for a game that was stopped for its length with no clear winner.
pub const CUT_OFF: &str = "Maximum moves reached";

/// One move with what the engine said about it.
#[derive(Clone, Debug, PartialEq)]
pub struct Ply {
    pub text: String,
    /// Centipawns from White's point of view.
    pub cp: Option<i32>,
    pub depth: u32,
    pub nodes: u64,
    pub ms: u32,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Game {
    /// Index of the engine that had White.
    pub white: usize,
    pub winner: Option<Color>,
    /// Text of the `Termination` tag.
    pub reason: String,
    pub plies: Vec<Ply>,
    pub fault: Option<Fault>,
}

impl Game {
    /// Half points (0, 1, 2) for an engine.
    pub fn half_points(&self, engine: usize) -> usize {
        match self.winner {
            None => 1,
            Some(c) => 2 * ((c == Color::White) == (self.white == engine)) as usize,
        }
    }

    pub fn result(&self) -> &'static str {
        match self.winner {
            Some(Color::White) => "1-0",
            Some(_) => "0-1",
            None => "1/2-1/2",
        }
    }
}

/// Two games with the same opening and colours reversed.
#[derive(Clone, Debug, PartialEq)]
pub struct Pair {
    pub index: u64,
    pub opening: Opening,
    pub games: Vec<Game>,
}

impl Pair {
    /// Half points of engine 0 from both games, or `None` if the pair does not
    /// count.
    pub fn score(&self) -> Option<usize> {
        let valid = self.games.len() == 2 && self.faults().all(|f| !f.kind.voids());
        valid.then(|| self.games.iter().map(|g| g.half_points(0)).sum())
    }

    pub fn faults(&self) -> impl Iterator<Item = &Fault> {
        self.games.iter().filter_map(|g| g.fault.as_ref())
    }

    pub fn to_json(&self) -> Json {
        let games: Vec<Json> = self
            .games
            .iter()
            .map(|g| {
                let texts: Vec<&str> = g.plies.iter().map(|p| p.text.as_str()).collect();
                let numbers = |f: &dyn Fn(&Ply) -> Json| Json::Arr(g.plies.iter().map(f).collect());
                let mut game = object([
                    ("white", g.white.into()),
                    ("result", g.result().into()),
                    ("reason", g.reason.as_str().into()),
                    ("moves", texts.join(" ").into()),
                    ("cp", numbers(&|p| p.cp.map_or(Json::Null, Json::from))),
                    ("depth", numbers(&|p| (p.depth as u64).into())),
                    ("nodes", numbers(&|p| p.nodes.into())),
                    ("ms", numbers(&|p| (p.ms as u64).into())),
                ]);
                if let (Some(f), Json::Obj(fields)) = (&g.fault, &mut game) {
                    let fault = object([
                        ("engine", f.engine.into()),
                        ("kind", f.kind.name().into()),
                        ("detail", f.detail.as_str().into()),
                    ]);
                    fields.push(("fault".into(), fault));
                }
                game
            })
            .collect();
        object([
            ("pair", self.index.into()),
            ("variant", self.opening.variant.into()),
            ("opening", self.opening.moves.join(" ").into()),
            ("games", Json::Arr(games)),
        ])
    }

    pub fn from_json(j: &Json) -> Result<Pair, String> {
        let text = |j: &Json, k: &str| -> Result<String, String> {
            j.get(k)
                .and_then(Json::as_str)
                .map(String::from)
                .ok_or_else(|| format!("missing text field {k:?}"))
        };
        let split = |s: String| s.split_whitespace().map(String::from).collect::<Vec<_>>();
        let code = text(j, "variant")?;
        let variant =
            limitless::variants::find(&code).ok_or_else(|| format!("unknown variant {code}"))?;
        let mut games = Vec::new();
        for g in j
            .get("games")
            .and_then(Json::as_arr)
            .ok_or("missing games")?
        {
            let moves = split(text(g, "moves")?);
            let column = |k: &str| -> Result<Vec<Option<f64>>, String> {
                let v = g
                    .get(k)
                    .and_then(Json::as_arr)
                    .ok_or_else(|| format!("missing column {k:?}"))?;
                if v.len() != moves.len() {
                    return Err(format!("column {k:?} has the wrong length"));
                }
                Ok(v.iter().map(Json::as_f64).collect())
            };
            let (cp, depth, nodes, ms) = (
                column("cp")?,
                column("depth")?,
                column("nodes")?,
                column("ms")?,
            );
            let plies = moves
                .into_iter()
                .enumerate()
                .map(|(i, text)| Ply {
                    text,
                    cp: cp[i].map(|v| v as i32),
                    depth: depth[i].unwrap_or(0.0) as u32,
                    nodes: nodes[i].unwrap_or(0.0) as u64,
                    ms: ms[i].unwrap_or(0.0) as u32,
                })
                .collect();
            let winner = match text(g, "result")?.as_str() {
                "1-0" => Some(Color::White),
                "0-1" => Some(Color::Black),
                "1/2-1/2" => None,
                other => return Err(format!("unknown result {other:?}")),
            };
            let engine = |j: &Json, k: &str| {
                let n = j.get(k).and_then(Json::as_u64).filter(|&n| n < 2);
                n.map(|n| n as usize)
                    .ok_or_else(|| format!("field {k:?} does not name an engine"))
            };
            let fault = match g.get("fault") {
                None => None,
                Some(f) => Some(Fault {
                    engine: engine(f, "engine")?,
                    kind: FaultKind::parse(&text(f, "kind")?).ok_or("unknown kind of fault")?,
                    detail: text(f, "detail")?,
                }),
            };
            games.push(Game {
                white: engine(g, "white")?,
                winner,
                reason: text(g, "reason")?,
                plies,
                fault,
            });
        }
        Ok(Pair {
            index: j
                .get("pair")
                .and_then(Json::as_u64)
                .ok_or("missing pair number")?,
            opening: Opening {
                variant: variant.code,
                moves: split(text(j, "opening")?),
            },
            games,
        })
    }
}

// ---------------------------------------------------------------------------
// Playing
// ---------------------------------------------------------------------------

/// How long past its time an engine may stay silent before it is given up on.
const PATIENCE: Duration = Duration::from_secs(5);
/// The same where no time limit applies.
const UNTIMED_PATIENCE: Duration = Duration::from_secs(120);

/// Tracks agreement between the engines for early endings.
#[derive(Default)]
struct Consensus {
    /// Consecutive plies on which White (positive) or Black (negative) was seen
    /// winning.
    winning: i32,
    level: u32,
}

impl Consensus {
    fn update(&mut self, cp: Option<i32>, a: &Adjudication) {
        let cp = match cp {
            Some(v) => v,
            None => {
                *self = Consensus::default();
                return;
            }
        };
        self.winning = match () {
            _ if a.win_cp <= 0 => 0,
            _ if cp >= a.win_cp => self.winning.max(0) + 1,
            _ if cp <= -a.win_cp => self.winning.min(0) - 1,
            _ => 0,
        };
        self.level = if cp.abs() <= a.draw_cp {
            self.level + 1
        } else {
            0
        };
    }
}

/// Plays one game from an opening. `white` is the index of the engine that
/// plays White. Returns `None` if `interrupted` is set in the meantime.
pub fn play_game(
    engines: &mut [Engine<'_>; 2],
    opening: &Opening,
    white: usize,
    config: &GameConfig,
    interrupted: &AtomicBool,
) -> Option<Game> {
    let start = limitless::variants::find(opening.variant)
        .expect("openings name known variants")
        .icn;
    let mut pos = opening
        .position()
        .expect("openings are checked when a book is loaded");
    let mut history = String::new();
    for m in &opening.moves {
        history.push(' ');
        history.push_str(m);
    }
    let mut game = Game {
        white,
        winner: None,
        reason: String::new(),
        plies: Vec::new(),
        fault: None,
    };
    let mut clocks = config.control.map(|c| match c {
        TimeControl::Clock { base, .. } => base,
        _ => Duration::ZERO,
    });
    let mut consensus = Consensus::default();
    let a = &config.adjudication;

    for (i, engine) in engines.iter_mut().enumerate() {
        if let Err(e) = engine.new_game() {
            return game.end_with_fault(i, e);
        }
    }

    loop {
        if interrupted.load(Ordering::Relaxed) {
            return None;
        }
        // Is it over?
        if let Some(outcome) = pos.outcome() {
            game.winner = outcome.winner;
            game.reason = outcome.reason.termination(pos.rules.move_rule);
            return Some(game);
        }
        if a.win_moves > 0 && consensus.winning.unsigned_abs() >= 2 * a.win_moves {
            game.winner = Some(if consensus.winning > 0 {
                Color::White
            } else {
                Color::Black
            });
            game.reason = "Material adjudication".into();
            return Some(game);
        }
        if a.draw_moves > 0
            && consensus.level >= 2 * a.draw_moves
            && game.plies.len() as u32 >= a.draw_after
            && pos.state().clock >= 10
        {
            game.reason = "Material adjudication (draw)".into();
            return Some(game);
        }
        if game.plies.len() as u32 >= a.max_plies {
            let last: Vec<i32> = game
                .plies
                .iter()
                .rev()
                .take(2)
                .filter_map(|p| p.cp)
                .collect();
            if a.cap_cp > 0 && last.len() == 2 {
                if last.iter().all(|&v| v >= a.cap_cp) {
                    game.winner = Some(Color::White);
                } else if last.iter().all(|&v| v <= -a.cap_cp) {
                    game.winner = Some(Color::Black);
                }
            }
            game.reason = if game.winner.is_some() {
                "Max-ply adjudication".into()
            } else {
                CUT_OFF.into()
            };
            return Some(game);
        }

        // Whose turn is it, and how long may they think?
        let turn = pos.turn();
        let mover = if turn == Color::White {
            white
        } else {
            1 - white
        };
        let ms = |d: Duration| d.as_millis();
        let (limits, patience) = match config.control[mover] {
            TimeControl::Clock { .. } => {
                let by_color = |c: usize| if c == 0 { white } else { 1 - white };
                let inc = |e: usize| match config.control[e] {
                    TimeControl::Clock { increment, .. } => increment,
                    _ => Duration::ZERO,
                };
                (
                    format!(
                        "wtime {} btime {} winc {} binc {}",
                        ms(clocks[by_color(0)]),
                        ms(clocks[by_color(1)]),
                        ms(inc(by_color(0))),
                        ms(inc(by_color(1)))
                    ),
                    clocks[mover] + config.margin + PATIENCE,
                )
            }
            TimeControl::MoveTime(t) => {
                (format!("movetime {}", ms(t)), t + config.margin + PATIENCE)
            }
            TimeControl::Nodes(n) => (format!("nodes {n}"), UNTIMED_PATIENCE),
            TimeControl::Depth(n) => (format!("depth {n}"), UNTIMED_PATIENCE),
        };
        let patience = match config.nodes_per_ms {
            Some(_) => UNTIMED_PATIENCE,
            None => patience,
        };
        let position = if history.is_empty() {
            format!("icn {start}")
        } else {
            format!("icn {start} moves{history}")
        };
        let reply = match engines[mover].go(&position, &limits, patience) {
            Ok(r) => r,
            Err(e) => return game.end_with_fault(mover, e),
        };

        // Clock.
        let used = config.time_used(&reply);
        match config.control[mover] {
            TimeControl::Clock { increment, .. } => {
                if used > clocks[mover] + config.margin {
                    let detail = format!("used {} ms of {} ms", ms(used), ms(clocks[mover]));
                    return Some(game.lost_by(mover, FaultKind::TimeLoss, detail));
                }
                clocks[mover] = clocks[mover].saturating_sub(used) + increment;
            }
            TimeControl::MoveTime(t) if used > t + config.margin => {
                let detail = format!("used {} ms of {} ms", ms(used), ms(t));
                return Some(game.lost_by(mover, FaultKind::TimeLoss, detail));
            }
            _ => {}
        }

        // Move.
        let Some(mv) = icn::parse_move(&reply.best).and_then(|m| pos.find_move(m)) else {
            let detail = format!("{:?} in {}", shorten(&reply.best, 100), pos.setup());
            return Some(game.lost_by(mover, FaultKind::Illegal, detail));
        };
        let text = icn::write_move(&pos, mv);
        pos.play(mv);
        history.push(' ');
        history.push_str(&text);
        let cp = reply.score.map(|s| {
            if turn == Color::White {
                s.cp()
            } else {
                -s.cp()
            }
        });
        consensus.update(cp, a);
        game.plies.push(Ply {
            text,
            cp,
            depth: reply.depth,
            nodes: reply.nodes,
            ms: used.as_millis() as u32,
        });
    }
}

impl Game {
    fn lost_by(mut self, engine: usize, kind: FaultKind, detail: String) -> Game {
        let winner_is_white = engine != self.white;
        self.winner = Some(if winner_is_white {
            Color::White
        } else {
            Color::Black
        });
        self.reason = match kind {
            FaultKind::TimeLoss | FaultKind::Silent => "Time forfeit".into(),
            _ => "Aborted".into(),
        };
        self.fault = Some(Fault {
            engine,
            kind,
            detail,
        });
        self
    }

    /// Ends a game in which an engine could not be used any more. `None` if that
    /// is not the engine's fault.
    fn end_with_fault(self, engine: usize, error: EngineError) -> Option<Game> {
        let kind = match error {
            EngineError::Interrupted => return None,
            EngineError::Timeout(_) => FaultKind::Silent,
            EngineError::Protocol(_) => FaultKind::Illegal,
            EngineError::Start(_) | EngineError::Crashed(_) => FaultKind::Crash,
        };
        Some(self.lost_by(engine, kind, error.to_string()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn time_controls() {
        let tc = TimeControl::parse("8+0.08").unwrap();
        assert_eq!(tc.to_string(), "8+0.08");
        assert_eq!(tc.scaled(1.5).to_string(), "12+0.12");
        assert_eq!(
            TimeControl::parse("nodes=5000"),
            Ok(TimeControl::Nodes(5000))
        );
        assert_eq!(
            TimeControl::parse("depth=6").unwrap().scaled(3.0),
            TimeControl::Depth(6)
        );
        assert_eq!(
            TimeControl::parse("movetime=0.25").unwrap().to_string(),
            "movetime=0.25"
        );
        for bad in [
            "",
            "10",
            "10+",
            "+1",
            "0+1",
            "nodes=x",
            "node=5",
            "a+b",
            "-1+1",
            "nan+1",
            "1e30+1",
            "movetime=inf",
        ] {
            assert!(TimeControl::parse(bad).is_err(), "{bad}");
        }
    }

    fn game(white: usize, winner: Option<Color>) -> Game {
        Game {
            white,
            winner,
            reason: "Checkmate".into(),
            plies: vec![
                Ply {
                    text: "5,2>5,4".into(),
                    cp: Some(12),
                    depth: 9,
                    nodes: 12345,
                    ms: 80,
                },
                Ply {
                    text: "5,7>5,5".into(),
                    cp: None,
                    depth: 0,
                    nodes: 0,
                    ms: 0,
                },
            ],
            fault: None,
        }
    }

    #[test]
    fn scoring_of_pairs() {
        let pair = |a, b| Pair {
            index: 3,
            opening: Opening {
                variant: "Classical",
                moves: vec!["1,2>1,3".into()],
            },
            games: vec![a, b],
        };
        let (w, b) = (Some(Color::White), Some(Color::Black));
        assert_eq!(pair(game(0, w), game(1, b)).score(), Some(4));
        assert_eq!(pair(game(0, w), game(1, w)).score(), Some(2));
        assert_eq!(pair(game(0, None), game(1, w)).score(), Some(1));
        assert_eq!(pair(game(0, b), game(1, w)).score(), Some(0));
        let lost = game(0, w).lost_by(0, FaultKind::TimeLoss, "late".into());
        assert_eq!((lost.winner, lost.half_points(0)), (b, 0));
        assert_eq!(pair(lost, game(1, b)).score(), Some(2));
        let crashed = game(0, w).lost_by(1, FaultKind::Crash, "gone".into());
        assert_eq!(pair(crashed, game(1, b)).score(), None);
        // Half a pair is no pair, whoever has won it.
        let mut half = pair(game(0, w), game(1, b));
        half.games.pop();
        assert_eq!(half.score(), None);
    }

    #[test]
    fn records_survive_json() {
        let pair = Pair {
            index: 7,
            opening: Opening {
                variant: "Core",
                moves: vec!["1,2>1,3".into(), "1,7>1,6".into()],
            },
            games: vec![
                game(1, None),
                game(0, None).lost_by(1, FaultKind::Silent, "a \"quote\"".into()),
            ],
        };
        let text = pair.to_json().compact();
        assert!(!text.contains('\n'));
        assert_eq!(Pair::from_json(&Json::parse(&text).unwrap()), Ok(pair));
        assert!(Pair::from_json(&Json::parse("{\"pair\":1}").unwrap()).is_err());
        for damage in ["\"engine\":1", "\"white\":1"] {
            let text = text.replace(damage, &damage.replace('1', "2"));
            assert!(Pair::from_json(&Json::parse(&text).unwrap()).is_err());
        }
    }

    #[test]
    fn early_endings_need_both_engines() {
        let a = Adjudication::default();
        let mut c = Consensus::default();
        // One engine sees a win, the other does not.
        for _ in 0..50 {
            c.update(Some(3000), &a);
            c.update(Some(900), &a);
        }
        assert!(c.winning < 2 * a.win_moves as i32);
        for _ in 0..a.win_moves {
            c.update(Some(-3000), &a);
            c.update(Some(-1300), &a);
        }
        assert_eq!(c.winning, -2 * a.win_moves as i32);
        c.update(None, &a);
        assert_eq!((c.winning, c.level), (0, 0));
    }
}
