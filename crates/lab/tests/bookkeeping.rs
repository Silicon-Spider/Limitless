//! Interrupting, continuing, splitting and merging runs, and when tests end.
//!
//! Nearly all games here are limited by nodes, which makes them the same every
//! time. So runs can be compared pair by pair, down to the last score: whatever
//! happens to a run, it has to have the result that it would have had without
//! disturbance.

#![cfg(unix)]

mod common;

use common::{CHESS, LAB, Room, chess_book, list, text, uint, wait_until};
use std::fs;
use std::time::Duration;

/// Two engines that lose some of their games.
fn two_engines(room: &Room, new: u32, base: u32) {
    room.engine("new", &[&format!("lose:{new}")]);
    room.engine("base", &[&format!("lose:{base}"), "seed:1"]);
}

#[track_caller]
fn assert_same_run(room: &Room, a: &str, b: &str) {
    assert_eq!(room.pairs(a), room.pairs(b));
    assert_eq!(room.result(a), room.result(b));
    // The same report, too, apart from the speed.
    let report = |run: &str| -> Vec<String> {
        let text = room.read(&format!("{run}/report.txt"));
        text.lines()
            .filter(|l| !l.contains("knps") && !l.starts_with("Extra"))
            .map(String::from)
            .collect()
    };
    assert_eq!(report(a), report(b));
}

/// The match that is interrupted, continued and compared below.
const MATCH: &str = "match --max-games 80";

/// Plays a run again and again under conditions that end it early, until it is
/// complete. Returns how often it was ended.
fn play_in_pieces(
    room: &Room,
    command: &str,
    limits: impl Fn(usize) -> String,
    code: i32,
) -> usize {
    let plain = format!("{command} --new restless --base base --out pieces {CHESS}");
    for round in 0..60 {
        let resume = if round > 0 { "--resume" } else { "" };
        let outcome = room.lab_after(
            &limits(round),
            &format!("{plain} --concurrency {} {resume}", 1 + round % 3),
        );
        if outcome.code == 0 {
            return round;
        }
        outcome.expect(code, &[]);
        assert!(outcome.took < Duration::from_secs(30), "it took a rest");
        if code == 130 {
            outcome.expect(130, &["INTERRUPTED", "--resume --out pieces"]);
            assert_eq!(room.verdict("pieces"), "interrupted");
        }
    }
    panic!("the run does not get anywhere");
}

fn undisturbed(room: &Room, command: &str) {
    two_engines(room, 20, 40);
    room.lab(&format!(
        "{command} --new new --base base --out whole {CHESS}"
    ))
    .expect(0, &[]);
}

#[test]
fn a_run_interrupted_by_ctrl_c_continues_where_it_was() {
    let room = Room::new("ctrl-c");
    undisturbed(&room, MATCH);
    room.engine(
        "restless",
        &["lose:20", "run:kill -INT $RUNNER@game=5@move=2"],
    );
    assert!(play_in_pieces(&room, MATCH, |_| ":".into(), 130) > 3);
    assert_same_run(&room, "whole", "pieces");
    // A terminal tells all processes of the job at once.
    fs::remove_dir_all(room.path("pieces")).unwrap();
    room.engine(
        "restless",
        &["lose:20", "run:kill -INT -$RUNNER@game=5@move=2"],
    );
    let run = format!("{MATCH} --new restless --base base --out pieces {CHESS}");
    room.lab_in_terminal(&run).expect(130, &["INTERRUPTED"]);
    room.lab(&format!("{run} --resume --concurrency 40"))
        .expect(0, &["Match complete."]);
    assert_same_run(&room, "whole", "pieces");
    // Nobody wants to wait for an engine that is thinking, let alone hanging.
    fs::remove_dir_all(room.path("pieces")).unwrap();
    let signal = "run:kill -TERM $RUNNER@game=5@move=2";
    room.engine("restless", &["lose:20", signal, "hang@game=5@move=2"]);
    assert!(play_in_pieces(&room, MATCH, |_| ":".into(), 130) > 3);
    assert_same_run(&room, "whole", "pieces");
}

#[test]
fn an_interrupted_test_comes_to_the_same_decision() {
    let room = Room::new("ctrl-c-test");
    let test = "sprt --bounds 0,80";
    undisturbed(&room, test);
    room.engine(
        "restless",
        &["lose:20", "run:kill -INT $RUNNER@game=5@move=2"],
    );
    assert!(play_in_pieces(&room, test, |_| ":".into(), 130) > 3);
    assert_eq!(room.result("whole"), room.result("pieces"));
}

/// When the system goes down, all processes are told to stop, and an engine may be
/// the first one to do so. That is not a crash, which would ruin the run.
#[test]
fn an_engine_that_is_stopped_before_us_has_not_crashed() {
    let room = Room::new("shutdown");
    undisturbed(&room, MATCH);
    let signal = "run:(sleep 0.05; kill -TERM $RUNNER) 2>/dev/null &@game=5@move=2";
    for end in ["crash@game=5@move=2", "exit:7@on=ucinewgame@game=6"] {
        let _ = fs::remove_dir_all(room.path("pieces"));
        room.engine("restless", &["lose:20", signal, end]);
        assert!(play_in_pieces(&room, MATCH, |_| ":".into(), 130) > 3);
        assert_same_run(&room, "whole", "pieces");
    }
}

/// The engines hang in the end, so somebody has to take them along.
#[test]
fn a_run_that_was_killed_continues_where_it_was() {
    let room = Room::new("killed");
    undisturbed(&room, MATCH);
    let signal = "run:kill -KILL $RUNNER@game=5@move=2";
    // Elsewhere nobody would come for an engine that hangs.
    let linux = cfg!(target_os = "linux");
    let end = if linux { "hang" } else { "exit:0" };
    let end = format!("{end}@game=5@move=2");
    room.engine("restless", &["lose:20", signal, &end]);
    assert!(play_in_pieces(&room, MATCH, |_| ":".into(), -9) > 3);
    assert_same_run(&room, "whole", "pieces");
}

/// A limit for the size of files stops the program in the middle of a line, once
/// by a signal and once by an error like that of a full disk.
#[test]
fn half_a_line_in_the_log_does_no_harm() {
    let room = Room::new("half-a-line");
    undisturbed(&room, MATCH);
    room.engine("restless", &["lose:20", "exit:0@on=quit"]);
    let cuts = std::cell::Cell::new(0);
    let limit = |round: usize| {
        let log = fs::read(room.path("pieces/pairs.jsonl")).unwrap_or_default();
        cuts.set(cuts.get() + (log.last().is_some_and(|&b| b != b'\n')) as u32);
        // Blocks of 512 bytes, room for a few more pairs each time.
        format!("ulimit -f {}", 10 * (round + 1))
    };
    const SIGXFSZ: i32 = 25;
    assert!(play_in_pieces(&room, MATCH, limit, -SIGXFSZ) > 3);
    // Now and then the limit happens to be at the end of a line.
    assert!(cuts.get() > 1, "only {} lines were cut", cuts.get());
    assert_same_run(&room, "whole", "pieces");

    // Who gets an error can still take the half line back. Otherwise the next one
    // would be attached to it.
    fs::remove_dir_all(room.path("pieces")).unwrap();
    let limit = |round: usize| format!("trap '' XFSZ; {}", limit(round));
    cuts.set(0);
    assert!(play_in_pieces(&room, MATCH, limit, 4) > 3);
    assert_eq!(cuts.get(), 0, "half a line was left behind");
    assert_same_run(&room, "whole", "pieces");
}

/// If somebody asks for fewer games than before, the run is still the beginning of
/// the schedule and has no gaps.
#[test]
fn a_run_that_gets_shorter_has_no_gaps() {
    let room = Room::new("shorter");
    two_engines(&room, 20, 40);
    let run = format!("--new new --base base {CHESS} --seed 5");
    for (n, (command, step, first)) in [
        ("match", 1, 0),
        ("sprt --bounds 0,1", 1, 0),
        ("match --shard 2/3 --from 4", 3, 5),
    ]
    .into_iter()
    .enumerate()
    {
        let (whole, gaps) = (format!("whole{n}"), format!("gaps{n}"));
        let run = format!("{command} {run}");
        let code = if command.starts_with("sprt") { 2 } else { 0 };
        room.lab(&format!("{run} --max-games 16 --out {whole}"))
            .expect(code, &["Games  16"]);
        // A longer run, interrupted when some of its games were not finished.
        room.lab(&format!("{run} --max-games 40 --out {gaps}"))
            .expect(code, &["Games  40"]);
        let log = room.read(&format!("{gaps}/pairs.jsonl"));
        let missing = [3, 7, 9, 12].map(|k| format!("{{\"pair\":{},", first + step * k));
        let lines = log.split_inclusive('\n');
        let rest = lines.filter(|l| !missing.iter().any(|m| l.starts_with(m)));
        room.write(&format!("{gaps}/pairs.jsonl"), &rest.collect::<String>());
        room.lab(&format!("{run} --max-games 16 --out {gaps} --resume"))
            .expect(code, &["Resuming after 16 pairs."]);
        // The first eight pairs are there, and those that nobody asked for now are
        // still missing.
        let pairs = room.pairs(&gaps);
        let found: Vec<u64> = pairs.keys().map(|i| (i - first) / step).collect();
        let expected: Vec<u64> = (0..20).filter(|k| ![9, 12].contains(k)).collect();
        assert_eq!(found, expected);
        for (i, pair) in room.pairs(&whole) {
            assert_eq!(pairs[&i], pair);
        }
    }
}

#[test]
fn shards_make_up_the_whole_run() {
    let room = Room::new("shards");
    two_engines(&room, 20, 40);
    let run = format!("match --new new --base base {CHESS}");
    room.lab(&format!("{run} --out whole --max-games 60"))
        .expect(0, &["Match complete."]);
    for i in 1..=3 {
        // On another machine the engine may be in another place.
        fs::create_dir(room.path(&format!("machine{i}"))).unwrap();
        for engine in ["new", "base"] {
            let copy = format!("machine{i}/{engine}");
            fs::copy(room.path(engine), room.path(&copy)).unwrap();
        }
        room.lab(&format!(
            "match --new machine{i}/new --base machine{i}/base {CHESS} --name part{i} \
             --shard {i}/3 --max-games 20 --concurrency {i} --out part{i}"
        ))
        .expect(0, &["Match complete.", "Games  20"]);
        let numbers: Vec<u64> = room.pairs(&format!("part{i}")).into_keys().collect();
        let expected: Vec<u64> = (0..10).map(|k| 3 * k + i - 1).collect();
        assert_eq!(numbers, expected);
    }
    for (n, order) in [
        "part1 part2 part3",
        "part3 part1 part2",
        "part2 part3 part1",
    ]
    .iter()
    .enumerate()
    {
        room.lab(&format!("merge {order} --out merged{n}"))
            .expect(0, &["Match complete.", "Games  60"]);
        assert_same_run(&room, "whole", &format!("merged{n}"));
        for file in ["manifest.json", "pairs.jsonl", "report.txt", "result.json"] {
            let file = |n: usize| room.read(&format!("merged{n}/{file}"));
            assert_eq!(file(0), file(n));
        }
    }
    // A shard that is missing is noticed.
    room.lab("merge part3 part1")
        .expect(0, &["10 of the first 30 pairs are missing.", "Games  40"]);
    // Together the parts are a run like any other, which can be continued.
    let longer = "--max-games 80 --resume";
    room.lab(&format!("{run} --out whole {longer}"))
        .expect(0, &["Resuming after 30 pairs.", "Games  80"]);
    room.lab(&format!("{run} --out merged1 {longer}"))
        .expect(0, &["Resuming after 30 pairs.", "Games  80"]);
    assert_same_run(&room, "whole", "merged1");
}

/// Two results for the same pair would leave a choice, and with it a choice of
/// the outcome.
#[test]
fn no_pair_is_counted_twice() {
    let room = Room::new("twice");
    two_engines(&room, 20, 40);
    let run = format!("match --new new --base base {CHESS} --max-games 10");
    room.lab(&format!("{run} --out a --shard 1/2"))
        .expect(0, &[]);
    room.lab(&format!("{run} --out b --shard 2/2"))
        .expect(0, &[]);
    room.lab(&format!("{run} --out c --shard 2/2"))
        .expect(0, &[]);
    room.lab("merge a b --out ab").expect(0, &["Games  20"]);
    for (runs, message) in [
        ("a b a", "pair 0 is in a and again in a"),
        ("b a c", "pair 1 is in b and again in c"),
        ("ab b", "is in ab and again in b"),
        ("b ab", "is in ab and again in b"),
    ] {
        room.lab(&format!("merge {runs} --out no"))
            .expect(4, &[message]);
        assert!(!room.path("no").exists());
    }
    // Nor is a run overwritten by merging.
    let before = room.read("a/pairs.jsonl");
    room.lab("merge a b --out a")
        .expect(4, &["a already contains a run"]);
    assert_eq!(room.read("a/pairs.jsonl"), before);
    room.lab("merge").expect(4, &["merge needs"]);
}

/// Time losses of one machine do not become harmless because the other ones had
/// none.
#[test]
fn a_part_that_is_void_makes_the_whole_void() {
    let room = Room::new("void-part");
    two_engines(&room, 20, 40);
    let run = format!("match --new new --base base {CHESS} --max-games 20");
    for i in [1, 2] {
        room.lab(&format!("{run} --out part{i} --shard {i}/2"))
            .expect(0, &[]);
    }
    // Five of twenty games lost on time. The other part gets much longer.
    let log = room.read("part1/pairs.jsonl");
    let fault = r#""fault":{"engine":0,"kind":"time loss","detail":"used 9 ms of 1 ms"},"white":"#;
    let late: Vec<String> = log
        .lines()
        .enumerate()
        .map(|(i, l)| {
            if i < 5 {
                l.replacen("\"white\":", fault, 1)
            } else {
                l.into()
            }
        })
        .collect();
    room.write("part1/pairs.jsonl", &(late.join("\n") + "\n"));
    let line = room
        .read("part2/pairs.jsonl")
        .lines()
        .next()
        .unwrap()
        .to_string();
    let (_, rest) = line.split_once(',').unwrap();
    let many: Vec<String> = (0..400)
        .map(|i| format!("{{\"pair\":{},{rest}\n", 2 * i + 1))
        .collect();
    room.write("part2/pairs.jsonl", &many.concat());
    room.lab("merge part2").expect(0, &["Games  800"]);
    let text = "in part1, 5 time losses in 20 games (new 5, base 0)";
    room.lab("merge part1 part2 --out both").expect(
        3,
        &["Games  820", "FAULT  new: 5 x time loss", "VOID: ", text],
    );
    assert_eq!(room.verdict("both"), "void");
}

/// Merging and continuing refuse to mix what does not belong together.
#[test]
fn different_runs_are_not_mixed() {
    let room = Room::new("mixing");
    two_engines(&room, 20, 40);
    room.engine("other", &["lose:21"]);
    let classical = chess_book(20).replace("Chess", "Classical");
    room.write("book.txt", &(chess_book(40) + &classical));
    room.write("book2.txt", &(chess_book(41) + &classical));
    let usual = "--new new --base base --book book.txt --variants Chess --tc nodes=100 \
                 --max-games 4 --concurrency 2";
    let part = "--out part --shard 1/2";
    room.lab(&format!("match {usual} {part}")).expect(0, &[]);
    let log = room.read("part/pairs.jsonl");
    for (n, (change, what)) in [
        (
            "--new new --base base",
            ("--new other --base base", "engines"),
        ),
        (
            "--new new --base base",
            ("--new new --base other", "engines"),
        ),
        (
            "--new new --base base",
            ("--new base --base new", "engines"),
        ),
        (
            "--new new",
            ("--new new --new-option Habit=seed:0", "engines"),
        ),
        ("nodes=100", ("nodes=101", "control")),
        ("nodes=100", ("nodes=100 --base-tc nodes=99", "control")),
        ("--tc", ("--margin 31 --tc", "margin_ms")),
        ("--tc", ("--max-plies 399 --tc", "adjudication")),
        ("--tc", ("--no-adjudication --tc", "adjudication")),
        ("--tc", ("--seed 2 --tc", "seed")),
        ("book.txt", ("book2.txt", "book_hash")),
        ("Chess", ("Chess,Classical", "variants")),
        ("Chess", ("Classical", "variants")),
    ]
    .into_iter()
    .enumerate()
    {
        let changed = usual.replace(change, what.0);
        assert_ne!(changed, usual);
        let message = format!("{} differs: ", what.1);
        room.lab(&format!("match {changed} {part} --resume"))
            .expect(4, &["cannot resume part", &message]);
        let other = format!("other{n}");
        room.lab(&format!("match {changed} --out {other} --shard 2/2"))
            .expect(0, &[]);
        for order in [format!("part {other}"), format!("{other} part")] {
            room.lab(&format!("merge {order}"))
                .expect(4, &["is a different test", &message]);
        }
    }
    // A test is not a match, nor a test with other bounds.
    for (n, bounds) in ["0,10", "0,11", "0,10 --alpha 0.06"].iter().enumerate() {
        let run = format!("sprt {usual} --bounds {bounds}");
        room.lab(&format!("{run} --out test{n} --shard 2/2"))
            .expect(0, &[]);
        room.lab(&format!("{run} {part} --resume"))
            .expect(4, &["test differs: "]);
        room.lab("merge test0 part").expect(4, &["test differs: "]);
        if n > 0 {
            room.lab(&format!("merge test0 test{n}"))
                .expect(4, &["test differs: "]);
        }
    }
    // An engine that searches another tree on another machine is not the same.
    let manifest = room.read("part/manifest.json");
    fs::create_dir(room.path("strange")).unwrap();
    for (first, second, code) in [("1", "2", 4), ("1", "null", 0), ("7", "7", 0)] {
        let with =
            |n: &str| manifest.replacen("\"signature\": null", &format!("\"signature\": {n}"), 1);
        room.write("part/manifest.json", &with(first));
        room.write("strange/manifest.json", &with(second));
        room.lab("merge part strange").expect(
            code,
            if code == 4 {
                &["signature differs: 1 against 2"]
            } else {
                &[]
            },
        );
    }
    room.write("part/manifest.json", &manifest);
    for other in ["--shard 2/2", "--shard 1/3", "", "--shard 1/2 --from 2"] {
        room.lab(&format!("match {usual} --out part {other} --resume"))
            .expect(4, &["cannot resume with a different part"]);
    }
    assert_eq!(room.read("part/pairs.jsonl"), log, "the run was touched");
}

#[test]
fn runs_are_continued_only_on_purpose_and_by_one_program() {
    let room = Room::new("continuing");
    two_engines(&room, 20, 40);
    let run = format!("match --new new --base base {CHESS} --max-games 6");
    room.lab(&format!("{run} --out run")).expect(0, &[]);
    let log = room.read("run/pairs.jsonl");
    room.lab(&format!("{run} --out run"))
        .expect(4, &["run already exists; use --resume"]);
    room.lab(&format!("{run} --resume"))
        .expect(4, &["--resume needs --out"]);
    // Nothing is left to do, and nothing is done.
    room.lab(&format!("{run} --out run --resume"))
        .expect(0, &["Resuming after 3 pairs.", "Match complete."]);
    assert_eq!(room.read("run/pairs.jsonl"), log);

    // Damage that is not at the end is not swept under the carpet.
    let damaged = log.replacen("\"moves\"", "\"mov", 1);
    room.write("run/pairs.jsonl", &damaged);
    for command in [
        format!("{run} --out run --resume"),
        "merge run".into(),
        "export run --out games.json".into(),
    ] {
        room.lab(&command).expect(4, &["run/pairs.jsonl line 1: "]);
    }
    assert_eq!(room.read("run/pairs.jsonl"), damaged);
    // Pairs of unknown origin are not made part of a run.
    room.write("run/pairs.jsonl", &log);
    fs::remove_file(room.path("run/manifest.json")).unwrap();
    room.lab(&format!("{run} --out run --resume"))
        .expect(4, &["the manifest that belongs to it is not"]);

    // A second program that continues the run while it is going on would play
    // the same pairs again.
    let command = "$LAB match --new busy --base base --book book.txt --variants Chess \
                   --tc nodes=100 --max-games 6 --out both --resume >second.txt 2>&1; \
                   echo $? >second.code";
    let habit = format!("run:{command}@game=2@move=1@once=mark");
    room.engine("busy", &["lose:20", &habit]);
    room.lab(&format!(
        "match --new busy --base base {CHESS} --max-games 6 --out both"
    ))
    .expect(0, &["Match complete."]);
    assert_eq!(room.read("second.code"), "4\n");
    let answer = room.read("second.txt");
    assert!(answer.contains("both/pairs.jsonl is in use"), "{answer}");
    assert_eq!(room.pairs("both").len(), 3);
}

/// The outcome of a sequential test must be the one that it would have had if
/// the pairs had been played one after the other.
#[test]
fn a_test_ends_at_the_first_crossing_in_the_order_of_the_schedule() {
    let room = Room::new("order");
    two_engines(&room, 15, 40);
    let test = "sprt --base base --book book.txt --variants Chess --tc nodes=100 --bounds 0,80";
    let mut checked = 0;
    for seed in 1..=3 {
        let serial = format!("serial{seed}");
        room.lab(&format!(
            "{test} --new new --seed {seed} --concurrency 1 --out {serial}"
        ))
        .expect(0, &["PASS"]);
        let games = uint(&room.json(&format!("{serial}/result.json")), "games");
        // Played one after the other, there is nothing left over.
        assert_eq!(room.log(&serial).len() as u64, games / 2);

        // Now the worst results take long, so good ones come in first.
        let mut habits = vec!["lose:15".to_string()];
        for pair in room.log(&serial) {
            let lost = |g: &common::json::Json| {
                let white = uint(g, "white") == 0;
                text(g, "result") == if white { "0-1" } else { "1-0" }
            };
            if list(&pair, "games").iter().any(lost) && habits.len() < 4 {
                let opening = text(&pair, "opening").replace(' ', "/");
                habits.push(format!("wait:300@move=1@opening={opening}"));
            }
        }
        assert!(habits.len() > 1, "the new engine has lost nothing");
        let habits: Vec<&str> = habits.iter().map(String::as_str).collect();
        room.engine("slow", &habits);
        let parallel = format!("parallel{seed}");
        let run = format!("{test} --new slow --seed {seed} --concurrency 4 --out {parallel}");
        room.lab(&run).expect(0, &["PASS"]);
        assert_eq!(room.result(&serial), room.result(&parallel));
        let extra = room.log(&parallel).len() as u64 - games / 2;
        let result = room.json(&format!("{parallel}/result.json"));
        assert_eq!(uint(&result, "out_of_turn"), extra);
        checked += (extra > 0) as u32;

        // The log alone says the same, and a decided test is not continued.
        let log = room.read(&format!("{parallel}/pairs.jsonl"));
        room.lab(&format!("merge {parallel} --out again{seed}"))
            .expect(0, &["PASS"]);
        assert_eq!(room.result(&serial), room.result(&format!("again{seed}")));
        room.lab(&format!("{run} --resume")).expect(0, &["PASS"]);
        assert_eq!(room.read(&format!("{parallel}/pairs.jsonl")), log);
    }
    assert!(checked > 0, "results never came in out of order");
}

/// The parts of a test do not stop at results of their own, or there would be
/// gaps in the schedule. Only all of them together have a verdict.
#[test]
fn parts_of_a_test_decide_like_the_whole() {
    let room = Room::new("test-parts");
    two_engines(&room, 15, 40);
    let test = format!("sprt --new new --base base {CHESS} --bounds 0,80");
    room.lab(&format!("{test} --out whole"))
        .expect(0, &["PASS"]);
    let games = uint(&room.json("whole/result.json"), "games");
    // In two waves of three shards each. Alone, a shard of this size would nearly
    // always come to a decision.
    let share = games.min(120);
    let mut parts: Vec<String> = Vec::new();
    for wave in 0..2 {
        for i in 1..=3 {
            let (out, from) = (format!("part-{wave}-{i}"), wave * 3 * share / 2);
            room.lab(&format!(
                "{test} --out {out} --from {from} --shard {i}/3 --max-games {share}"
            ))
            .expect(0, &["Match complete.", "This is a part of the whole"]);
            let numbers: Vec<u64> = room.pairs(&out).into_keys().collect();
            let expected: Vec<u64> = (0..share / 2).map(|k| from + 3 * k + i - 1).collect();
            assert_eq!(numbers, expected);
            parts.insert(0, out);
        }
        room.lab(&format!("merge {} --out merged{wave}", parts.join(" ")))
            .expect(0, &["PASS"]);
        assert_eq!(room.result("whole"), room.result(&format!("merged{wave}")));
    }
    room.lab(&format!("{test} --out no --shard 1/3"))
        .expect(4, &["a part of a test needs --max-games"]);
    room.lab(&format!("{test} --out no --from 5"))
        .expect(4, &["a part of a test needs --max-games"]);
    // A dry run shows whether everything is in order.
    room.lab(&format!("{test} --out dry --shard 1/3 --max-games 0"))
        .expect(0, &["(400 distinct pairs)", "Games  0"]);
}

#[test]
fn verdicts_and_exit_codes() {
    let room = Room::new("verdicts");
    two_engines(&room, 10, 45);
    let options = format!("{CHESS} --bounds 0,80 --ledger ledger.jsonl");
    room.lab(&format!(
        "sprt --new new --base base {options} --name good --out good"
    ))
    .expect(0, &["PASS: ", "SPRT nElo [0, 80]"]);
    room.lab(&format!(
        "sprt --new base --base new {options} --name bad --out bad"
    ))
    .expect(1, &["FAIL: "]);
    // Engines of equal strength that do not play the same.
    room.engine("equal", &["lose:45", "seed:2"]);
    room.lab(&format!(
        "sprt --new equal --base base {options} --name even --out even --max-games 40"
    ))
    .expect(2, &["INCONCLUSIVE: ", "Games  40"]);
    room.engine("broken", &["lose:10", "crash@game=3"]);
    room.lab(&format!(
        "sprt --new broken --base base {options} --name void --out void"
    ))
    .expect(3, &["VOID: ", "engine new: crash: "]);
    room.lab(&format!("sprt --new new --base missing {options} --out no"))
        .expect(4, &["lab sprt: "]);
    // An interrupted test is not one of the tests that were made.
    room.engine("restless", &["lose:10", "run:kill -INT $RUNNER@game=3"]);
    room.lab(&format!(
        "sprt --new restless --base base {options} --name cut --out cut"
    ))
    .expect(130, &["INTERRUPTED"]);
    let ledger = room.read("ledger.jsonl");
    let entries: Vec<(String, String)> = ledger
        .lines()
        .map(|l| common::json::Json::parse(l).unwrap())
        .map(|j| (text(&j, "name").into(), text(&j, "verdict").into()))
        .collect();
    let expected = [
        ("good", "pass"),
        ("bad", "fail"),
        ("even", "inconclusive"),
        ("void", "void"),
    ];
    assert_eq!(entries, expected.map(|(a, b)| (a.into(), b.into())));

    // Looking at a result once more is not another test, but more games are.
    let known = "This result is in ledger.jsonl already.";
    room.lab(&format!(
        "sprt --new new --base base {options} --name good --out good --resume"
    ))
    .expect(0, &["PASS: ", known]);
    room.lab("merge good --ledger ledger.jsonl")
        .expect(0, &["PASS: ", known]);
    assert_eq!(room.read("ledger.jsonl"), ledger);
    room.lab(&format!(
        "sprt --new equal --base base {options} --name even --out even --max-games 44 --resume"
    ))
    .expect(2, &["Games  44"]);
    assert_eq!(room.read("ledger.jsonl").lines().count(), 5);
}

/// Without a clock, a repeated opening gives the same games again. They must not
/// pass for new evidence.
#[test]
fn games_are_not_repeated_as_evidence() {
    let room = Room::new("supply");
    two_engines(&room, 10, 45);
    room.write("small.txt", &chess_book(6));
    let run = "--new new --base base --book small.txt --variants Chess";
    room.lab(&format!("match {run} --tc nodes=9 --max-games 14 --out a"))
        .expect(4, &["only 6 different pairs", "at most --max-games 12"]);
    assert!(!room.path("a").exists());
    room.lab(&format!("match {run} --tc nodes=9 --max-games 12 --out a"))
        .expect(0, &["Games  12"]);
    let mut openings: Vec<String> = room
        .log("a")
        .iter()
        .map(|p| text(p, "opening").to_string())
        .collect();
    openings.sort();
    openings.dedup();
    assert_eq!(openings.len(), 6);
    room.lab(&format!("sprt {run} --tc nodes=9 --bounds 0,1 --out b"))
        .expect(2, &["ends after 12 games at the latest", "INCONCLUSIVE"]);
    let part = format!("sprt {run} --tc nodes=9 --bounds 0,1 --out c --shard 2/4");
    room.lab(&format!("{part} --max-games 6"))
        .expect(4, &["at most --max-games 4"]);
    room.lab(&format!("{part} --max-games 4"))
        .expect(0, &["Games  4 "]);
    // With a clock no two games are alike.
    room.lab(&format!("match {run} --tc 60+1 --max-games 14 --out d"))
        .expect(0, &["Games  14"]);
}

#[test]
fn identical_engines_score_exactly_half() {
    let room = Room::new("self-test");
    let several = ["Chess", "Classical", "Confined_Classical"];
    let books = several.map(|v| chess_book(16).replace("Chess", v));
    room.write("book.txt", &books.concat());
    let options = "--book book.txt --variants Chess,Classical,Confined_Classical --self-test";
    // Random moves, a fair share of lost games, and the real engine, which has
    // to forget everything about earlier games for this to work.
    for (n, (habits, limits)) in [
        (&["random"][..], "--tc nodes=1 --max-games 60"),
        (&["lose:40"], "--tc nodes=1 --max-games 60"),
        (&["real"], "--tc nodes=200 --max-games 12 --max-plies 60"),
        (&["real"], "--tc depth=2 --max-games 12 --max-plies 60"),
    ]
    .into_iter()
    .enumerate()
    {
        let engine = format!("engine{n}");
        room.engine(&engine, habits);
        let run = format!("run{n}");
        room.lab(&format!(
            "match --new {engine} --base {engine} {options} {limits} --out {run}"
        ))
        .expect(0, &["Match complete.", "LOS 50.0%"]);
        let result = room.json(&format!("{run}/result.json"));
        let pairs: Vec<u64> = list(&result, "pairs")
            .iter()
            .filter_map(|n| n.as_u64())
            .collect();
        let all = uint(&result, "games") / 2;
        assert_eq!(pairs, [0, 0, all, 0, 0], "{habits:?}");
        // Not only the results are the same but every single move.
        for pair in room.log(&run) {
            let games = list(&pair, "games");
            assert_eq!(text(&games[0], "moves"), text(&games[1], "moves"));
            assert_ne!(uint(&games[0], "white"), uint(&games[1], "white"));
        }
    }
}

/// Testing an engine against itself by accident costs a day.
#[test]
fn tests_of_nothing_are_refused() {
    let room = Room::new("null-test");
    let run = |new: &str, base: &str, options: &str, out: &str| {
        room.lab(&format!(
            "match --new {new} --base {base} {CHESS} --max-games 2 {options} --out {out}"
        ))
    };
    room.engine("a", &["bench:Chess=10,Core=20"]);
    fs::copy(room.path("a"), room.path("copy")).unwrap();
    for other in ["a", "copy"] {
        run("a", other, "", "no").expect(4, &["the same binary with the same options"]);
        // This is for speedups, where the same binary is a mistake, too.
        run("a", other, "--allow-equal", "no").expect(4, &["use --self-test"]);
        run("a", other, "--self-test", &format!("self-{other}")).expect(0, &[]);
    }
    run("a", "copy", "--new-option Habit=seed:5", "options").expect(0, &[]);
    run("a", "copy", "--base-tc nodes=50", "odds").expect(0, &[]);
    // Another binary that searches the same tree.
    room.engine("b", &["bench:Chess=10,Core=20", "seed:1"]);
    run("b", "a", "", "no").expect(4, &["the same tree to depth 8 (bench 30)"]);
    run("b", "a", "--allow-equal", "equal").expect(0, &["Match complete."]);
    // One that differs only in some variants, and one without a benchmark.
    room.engine("c", &["bench:Chess=10,Core=21"]);
    run("c", "a", "", "core").expect(0, &["the change affects only: Core"]);
    // It may also know other variants.
    room.engine("e", &["bench:Chess=10,New=5,Core=21"]);
    run("e", "a", "", "more").expect(0, &["the change affects only: New, Core\n"]);
    room.engine("d", &[]);
    run("d", "a", "", "unknown").expect(0, &["Match complete."]);
    assert!(!room.path("no").exists());
}

#[test]
fn timed_matches_do_not_disturb_each_other() {
    let room = Room::new("lock");
    room.engine("a", &[]);
    room.engine("b", &["seed:1"]);
    let run = "match --new a --base b --book book.txt --variants Chess --max-games 2";
    // While one match is going on, others are tried.
    let inner = |options: &str| format!("$LAB {run} {options} >>inner.txt 2>&1; echo $? >>codes");
    let commands = [
        inner("--tc 60+1 --out refused"),
        inner("--tc nodes=5 --out untimed"),
        inner("--tc 60+1 --out forced --force"),
    ];
    let habit = format!("run:{}@move=2@once=mark", commands.join("; "));
    room.engine("busy", &[&habit]);
    let outer = "match --new busy --base b --book book.txt --variants Chess --max-games 2";
    room.lab(&format!("{outer} --tc 300+1 --out outer"))
        .expect(0, &["Match complete."]);
    assert_eq!(room.read("codes"), "4\n0\n0\n");
    let answer = room.read("inner.txt");
    assert!(answer.contains("another timed match is running (process "));
    assert!(
        !room.path("refused").exists(),
        "a refused run left a folder"
    );
    room.lab(&format!("{run} --tc 60+1 --out refused"))
        .expect(0, &["Match complete."]);

    // A lock is worth nothing when its owner is dead, however it died, and even
    // if its number belongs to another process now.
    let kill = "run:kill -KILL $RUNNER@move=1";
    room.engine("killer", &[kill]);
    room.lab(&format!(
        "match --new killer --base b {CHESS} --tc 60+1 --max-games 2 --out killed"
    ))
    .expect(-9, &[]);
    room.write("limitless-lab.lock", &std::process::id().to_string());
    room.lab(&format!("{run} --tc 60+1 --out after"))
        .expect(0, &["Match complete."]);
}

/// Machines of different speed can share a test if each one stretches the time by
/// its own factor.
#[test]
fn clocks_are_scaled_to_the_speed_of_the_machine() {
    let room = Room::new("scaling");
    // The fake engine claims to search a million nodes per second.
    room.engine("new", &["bench:Chess=10", "log:new.log"]);
    room.engine("base", &["bench:Chess=11"]);
    let run = "match --new new --base base --book book.txt --variants Chess --tc 40+2 \
               --max-games 2 --concurrency 1";
    room.lab(&format!(
        "{run} --scale-to-nps 250000 --out slow --shard 1/2"
    ))
    .expect(0, &["10+0.5 on 1 threads"]);
    let log = room.read("new.log");
    let go = log.lines().find(|l| l.starts_with("go ")).unwrap();
    assert!(go.ends_with(" winc 500 binc 500"), "{go}");
    let manifest = room.json("slow/manifest.json");
    // What was asked for is on record, not what became of it here.
    let control: Vec<_> = list(&manifest, "control")
        .iter()
        .map(|c| c.as_str())
        .collect();
    assert_eq!(control, [Some("40+2"), Some("40+2")]);
    assert_eq!(uint(&manifest, "nps"), 1_000_000);
    room.lab(&format!(
        "{run} --scale-to-nps 250000 --out other --shard 2/2"
    ))
    .expect(0, &[]);
    room.lab("merge slow other").expect(0, &["Games  4"]);
    room.lab(&format!("{run} --out unscaled --shard 2/2"))
        .expect(0, &["40+2 on 1 threads"]);
    room.lab("merge slow unscaled")
        .expect(4, &["scale_to differs: 250000 against null"]);
}

#[test]
fn mistakes_in_the_command_are_reported_before_anything_happens() {
    let room = Room::new("mistakes");
    two_engines(&room, 0, 0);
    room.write("bad.txt", "Chess\t1,2>1,3 1,7>1,2\n");
    room.write("over.txt", "Chess\t6,2>6,3 5,7>5,5 7,2>7,4 4,8>8,4\n");
    let run = format!("--new new --base base {CHESS} --out no");
    for (command, message) in [
        (format!("match {run}"), "a match needs --max-games"),
        (
            format!("match {run} --max-games x"),
            "--max-games: cannot understand",
        ),
        (
            format!("match {run} --max-games 2 --typo 5"),
            "unknown option --typo",
        ),
        (
            format!("match {run} --max-games 2 --pin=no"),
            "--pin takes no value",
        ),
        (
            format!("match {run} --max-games 2 --seed 9007199254740993"),
            "--seed: 9007199254740993 is too large",
        ),
        (
            format!("match {run} --max-games 2 stray"),
            "unexpected argument \"stray\"",
        ),
        (
            format!("match {run} --max-games 2 --shard 0/3"),
            "use e.g. 1/20 to 20/20",
        ),
        (
            format!("match {run} --max-games 2 --tc 5"),
            "cannot understand time control",
        ),
        (
            format!("match {run} --max-games 2 --option x"),
            "not of the form name=value",
        ),
        (
            format!("match {run} --max-games 2 --variants Chess,Ches"),
            "unknown variant",
        ),
        (
            format!("match {run} --max-games 2 --variants Core"),
            "no openings for Core",
        ),
        (
            format!("match {run} --max-games 2 --book none.txt"),
            "cannot read book none.txt",
        ),
        (
            format!("match {run} --max-games 2 --book bad.txt"),
            "illegal book move 1,7>1,2",
        ),
        (
            format!("match {run} --max-games 2 --book over.txt"),
            "the game is over",
        ),
        (
            format!("sprt {run} --bounds 10,0"),
            "SPRT needs elo0 < elo1",
        ),
        (
            format!("sprt {run} --bounds 5"),
            "--bounds: cannot understand",
        ),
        (
            format!("sprt {run} --alpha 0"),
            "error rates must be positive",
        ),
        (format!("sprt {run} --model elo2"), "unknown model"),
        (
            format!("match --new new {CHESS} --max-games 2"),
            "--base is required",
        ),
        (
            format!("match {run} --max-games 2 --scale-to-nps 9"),
            "for games that are played by the clock",
        ),
        (
            format!("match {run} --max-games 2 --node-clock 9"),
            "--node-clock needs a time control",
        ),
        ("merge nowhere".into(), "cannot read nowhere/manifest.json"),
        (
            "export nowhere --out x.json".into(),
            "cannot read nowhere/manifest.json",
        ),
        ("sport".into(), "unknown command"),
    ] {
        room.lab(&command).expect(4, &[message]);
        assert!(!room.path("no").exists(), "{command}");
    }
    assert!(room.lab("--help").text.contains("Exit codes"));
    assert!(LAB.ends_with("lab"));
}

/// Whoever plays a test again wants a second opinion, not the same games.
#[test]
fn every_run_gets_openings_of_its_own() {
    let room = Room::new("seeds");
    room.engine("a", &["random"]);
    room.engine("b", &["random", "seed:1"]);
    let run = format!("match --new a --base b {CHESS} --max-games 4");
    let words = |out: &'static str| {
        let mut w: Vec<&str> = run.split_whitespace().collect();
        w.extend(["--out", out]);
        w
    };
    let seed = |out: &str| -> u64 {
        let text = room.read(&format!("{out}/manifest.json"));
        let manifest = common::json::Json::parse(&text).unwrap();
        manifest.get("seed").and_then(|s| s.as_u64()).unwrap()
    };
    room.lab_as_it_is(&words("one")).expect(0, &["Games  4"]);
    wait_until("the clock to go on", || {
        let _ = room.lab_as_it_is(&words("two"));
        let other = seed("two") != seed("one");
        if !other {
            fs::remove_dir_all(room.path("two")).unwrap();
        }
        other
    });
    // A run that is continued keeps its seed.
    let mut more = words("one");
    let games = more.iter().position(|w| *w == "--max-games").unwrap();
    more[games + 1] = "8";
    more.push("--resume");
    room.lab_as_it_is(&more)
        .expect(0, &["Resuming after 2 pairs", "Games  8"]);
    // Parts have to agree, so they cannot each choose their own.
    let mut part = words("part");
    part.extend(["--shard", "1/2"]);
    room.lab_as_it_is(&part).expect(4, &["needs --seed"]);
}
