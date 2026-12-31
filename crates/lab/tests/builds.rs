//! Engines made from git revisions.
//!
//! A test means nothing if one of the engines is not what it is said to be. The
//! tests here have a small repository of their own and a compiler that does not
//! take long: the source of an engine is a shell script, and to build it is to
//! copy it.

#![cfg(unix)]

mod common;

use common::json::Json;
use common::{CHESS, Outcome, Room, list, text};
use std::fs;
use std::process::Command;

const SOURCE: &str = "crates/limitless/engine.sh";

/// What stands in for `cargo`. It writes down what it is asked to do.
const COMPILER: &str = r#"
out=$CARGO_TARGET_DIR/release/limitless
mkdir -p "$CARGO_TARGET_DIR/release"
mkdir "$CARGO_TARGET_DIR/busy" || echo overlap >>"$ROOM/builds"
sleep 0.2
echo "$LIMITLESS_COMMIT ${PWD##*/} $*" >>"$ROOM/builds"
echo "exit 9" >"$out"
if grep -q "syntax error" crates/limitless/engine.sh; then
  echo "error: expected one of 1000 tokens" >&2
  rmdir "$CARGO_TARGET_DIR/busy"
  exit 101
fi
cp crates/limitless/engine.sh "$out"
chmod +x "$out"
rmdir "$CARGO_TARGET_DIR/busy"
"#;

struct Repository {
    room: Room,
}

impl Repository {
    fn new(name: &str) -> Repository {
        let room = Room::new(name);
        fs::create_dir(room.path("bin")).unwrap();
        fs::create_dir_all(room.path(SOURCE).parent().unwrap()).unwrap();
        room.script("bin/cargo", COMPILER);
        room.write("Cargo.toml", "");
        let repository = Repository { room };
        repository.git("init --quiet");
        repository
    }

    fn git(&self, args: &str) -> String {
        let author = ["-c", "user.name=test", "-c", "user.email=test"];
        let out = Command::new("git")
            .args(author)
            .args(["-c", "commit.gpgsign=false"])
            .args(args.split(' '))
            .current_dir(self.room.path(""))
            .output()
            .unwrap();
        let error = String::from_utf8_lossy(&out.stderr);
        assert!(out.status.success(), "git {args}: {error}");
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    }

    /// Changes the engine without a commit.
    fn edit(&self, habits: &[&str]) {
        self.room.engine(SOURCE, habits);
    }

    /// Commits everything. Returns the beginning of the name of the commit.
    fn commit(&self, message: &str) -> String {
        self.git("add crates Cargo.toml");
        self.git(&format!("commit --quiet --allow-empty -m {message}"));
        self.git("rev-parse HEAD")[..10].to_string()
    }

    fn lab(&self, args: &str) -> Outcome {
        let environment = "export ROOM=\"$PWD\" PATH=\"$PWD/bin:$PATH\"";
        self.room.lab_after(environment, args)
    }

    /// Plays two pairs. Returns what the engines are called and their hashes.
    fn play(&self, new: &str, base: &str, out: &str, result: &str) -> [(String, String); 2] {
        let engines = format!("--new {new} --base {base} --out {out}");
        self.lab(&format!("match {engines} {CHESS} --max-games 4"))
            .expect(0, &[result]);
        let manifest = self.room.json(&format!("{out}/manifest.json"));
        let entry = |e: &Json| (text(e, "label").to_string(), text(e, "hash").to_string());
        let engines: Vec<_> = list(&manifest, "engines").iter().map(entry).collect();
        engines.try_into().unwrap()
    }

    fn builds(&self) -> Vec<String> {
        let log = self.room.read("builds");
        log.lines().map(String::from).collect()
    }

    /// Checkouts of old revisions must not pile up.
    fn is_tidy(&self) -> bool {
        self.git("worktree list").lines().count() == 1
            && fs::read_dir(self.room.path("runs")).unwrap().all(|e| {
                !e.unwrap()
                    .file_name()
                    .to_string_lossy()
                    .contains("worktree")
            })
    }
}

/// An engine that always loses to one without habits.
const BAD: [&str; 1] = ["lose:100"];

#[test]
fn revisions_are_built_once_and_are_what_they_are_called() {
    let r = Repository::new("revisions");
    r.edit(&BAD);
    let bad = r.commit("bad");
    r.edit(&[]);
    let good = r.commit("good");
    let engines = r.play("HEAD", "HEAD~1", "a", "+4 =0 -0");
    assert_eq!([&engines[0].0, &engines[1].0], [&good, &bad]);
    let builds = r.builds();
    assert_eq!(builds.len(), 2, "{builds:?}");
    for (build, commit) in builds.iter().zip([&good, &bad]) {
        let expected = format!("{commit} worktree-{commit}-");
        assert!(build.starts_with(&expected), "{builds:?}");
        let how = "build --release --locked -p limitless --bin limitless";
        assert!(build.ends_with(how), "{builds:?}");
    }
    assert!(r.is_tidy());

    // By another name, in the other direction, and without a compiler.
    let again = r.play(&bad, "HEAD", "b", "+0 =0 -4");
    assert_eq!([&again[1], &again[0]], [&engines[0], &engines[1]]);
    assert_eq!(r.builds(), builds);

    // A commit that does not touch the engine is the same engine.
    r.room.write("README.md", "Read me.");
    r.git("add README.md");
    let text = r.commit("documentation");
    r.lab(&format!(
        "match --new HEAD --base {good} {CHESS} --max-games 2"
    ))
    .expect(4, &["the same binary with the same options"]);
    let engines = r.play("HEAD", &bad, "c", "+4 =0 -0");
    assert_eq!([&engines[0].0, &engines[1].0], [&text, &bad]);
    assert_eq!(r.builds(), builds);
}

#[test]
fn the_working_tree_is_built_as_it_is() {
    let r = Repository::new("working-tree");
    r.edit(&[]);
    let good = r.commit("good");
    // Changes that have not been committed, against the commit without them.
    r.edit(&BAD);
    let engines = r.play("worktree", "HEAD", "a", "+0 =0 -4");
    assert_eq!(engines[0].0, format!("{good}+changes"));
    assert_eq!(engines[1].0, good);
    // Without changes it is the commit.
    let bad = r.commit("bad");
    let committed = r.play("worktree", &good, "b", "+0 =0 -4");
    assert_eq!(committed[0].0, bad);
    assert_eq!(committed[0].1, engines[0].1);
    assert_eq!(r.builds().len(), 3);
}

#[test]
fn builds_that_fail_are_reported() {
    let r = Repository::new("failures");
    r.edit(&[]);
    r.commit("good");
    r.room.write(SOURCE, "syntax error");
    r.commit("broken");
    let run = format!("match {CHESS} --max-games 2 --out no");
    for new in ["HEAD", "worktree"] {
        r.lab(&format!("{run} --new {new} --base HEAD~1"))
            .expect(4, &["error: expected one of 1000 tokens"]);
        assert!(r.is_tidy());
    }
    r.lab(&format!("{run} --new HEAD~7 --base HEAD~1"))
        .expect(4, &["\"HEAD~7\" is neither a file nor a git revision"]);
    assert!(!r.room.path("no").exists());
    // Nothing of this is left in the way of a better version.
    r.edit(&BAD);
    r.commit("better");
    r.play("HEAD", "HEAD~2", "yes", "+0 =0 -4");
}

/// There is one folder for building. An engine must not be exchanged for another
/// one that somebody else is building there at the same time.
#[test]
fn two_programs_do_not_build_at_once() {
    let r = Repository::new("two-builds");
    r.edit(&BAD);
    r.commit("bad");
    r.edit(&[]);
    r.commit("good");
    // The other one builds the same engines in the opposite order. Our engine
    // waits for it, because nothing may be left when we are done.
    let wait = "run:while ! [ -e other.code ]; do sleep 0.05; done@move=1";
    r.edit(&[wait]);
    r.commit("patient");
    let other = format!(
        "(\"$LAB\" match --new HEAD~2 --base HEAD~1 {CHESS} --max-games 4 --seed 1 --out other \
         >other.txt 2>&1; echo $? >other.code) &"
    );
    let environment = "export ROOM=\"$PWD\" PATH=\"$PWD/bin:$PATH\"";
    let ours = format!("match --new HEAD --base HEAD~2 {CHESS} --max-games 4 --out ours");
    r.room
        .lab_after(&format!("{environment}; {other} :"), &ours)
        .expect(0, &["+4 =0 -0"]);
    assert_eq!(r.room.read("other.code"), "0\n");
    let answer = r.room.read("other.txt");
    assert!(answer.contains("+0 =0 -4"), "{answer}");
    let builds = r.builds();
    assert_eq!(builds.len(), 3, "{builds:?}");
    assert!(r.is_tidy());
}
