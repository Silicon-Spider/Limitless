//! A pool of workers that play pairs of games.
//!
//! All decisions are made on the calling thread: it hands out tasks and
//! receives finished pairs, one at a time. Tools with feedback, such as SPSA,
//! can therefore keep their state in plain variables.

use crate::engine::{Engine, EngineConfig};
use crate::game::{Fault, FaultKind, Game, GameConfig, Pair, play_game};
use crate::openings::Opening;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;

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
    /// Start nothing new, but let running pairs finish: dropping them would
    /// favour results that come in quickly.
    Drain,
    /// Stop at once.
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
            let mut draining = false;
            while running > 0 {
                let message = inbox.recv_timeout(std::time::Duration::from_millis(200));
                if was_interrupted() {
                    stop.store(true, Ordering::Relaxed);
                    draining = true;
                }
                let (worker, pair) = match message {
                    Ok(m) => m,
                    Err(mpsc::RecvTimeoutError::Timeout) => continue,
                    Err(mpsc::RecvTimeoutError::Disconnected) => break,
                };
                running -= 1;
                if let Some(pair) = pair {
                    match done(pair) {
                        Next::Continue => {}
                        Next::Drain => draining = true,
                        Next::Abort => {
                            draining = true;
                            stop.store(true, Ordering::Relaxed);
                        }
                    }
                }
                if draining {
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
            let pair = self.play_pair(id, &mut engines, &task, stop);
            if results.send((id, pair)).is_err() {
                return;
            }
        }
    }

    fn play_pair(
        &self,
        id: usize,
        engines: &mut Option<[Engine; 2]>,
        task: &Task,
        stop: &AtomicBool,
    ) -> Option<Pair> {
        let mut pair = Pair {
            index: task.index,
            opening: task.opening.clone(),
            games: Vec::new(),
        };
        for white in [task.first_white, 1 - task.first_white] {
            let ready = match engines {
                Some(e) => e,
                None => match self.start(id) {
                    Ok(e) => engines.insert(e),
                    Err((engine, detail)) => {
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

    fn start(&self, id: usize) -> Result<[Engine; 2], (usize, String)> {
        let core = self.pin.then_some(id);
        let a = Engine::start(&self.engines[0], core).map_err(|e| (0, e.to_string()))?;
        let b = Engine::start(&self.engines[1], core).map_err(|e| (1, e.to_string()))?;
        Ok([a, b])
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
