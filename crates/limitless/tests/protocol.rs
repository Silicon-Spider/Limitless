//! Conversations with the engine program.

use std::io::{BufRead, BufReader, Write};
use std::process::{Command, Stdio};

/// Sends everything at once, closes the input and returns the answers.
fn talk(input: &[u8]) -> Vec<String> {
    let mut engine = Command::new(env!("CARGO_BIN_EXE_limitless"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    engine.stdin.take().unwrap().write_all(input).unwrap();
    let out = engine.wait_with_output().unwrap();
    assert!(out.status.success());
    let text = String::from_utf8(out.stdout).unwrap();
    text.lines().map(str::to_string).collect()
}

fn best_moves(answers: &[String]) -> Vec<&str> {
    let moves = answers.iter().filter_map(|l| l.strip_prefix("bestmove "));
    moves.collect()
}

#[test]
fn a_search_is_finished_when_the_input_ends() {
    let answers = talk(b"uci\nisready\nposition variant Classical\ngo depth 3\n");
    assert!(answers.contains(&"uciok".into()));
    assert!(answers.contains(&"readyok".into()));
    assert_eq!(best_moves(&answers).len(), 1);
}

/// Names of players are written in all sorts of encodings and may contain words
/// that mean something elsewhere.
#[test]
fn tags_do_no_harm() {
    let mate = "w K0,0|k5,1|R8,0|R9,2|Q4,7";
    let mut input = Vec::new();
    for name in [&b"J\xe9r\xf4me"[..], b"Queen moves only"] {
        input.extend_from_slice(b"position icn [White \"");
        input.extend_from_slice(name);
        input.extend_from_slice(format!("\"] {mate}\ngo depth 2\n").as_bytes());
    }
    let answers = talk(&input);
    assert_eq!(best_moves(&answers).len(), 2, "{answers:?}");
    assert!(!answers.iter().any(|l| l.contains("error")), "{answers:?}");
}

/// On an open board there is no end to counting.
#[test]
fn only_finite_boards_are_counted() {
    let answers = talk(
        b"position variant CoaIP_HO\nperft 1\nposition variant Classical\nperft 1\n\
          position variant Chess\nperft 3\n",
    );
    let errors = answers.iter().filter(|l| l.contains("borders all around"));
    assert_eq!(errors.count(), 2, "{answers:?}");
    let last = answers.last().unwrap();
    assert!(last.starts_with("8902 nodes"), "{answers:?}");
}

#[test]
fn mistakes_are_reported_and_a_search_is_always_answered() {
    let answers = talk(b"position variant Nonsense\nponder\ngo dept 7\n");
    let errors = answers
        .iter()
        .filter(|l| l.starts_with("info string error"));
    assert_eq!(errors.count(), 3, "{answers:?}");
    assert_eq!(best_moves(&answers).len(), 1);
}

/// A search without a limit runs until it is stopped, even if there is nothing left
/// to search, and does not keep the engine from answering.
#[test]
fn an_endless_search_waits_for_stop() {
    let mut engine = Command::new(env!("CARGO_BIN_EXE_limitless"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = engine.stdin.take().unwrap();
    let mut lines = BufReader::new(engine.stdout.take().unwrap())
        .lines()
        .map(|l| l.unwrap());
    // Mate in one on a small board; the tree is finished in no time.
    writeln!(
        input,
        "position icn w 0/100 1 1,8,1,8 K6,7|Q1,6|k8,8\ngo infinite"
    )
    .unwrap();
    std::thread::sleep(std::time::Duration::from_millis(300));
    writeln!(input, "isready").unwrap();
    let answer = lines
        .by_ref()
        .find(|l| !l.starts_with("info depth"))
        .unwrap();
    assert_eq!(answer, "readyok");
    writeln!(input, "stop").unwrap();
    let answer = lines
        .by_ref()
        .find(|l| !l.starts_with("info depth"))
        .unwrap();
    assert!(answer.starts_with("bestmove "), "{answer}");
    drop(input);
    assert!(engine.wait().unwrap().success());
}

/// The last line about the search belongs to the move that is played.
#[test]
fn the_last_report_is_about_the_best_move() {
    let mut input = String::new();
    let variants = ["Classical", "Core", "Space", "Palace", "Knightline"];
    for variant in variants {
        for nodes in [700, 1900, 3100, 5300] {
            input += &format!("position variant {variant}\ngo nodes {nodes}\n");
        }
    }
    let answers = talk(input.as_bytes());
    let mut searches = 0;
    for (i, line) in answers.iter().enumerate() {
        if let Some(best) = line.strip_prefix("bestmove ") {
            let (_, pv) = answers[i - 1].split_once(" pv ").unwrap();
            assert_eq!(pv.split(' ').next(), Some(best));
            searches += 1;
        }
    }
    assert_eq!(searches, 4 * variants.len());
}

#[test]
fn limits_are_understood_however_they_are_written() {
    // A tab, a clock that is set anew after a few moves, and a missing clock.
    let answers = talk(
        b"go\tdepth 2\n  go   nodes 100\ngo wtime 300 btime 300 movestogo 2\n\
          position variant Classical moves 5,2>5,4\ngo wtime 1000\n",
    );
    assert_eq!(best_moves(&answers).len(), 4, "{answers:?}");
    let errors: Vec<_> = answers.iter().filter(|l| l.contains("error")).collect();
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert!(errors[0].contains("clock of the side to move"));
}

/// If nodes are the measure of time, every search takes as long as the one before.
#[test]
fn time_can_be_measured_in_nodes() {
    let position = "position variant Core\n";
    let mut input = String::from("setoption name Nodes per ms value 50\n");
    for go in [
        "go wtime 9000 btime 9000 winc 90 binc 90",
        "go movetime 100",
    ] {
        for _ in 0..2 {
            input += &format!("ucinewgame\n{position}{go}\n");
        }
    }
    let answers = talk(input.as_bytes());
    let number = |line: &str, name: &str| -> u64 {
        let mut words = line.split(' ').skip_while(|w| *w != name);
        words.nth(1).unwrap().parse().unwrap()
    };
    let last: Vec<(u64, u64)> = (1..answers.len())
        .filter(|&i| answers[i].starts_with("bestmove"))
        .map(|i| {
            (
                number(&answers[i - 1], "nodes"),
                number(&answers[i - 1], "time"),
            )
        })
        .collect();
    assert_eq!(last.len(), 4);
    assert_eq!((last[0], last[2]), (last[1], last[3]));
    for (nodes, time) in &last {
        assert_eq!(nodes / 50, *time);
    }
    // 100 ms less the overhead of 10.
    assert!((4500..5000).contains(&last[2].0), "{last:?}");
}
