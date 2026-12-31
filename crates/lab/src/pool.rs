//! A pool of workers that play pairs of games.
//!
//! All decisions are made on the calling thread: it hands out tasks and
//! receives finished pairs, one at a time. Tools with feedback, such as SPSA,
//! can therefore keep their state in plain variables.

use crate::engine::{Engine, EngineConfig, EngineError};
use crate::game::{Fault, FaultKind, Game, GameConfig, Pair, play_game};
use crate::openings::Opening;
use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::time::{Duration, Instant};

/// One pair to be played.
#[derive(Clone, Debug)]
pub struct Task {
    pub index: u64,
    pub opening: Opening,
    /// Which engine has White in the first game.
    pub first_white: usize,
    /// Options for this pair only, per engine.
    pub options: [Vec<(String, String)>; 2],
}

/// What to do after a pair has been recorded.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Next {
    Continue,
    /// Stop at once and forget the pairs in progress.
    Abort,
}

/// Set by Ctrl-C.
static INTERRUPTED: AtomicBool = AtomicBool::new(false);

/// Makes Ctrl-C and SIGTERM end runs in an orderly way.
pub fn catch_interrupts() {
    #[cfg(unix)]
    {
        extern "C" fn on_signal(_: i32) {
            INTERRUPTED.store(true, Ordering::Relaxed);
        }
        unsafe extern "C" {
            fn signal(signum: i32, handler: extern "C" fn(i32)) -> usize;
        }
        // SAFETY: the handler only stores to an atomic, which is async-signal
        // safe. 2 is SIGINT and 15 SIGTERM on every Unix.
        unsafe {
            signal(2, on_signal);
            signal(15, on_signal);
        }
    }
}

pub fn was_interrupted() -> bool {
    INTERRUPTED.load(Ordering::Relaxed)
}

pub struct Pool<'a> {
    pub engines: &'a [EngineConfig; 2],
    pub game: &'a GameConfig,
    pub workers: usize,
    /// Tie each worker's engines to a processor core of their own.
    pub pin: bool,
}

impl Pool<'_> {
    /// Plays the pairs that `next` supplies until it returns `None` or `done`
    /// says to stop.
    pub fn run(&self, mut next: impl FnMut() -> Option<Task>, mut done: impl FnMut(Pair) -> Next) {
        let stop = AtomicBool::new(false);
        std::thread::scope(|scope| {
            let (results, inbox) = mpsc::channel::<(usize, Option<Pair>)>();
            let mut queues = Vec::new();
            for id in 0..self.workers {
                let (tx, rx) = mpsc::channel::<Task>();
                queues.push(Some(tx));
                let results = results.clone();
                let stop = &stop;
                scope.spawn(move || self.work(id, rx, results, stop));
            }
            drop(results);
            let mut running = 0;
            let mut give = |queue: &mut Option<mpsc::Sender<Task>>| -> bool {
                match next() {
                    Some(task) => queue.as_ref().is_some_and(|q| q.send(task).is_ok()),
                    None => {
                        *queue = None; // lets the worker go home
                        false
                    }
                }
            };
            for q in &mut queues {
                running += give(q) as usize;
            }
            while running > 0 {
                let message = inbox.recv_timeout(Duration::from_millis(200));
                if was_interrupted() {
                    stop.store(true, Ordering::Relaxed);
                }
                let (worker, pair) = match message {
                    Ok(m) => m,
                    Err(mpsc::RecvTimeoutError::Timeout) => continue,
                    Err(mpsc::RecvTimeoutError::Disconnected) => break,
                };
                running -= 1;
                if let Some(pair) = pair
                    && done(pair) == Next::Abort
                {
                    stop.store(true, Ordering::Relaxed);
                }
                if stop.load(Ordering::Relaxed) {
                    queues[worker] = None;
                } else {
                    running += give(&mut queues[worker]) as usize;
                }
            }
            queues.clear();
        });
    }

    fn work(
        &self,
        id: usize,
        tasks: mpsc::Receiver<Task>,
        results: mpsc::Sender<(usize, Option<Pair>)>,
        stop: &AtomicBool,
    ) {
        let mut engines: Option<[Engine; 2]> = None;
        while let Ok(task) = tasks.recv() {
            let play = || self.play_pair(id, &mut engines, &task, stop);
            let pair = catch_unwind(AssertUnwindSafe(play)).unwrap_or_else(|bug| {
                // The fault is ours. Without this message everybody would wait
                // for the pair for ever.
                stop.store(true, Ordering::Relaxed);
                let _ = results.send((id, None));
                resume_unwind(bug)
            });
            if results.send((id, pair)).is_err() {
                return;
            }
        }
    }

    /// Plays both games of a pair. `None` if the match ends in the meantime.
    fn play_pair<'a>(
        &self,
        id: usize,
        engines: &mut Option<[Engine<'a>; 2]>,
        task: &Task,
        stop: &'a AtomicBool,
    ) -> Option<Pair> {
        let mut pair = Pair {
            index: task.index,
            opening: task.opening.clone(),
            games: Vec::new(),
        };
        // An engine that dies because the system is shut down did not crash. It may
        // even be told before we are, so give the message a moment to arrive.
        let shutdown = |patience: Duration| {
            let start = Instant::now();
            while !was_interrupted() && start.elapsed() < patience {
                std::thread::sleep(Duration::from_millis(5));
            }
            was_interrupted()
        };
        const MOMENT: Duration = Duration::from_millis(500);
        for white in [task.first_white, 1 - task.first_white] {
            let ready = match engines {
                Some(e) => e,
                None => match self.start(id, stop) {
                    Ok(e) => engines.insert(e),
                    Err((_, EngineError::Interrupted)) => return None,
                    Err(_) if shutdown(MOMENT) => return None,
                    Err((engine, error)) => {
                        let detail = error.to_string();
                        pair.games.push(failed_start(white, engine, detail));
                        return Some(pair);
                    }
                },
            };
            for (engine, options) in ready.iter_mut().zip(&task.options) {
                for (name, value) in options {
                    // A dead engine will be noticed when the game starts.
                    let _ = engine.set_option(name, value);
                }
            }
            let game = play_game(ready, &task.opening, white, self.game, stop)?;
            let fault = game.fault.as_ref().map(|f| f.kind);
            let patience = match fault {
                Some(FaultKind::Crash) => MOMENT,
                _ => Duration::ZERO,
            };
            if fault.is_some() && shutdown(patience) {
                return None;
            }
            pair.games.push(game);
            if fault.is_some_and(|k| k != FaultKind::TimeLoss) {
                *engines = None; // do not trust these processes any more
            }
            if fault.is_some_and(FaultKind::voids) {
                break;
            }
        }
        Some(pair)
    }

    fn start<'a>(
        &self,
        id: usize,
        stop: &'a AtomicBool,
    ) -> Result<[Engine<'a>; 2], (usize, EngineError)> {
        let core = self.pin.then_some(id);
        let start = |i: usize| Engine::start(&self.engines[i], core, stop).map_err(|e| (i, e));
        Ok([start(0)?, start(1)?])
    }
}

fn failed_start(white: usize, engine: usize, detail: String) -> Game {
    Game {
        white,
        winner: None,
        reason: "Aborted".into(),
        plies: Vec::new(),
        fault: Some(Fault {
            engine,
            kind: FaultKind::Crash,
            detail,
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::Script;
    use crate::game::{Adjudication, TimeControl};

    fn game() -> GameConfig {
        GameConfig {
            control: [TimeControl::Depth(1); 2],
            margin: Duration::ZERO,
            adjudication: Adjudication::default(),
            nodes_per_ms: None,
        }
    }

    fn task(index: u64, opening: &str) -> Task {
        Task {
            index,
            opening: Opening {
                variant: "Classical",
                moves: opening.split_whitespace().map(String::from).collect(),
            },
            first_white: 1,
            options: Default::default(),
        }
    }

    fn engines(path: &str) -> [EngineConfig; 2] {
        ["new", "base"].map(|name| EngineConfig {
            name: name.into(),
            path: path.into(),
            options: Vec::new(),
        })
    }

    #[test]
    fn engines_that_do_not_start_ruin_the_pair() {
        let mut supply = (0..3).map(|i| task(i, "1,2>1,3"));
        let mut pairs = Vec::new();
        Pool {
            engines: &engines("/nonexistent/engine"),
            game: &game(),
            workers: 2,
            pin: false,
        }
        .run(
            || supply.next(),
            |pair| {
                pairs.push(pair);
                Next::Continue
            },
        );
        pairs.sort_by_key(|p| p.index);
        assert_eq!(pairs.len(), 3);
        for (i, pair) in pairs.iter().enumerate() {
            assert_eq!(pair.index, i as u64);
            assert_eq!(pair.score(), None);
            let fault = pair.faults().next().unwrap();
            assert_eq!((fault.engine, fault.kind), (0, FaultKind::Crash));
            assert!(fault.detail.contains("/nonexistent/engine"));
        }
    }

    /// A bug in the runner itself must end the run, not leave it waiting for a
    /// pair that never comes.
    #[test]
    #[should_panic(expected = "a scoped thread panicked")]
    fn a_panic_ends_the_run() {
        let mut index = 0;
        // The second pair has an impossible opening. Nobody checks that here,
        // because it is done when a book is loaded.
        let next = || {
            index += 1;
            Some(task(index, if index == 2 { "1,2>9,9" } else { "" }))
        };
        // The others are still at their first move when it happens.
        let script = Script::polite("sleep 60");
        Pool {
            engines: &engines(&script.0),
            game: &game(),
            workers: 3,
            pin: false,
        }
        .run(next, |_| Next::Continue);
    }
}
