//! Conversations with the engine program.

use std::io::Write;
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
