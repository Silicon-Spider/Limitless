//! What the match runner does when engines misbehave.
//!
//! The rules: an engine that is late or silent loses the game, one that crashes
//! or plays an illegal move ruins the whole run, and in any case the report says
//! which engine it was and what it did. Nothing an engine does may block, crash
//! or mislead the runner.

#![cfg(unix)]

mod common;

use common::{CHESS, Outcome, Room, list, text, uint};
use std::time::Duration;

/// Generous, because healthy engines must not be late on a busy machine. An
/// engine is given up on five seconds after its time, that is after 6.2 seconds.
const TIMED: &str = "--book book.txt --variants Chess --tc movetime=0.2 --margin 1000 --force";

/// The faults of a run: engine, kind, detail, result and length of the game.
fn faults(room: &Room, run: &str) -> Vec<(u64, String, String, String, usize)> {
    let mut found = Vec::new();
    for pair in room.log(run) {
        for game in list(&pair, "games") {
            if let Some(f) = game.get("fault") {
                let result = format!("{} {}", text(game, "result"), text(game, "reason"));
                found.push((
                    uint(f, "engine"),
                    text(f, "kind").to_string(),
                    text(f, "detail").to_string(),
                    result,
                    list(game, "ms").len(),
                ));
            }
        }
    }
    found
}

/// Checks a run that was ruined in the first pair.
#[track_caller]
fn ruined(room: &Room, outcome: &Outcome, engine: usize, kind: &str, detail: &str) {
    let name = ["new", "base"][engine];
    let culprit = format!("engine {name}: {kind}: ");
    outcome.expect(3, &["VOID: a pair was ruined: pair 0, Chess, ", &culprit]);
    outcome.expect(3, &[&format!("FAULT  {name}: 1 x {kind}")]);
    let faults = faults(room, "run");
    assert_eq!(faults.len(), 1, "{faults:?}");
    let (e, k, d, ..) = &faults[0];
    assert_eq!((*e, k.as_str()), (engine as u64, kind));
    assert!(d.contains(detail), "{detail:?} is not in {d:?}");
    // The pair is recorded but does not count.
    let result = room.json("run/result.json");
    assert_eq!(text(&result, "verdict"), "void");
    assert_eq!(
        (uint(&result, "games"), uint(&result, "void_pairs")),
        (0, 1)
    );
    assert!(room.read("run/report.txt").contains(&culprit));
}

/// The numbers in "used 1300 ms of 1000 ms".
fn used_of(detail: &str) -> (u64, u64) {
    let number = |i: usize| detail.split(' ').nth(i).and_then(|w| w.parse().ok());
    let both = number(1).zip(number(4));
    both.unwrap_or_else(|| panic!("no times in {detail:?}"))
}

/// Plays with one engine that has a bad habit.
fn play(room: &Room, engine: usize, habits: &[&str], options: &str) -> Outcome {
    let _ = std::fs::remove_dir_all(room.path("run"));
    room.engine("bad", habits);
    room.engine("good", &[]);
    let roles = ["--new bad --base good", "--new good --base bad"][engine];
    room.lab(&format!("match {roles} --out run {options}"))
}

const ONE_BY_ONE: &str =
    "--book book.txt --variants Chess --tc nodes=100 --max-games 8 --concurrency 1";

#[test]
fn moves_against_the_rules_ruin_the_run() {
    let room = Room::new("illegal");
    for (habit, shown) in [
        ("illegal", ">"),
        ("say:e2e4", "\"e2e4\" in "),
        ("say:(none)", "\"(none)\" in "),
        ("say:", "empty bestmove"),
        ("say:0,0>0,0", "\"0,0>0,0\" in "),
        ("say:5,4>5,6", "\"5,4>5,6\" in "),
        // One of the opponent's pieces.
        ("say:8,7>8,6", "\"8,7>8,6\" in "),
        ("say:1,1>1,1", "\"1,1>1,1\" in "),
        // Numbers that no program likes.
        ("say:4,1>9223372036854775807,1", "9223372036854775807"),
        ("say:-9223372036854775808,1>1,1", "-9223372036854775808"),
        ("say:4,1>99999999999999999999999999,5", "9999999999"),
        ("say:4,1>5,5=Q", "\"4,1>5,5=Q\" in "),
        ("say:∞,1>2,2", "\"∞,1>2,2\" in "),
    ] {
        for engine in [0, 1] {
            let habit = format!("{habit}@move=2");
            let outcome = play(&room, engine, &[&habit], ONE_BY_ONE);
            ruined(&room, &outcome, engine, "illegal move", shown);
        }
        let (.., result, plies) = &faults(&room, "run")[0];
        assert!(result.ends_with(" Aborted"), "{result}");
        assert!((2..=3).contains(plies), "{plies} moves before the fault");
        // The position is there for whoever has to look into it.
        if !shown.starts_with("empty") {
            assert!(faults(&room, "run")[0].2.contains("K5,1"));
        }
    }
    // A move of any length is shown, but not all of it.
    let habit = format!("say:{}", "x".repeat(50_000));
    let outcome = play(&room, 0, &[&habit], ONE_BY_ONE);
    ruined(&room, &outcome, 0, "illegal move", &"x".repeat(100));
    assert!(faults(&room, "run")[0].2.len() < 1000);
}

#[test]
fn engines_that_die_ruin_the_run() {
    let room = Room::new("dying");
    for (habit, shown) in [
        ("exit:0", "ended (exit status: 0)"),
        ("exit:3@move=2", "ended (exit status: 3)"),
        ("crash@move=3", "ended (signal: 6"),
        ("panic:index out of bounds@move=2", "index out of bounds"),
        ("exit:4@on=ucinewgame", "ended (exit status: 4)"),
        ("exit:5@on=isready@game=2", "ended (exit status: 5)"),
        // Not dead, but as good as dead.
        ("close@move=2", "closed the connection"),
    ] {
        let engine = habit.len() % 2;
        let outcome = play(&room, engine, &[habit], ONE_BY_ONE);
        ruined(&room, &outcome, engine, "crash", shown);
        outcome.expect(3, &[shown]);
    }
}

#[test]
fn engines_that_do_not_start_ruin_the_run() {
    let room = Room::new("not-starting");
    for (habit, shown) in [
        (
            "exit:7@on=uci",
            "no UCI handshake (engine ended (exit status: 7))",
        ),
        ("crash@on=uci", "no UCI handshake (engine ended (signal: 6"),
        (
            "exit:0@on=isready",
            "no UCI handshake (engine ended (exit status: 0))",
        ),
    ] {
        for engine in [0, 1] {
            let outcome = play(&room, engine, &[habit], ONE_BY_ONE);
            ruined(&room, &outcome, engine, "crash", shown);
        }
    }
    // Files that are no programs.
    room.engine("good", &[]);
    room.write("text", "no program");
    room.script("bad", "exec ./no-such-file");
    for (new, shown) in [("text", "ermission denied"), ("bad", "exit status: 127")] {
        let _ = std::fs::remove_dir_all(room.path("run"));
        let outcome = room.lab(&format!(
            "match --new {new} --base good --out run {ONE_BY_ONE}"
        ));
        ruined(&room, &outcome, 0, "crash", "cannot start engine: ");
        outcome.expect(3, &[shown]);
    }
}

#[test]
fn a_greeting_that_never_comes_is_given_up_on() {
    let room = Room::new("no-greeting");
    let outcome = play(&room, 1, &["hang@on=uci"], ONE_BY_ONE);
    ruined(&room, &outcome, 1, "crash", "no answer within 20.0 s");
}

#[test]
fn a_benchmark_without_end_is_given_up_on() {
    let room = Room::new("bench");
    let outcome = play(&room, 0, &["hang@on=bench"], ONE_BY_ONE);
    outcome.expect(0, &["Match complete."]);
    // One that talks nonsense is not even waited for.
    let outcome = play(&room, 0, &["flood@on=bench"], ONE_BY_ONE);
    outcome.expect(0, &["Match complete."]);
    let outcome = play(&room, 0, &["flood:Chess 5\n@on=bench"], ONE_BY_ONE);
    outcome.expect(0, &["Match complete."]);
    assert!(outcome.took < Duration::from_secs(15), "{:?}", outcome.took);
}

#[test]
fn a_silent_engine_loses_and_is_replaced() {
    let room = Room::new("silent");
    let habit = "hang@move=2@once=mark";
    let outcome = play(&room, 0, &[habit], &format!("{TIMED} --max-games 6"));
    outcome.expect(
        0,
        &["Match complete.", "FAULT  new: 1 x no answer", "Games  6"],
    );
    let faults = faults(&room, "run");
    assert_eq!(faults.len(), 1);
    let (engine, kind, detail, result, _) = &faults[0];
    assert_eq!((*engine, kind.as_str()), (0, "no answer"));
    assert_eq!(detail, "no answer within 6.2 s");
    assert!(result.ends_with(" Time forfeit"), "{result}");
    // It is the only game that did not end in a draw.
    let result = room.json("run/result.json");
    let wdl: Vec<_> = list(&result, "wdl").iter().map(|n| n.as_u64()).collect();
    assert_eq!(wdl, [Some(0), Some(5), Some(1)]);
}

/// How long an engine is waited for depends on its own clock, not on that of the
/// opponent.
#[test]
fn patience_goes_by_the_clock_of_the_silent_engine() {
    let room = Room::new("patience");
    let options = "--book book.txt --variants Chess --tc 1+0 --base-tc 300+0 --margin 0 --force \
                   --max-games 2 --concurrency 1";
    let outcome = play(&room, 0, &["hang@move=1@once=mark"], options);
    outcome.expect(0, &["FAULT  new: 1 x no answer"]);
    assert_eq!(faults(&room, "run")[0].2, "no answer within 6.0 s");
}

#[test]
fn a_second_silent_game_ends_the_run() {
    let room = Room::new("silent-twice");
    let habits = ["hang@move=2@once=mark1", "hang@move=1@once=mark2"];
    let options = format!("{TIMED} --max-games 400 --concurrency 2");
    let outcome = play(&room, 1, &habits, &options);
    outcome.expect(3, &["VOID: no answer in 2 games (new 0, base 2)"]);
    assert_eq!(room.verdict("run"), "void");
    assert!(room.log("run").len() < 200, "the run went on for no reason");
}

/// Little memory: 500 MB of address space. The setting for the C library keeps
/// it from reserving a lot of that for every thread.
const LITTLE_MEMORY: &str = "export MALLOC_ARENA_MAX=1; ulimit -v 500000";

/// An engine that keeps the runner busy with output has not answered either,
/// and it must not fill the memory with it.
#[test]
fn talking_without_end_is_no_answer() {
    let room = Room::new("flood");
    room.engine(
        "bad",
        &["flood@move=2@once=mark1", "flood:x@move=1@once=mark2"],
    );
    room.engine("good", &[]);
    let outcome = room.lab_after(
        LITTLE_MEMORY,
        &format!("match --new bad --base good --out run {TIMED} --max-games 400 --concurrency 2"),
    );
    outcome.expect(3, &["VOID: no answer in 2 games (new 2, base 0)"]);
    assert!(
        faults(&room, "run")
            .iter()
            .all(|f| f.2 == "no answer within 6.2 s")
    );
}

#[test]
fn an_engine_may_talk_all_the_time_if_it_answers() {
    let room = Room::new("chatter");
    room.engine("bad", &["chatter@on=uci"]);
    // While the opponent thinks, nobody reads what the other one says.
    room.engine("good", &["wait:1500@move=2@once=mark"]);
    let outcome = room.lab_after(
        LITTLE_MEMORY,
        &format!("match --new bad --base good --out run {CHESS} --max-games 4"),
    );
    outcome.expect(0, &["Match complete.", "Games  4"]);
    assert!(faults(&room, "run").is_empty());
}

#[test]
fn garbage_and_strange_numbers_do_no_harm() {
    let room = Room::new("garbage");
    for habits in [
        &["noise"][..],
        &["noise@on=uci", "noise@on=isready"],
        &["stderr:2000@move=1"],
        &["score:cp -2147483648"],
        &["score:cp 2147483647"],
        &["score:mate -2147483648"],
        &["score:mate 2147483647"],
        &["score:mate 0"],
        &["score:cp 99999999999999999999"],
        &["score:nonsense"],
        &["score:"],
        // Engines that do not want to leave are thrown out.
        &["hang@on=quit"],
        &["noise@on=quit", "exit:9@on=quit"],
    ] {
        let outcome = play(&room, 0, habits, ONE_BY_ONE);
        outcome.expect(0, &["Match complete.", "Games  8 : +0 =8 -0"]);
        assert!(faults(&room, "run").is_empty(), "{habits:?}");
    }
}

/// Killing a script must not leave the engine behind that it has started.
#[test]
fn engines_behind_scripts_are_ended_too() {
    let room = Room::new("wrapped");
    let fake = common::fake_engine(&["hang@on=quit"]);
    room.script("wrapped", &format!("{fake}\necho done >&2"));
    room.engine("good", &[]);
    let outcome = room.lab(&format!(
        "match --new wrapped --base good --out run {ONE_BY_ONE}"
    ));
    outcome.expect(0, &["Match complete."]);
}

#[test]
fn late_answers_lose_games_and_too_many_ruin_the_run() {
    let room = Room::new("late");
    let options = format!("{TIMED} --max-games 8 --concurrency 4");
    let outcome = play(&room, 0, &["wait:2500@move=2@once=mark"], &options);
    outcome.expect(
        0,
        &["Match complete.", "FAULT  new: 1 x time loss", "Games  8"],
    );
    let (engine, kind, detail, result, _) = faults(&room, "run").remove(0);
    assert_eq!((engine, kind.as_str()), (0, "time loss"));
    let (used, limit) = used_of(&detail);
    assert!(used >= 2500 && limit == 200, "{detail}");
    assert!(result.ends_with(" Time forfeit"), "{result}");

    let outcome = play(&room, 1, &["wait:2500@move=2"], &options);
    outcome.expect(3, &["VOID: 8 time losses in 8 games (new 0, base 8)"]);
    assert_eq!(room.verdict("run"), "void");
}

#[test]
fn a_clock_runs_down() {
    let room = Room::new("clock");
    let options = "--book book.txt --variants Chess --tc 3+0.2 --base-tc 90+0 --margin 100 --force \
                   --max-games 2 --concurrency 2";
    let outcome = play(&room, 0, &["wait:900"], options);
    outcome.expect(0, &["FAULT  new: 2 x time loss"]);
    let pair = &room.log("run")[0];
    for game in list(pair, "games") {
        let (used, left) = used_of(text(game.get("fault").unwrap(), "detail"));
        // All moves have been made with a time that is on record, the last one
        // excepted. The first of them was White's.
        let first = 1 - (uint(game, "white") == 0) as usize;
        let times = list(game, "ms").iter().map(|ms| ms.as_u64().unwrap());
        let own: Vec<u64> = times.skip(first).step_by(2).collect();
        let clock = own
            .iter()
            .fold(3000, |t: u64, ms| t.saturating_sub(*ms) + 200);
        // Every time on record was rounded down.
        assert!((left..=left + 1 + own.len() as u64).contains(&clock));
        assert!(own.iter().all(|&ms| ms >= 900) && used >= left + 100);
        assert!(own.len() <= 4, "{own:?}");
    }
}

/// Each engine must be told its own options and its own clock, whichever colour
/// it has.
#[test]
fn options_and_limits_reach_the_right_engine() {
    let room = Room::new("options");
    room.engine("a", &["log:a.log"]);
    room.engine("b", &["log:b.log"]);
    let game = "--book book.txt --variants Chess --max-games 8 --concurrency 1 --force";
    for (role, culprit) in [("new", 0), ("base", 1)] {
        let _ = std::fs::remove_dir_all(room.path("run"));
        let outcome = room.lab(&format!(
            "match --new a --base b --out run {game} --tc nodes=5 --{role}-option Habit=illegal@move=2"
        ));
        ruined(&room, &outcome, culprit, "illegal move", ">");
    }
    // A misspelt option would silently make this a test of something else.
    let outcome = room.lab(&format!(
        "match --new a --base b --out typo {game} --tc nodes=5 --base-option Habbit=illegal"
    ));
    outcome.expect(3, &["engine base", "there is no option \"Habbit\""]);
    // The same goes for a value that the engine cannot use.
    room.engine("real", &["real"]);
    let outcome = room.lab(&format!(
        "match --new real --base b --out value {game} --tc nodes=5 --new-option Hash=64MB"
    ));
    outcome.expect(
        3,
        &["engine new", "option Hash needs a number, got \"64MB\""],
    );

    // Time odds: every engine has its own clock, and knows the other one's.
    for name in ["a.log", "b.log"] {
        std::fs::remove_file(room.path(name)).unwrap();
    }
    let clocks = "--tc 40+0.5 --base-tc 80+2 --option Habit=seed:3";
    let outcome = room.lab(&format!(
        "match --new a --base b --out odds {game} {clocks}"
    ));
    outcome.expect(0, &["Match complete."]);
    for (log, own, own_inc, other, other_inc) in [
        ("a.log", 40_000, 500, 80_000, 2_000),
        ("b.log", 80_000, 2_000, 40_000, 500),
    ] {
        let log = room.read(log);
        assert!(log.contains("setoption name Habit value seed:3\nisready\n"));
        let mut games = log.split("ucinewgame\n").skip(1);
        for game in games.by_ref() {
            let position = game.lines().find(|l| l.starts_with("position ")).unwrap();
            let moves = position.split_once(" moves ").unwrap().1;
            let white = moves.split_whitespace().count() % 2 == 0;
            let go = game.lines().find(|l| l.starts_with("go ")).unwrap();
            let words: Vec<&str> = go.split_whitespace().collect();
            let number = |i: usize| words[i].parse::<i64>().unwrap();
            let shape = [words[1], words[3], words[5], words[7]];
            assert_eq!(shape, ["wtime", "btime", "winc", "binc"], "{go}");
            let (mine, yours) = if white { (0, 1) } else { (1, 0) };
            let (time, inc) = ([number(2), number(4)], [number(6), number(8)]);
            assert_eq!((time[mine], inc[mine]), (own, own_inc), "{go}");
            assert_eq!(inc[yours], other_inc, "{go}");
            // The opponent may have made a move already.
            let spent = other + if white { 0 } else { other_inc } - time[yours];
            assert!((0..5_000).contains(&spent), "{go}");
        }
    }
}

#[test]
fn a_misleading_engine_does_not_win_by_claiming_to() {
    let room = Room::new("boasting");
    let options = format!("{CHESS} --max-games 40");
    play(&room, 0, &["score:cp 5000"], &options).expect(0, &["+0 =40 -0"]);
    play(&room, 0, &["score:mate 1"], &options).expect(0, &["+0 =40 -0"]);
    // The same in games that are cut off.
    play(
        &room,
        0,
        &["score:cp 5000"],
        &format!("{options} --max-plies 6"),
    )
    .expect(0, &["+0 =40 -0", "Maximum moves reached 40"]);
}

/// With `--pin`, both engines of a game share a processor and leave the others
/// alone.
#[test]
#[cfg(target_os = "linux")]
fn engines_can_be_tied_to_a_processor() {
    let room = Room::new("pinned");
    let ask = "run:grep Cpus_allowed_list: /proc/self/status >>processors@move=1";
    room.engine("new", &[ask]);
    room.engine("base", &[ask, "seed:1"]);
    let run = format!("match --new new --base base --max-games 4 {CHESS} --concurrency 1");
    let asked = |options: &str| {
        let _ = std::fs::remove_file(room.path("processors"));
        room.lab(&format!("{run} {options}"))
            .expect(0, &["Match complete."]);
        let answers = room.read("processors");
        let mut answers: Vec<String> = answers.lines().map(String::from).collect();
        assert_eq!(answers.len(), 8);
        answers.dedup();
        answers
    };
    let free = asked("--out free");
    // Somebody may have restricted ourselves.
    if free[0].contains("\t0-") {
        assert_eq!(asked("--pin --out pinned"), ["Cpus_allowed_list:\t0"]);
    }
}
