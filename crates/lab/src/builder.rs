//! Building engines from git revisions.
//!
//! An engine can be named by the path of a binary or by anything git
//! understands (`HEAD`, `main`, a tag, a commit). Revisions are built in a
//! temporary worktree and cached under a key made from the *content* of the
//! engine sources, so commits that only touch documentation or tools reuse the
//! existing binary, and testing against last week's engine takes no build at
//! all the second time.
//!
//! With the same compiler the same revision gives the same binary, byte for byte,
//! wherever it is built. That is how the parts of a test that were played on
//! several machines are recognised as belonging together.

use crate::engine::{HANDSHAKE_TIMEOUT, Process};
use crate::run::claim;
use std::fs::{File, OpenOptions};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant};

/// File name of the engine.
const PROGRAM: &str = if cfg!(windows) {
    "limitless.exe"
} else {
    "limitless"
};

/// A ready-to-run engine binary.
#[derive(Clone, Debug, PartialEq)]
pub struct Binary {
    pub path: String,
    /// What it was built from, for reports: a commit, or the file name.
    pub label: String,
}

fn output(command: &mut Command) -> Result<String, String> {
    let shown = format!("{command:?}");
    let out = command
        .output()
        .map_err(|e| format!("cannot run {shown}: {e}"))?;
    if !out.status.success() {
        return Err(format!(
            "{shown} failed:\n{}",
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

fn git(args: &[&str]) -> Result<String, String> {
    output(Command::new("git").args(args))
}

/// Root of the repository this is run in.
fn root() -> Result<PathBuf, String> {
    git(&["rev-parse", "--show-toplevel"]).map(PathBuf::from)
}

/// Turns a path or revision into a binary, building it if necessary. The word
/// `worktree` stands for the current state of the working directory.
pub fn resolve(spec: &str, features: &str) -> Result<Binary, String> {
    if Path::new(spec).is_file() {
        let path = std::fs::canonicalize(spec).map_err(|e| format!("{spec}: {e}"))?;
        return Ok(Binary {
            label: spec.to_string(),
            path: path.to_string_lossy().into_owned(),
        });
    }
    let root = root()?;
    let suffix = if features.is_empty() {
        String::new()
    } else {
        format!("-{}", features.replace(',', "-"))
    };
    if spec == "worktree" {
        let commit = git(&["rev-parse", "--short=10", "HEAD"])?;
        let dirty = !git(&[
            "status",
            "--porcelain",
            "--",
            "crates/limitless",
            "Cargo.toml",
        ])?
        .is_empty();
        let label = format!("{commit}{}", if dirty { "+changes" } else { "" });
        let target = root.join("runs/build");
        let _reserved = reserve(&target)?;
        let built = build(&root, &target, &label, features)?;
        // Copy it, so that later builds do not change an engine that is playing.
        let hash = file_hash(&built)?;
        let dir = root.join(format!("runs/bin/worktree-{hash:016x}{suffix}"));
        return Ok(Binary {
            path: install(&built, &dir)?,
            label,
        });
    }
    let commit = git(&[
        "rev-parse",
        "--verify",
        "--quiet",
        &format!("{spec}^{{commit}}"),
    ])
    .map_err(|_| format!("{spec:?} is neither a file nor a git revision"))?;
    let short = commit[..10].to_string();
    // Another compiler makes another engine.
    let mut key = output(Command::new("rustc").arg("-vV"))?;
    for path in ["crates/limitless", "Cargo.toml", "Cargo.lock"] {
        key.push_str(&git(&["rev-parse", &format!("{commit}:{path}")]).unwrap_or_default());
    }
    let key = limitless::zobrist::text(&key);
    let dir = root.join(format!("runs/bin/{key:016x}{suffix}"));
    let cached = dir.join(PROGRAM);
    let binary = Binary {
        path: cached.to_string_lossy().into_owned(),
        label: short.clone(),
    };
    if cached.is_file() {
        return Ok(binary);
    }
    let target = root.join("runs/build");
    let _reserved = reserve(&target)?;
    // Somebody else may have built it while we were waiting.
    if cached.is_file() {
        return Ok(binary);
    }
    eprintln!("building {spec} ({short})...");
    let tree = root.join(format!("runs/worktree-{short}-{}", std::process::id()));
    let tree_text = tree.to_string_lossy().into_owned();
    git(&[
        "worktree", "add", "--detach", "--quiet", &tree_text, &commit,
    ])?;
    let built = build(&tree, &target, &short, features).and_then(|b| install(&b, &dir));
    // Remove the checkout whether or not the build worked.
    let removed = git(&["worktree", "remove", "--force", &tree_text]);
    built?;
    removed?;
    Ok(binary)
}

/// Reserves the folder for build products until the file is closed. Cargo does the
/// same, but only until it is done. The finished engine has the same name every
/// time, so it has to be copied away before somebody else builds another one.
fn reserve(target: &Path) -> Result<File, String> {
    let path = target.join("lab.lock");
    let error = |e: std::io::Error| format!("cannot use {}: {e}", path.display());
    std::fs::create_dir_all(target).map_err(error)?;
    let file = OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(false)
        .open(&path)
        .map_err(error)?;
    if !claim(&file) {
        eprintln!("waiting for another build to finish...");
        while !claim(&file) {
            std::thread::sleep(Duration::from_millis(50));
        }
    }
    Ok(file)
}

fn build(source: &Path, target: &Path, label: &str, features: &str) -> Result<PathBuf, String> {
    let mut command = Command::new("cargo");
    command
        .current_dir(source)
        .args([
            "build",
            "--release",
            "--locked",
            "-p",
            "limitless",
            "--bin",
            "limitless",
        ])
        .env("CARGO_TARGET_DIR", target)
        .env("LIMITLESS_COMMIT", label)
        // Debug information contains the path of the source, which is a different
        // one for every build.
        .env("CARGO_PROFILE_RELEASE_DEBUG", "false")
        .env("CARGO_PROFILE_RELEASE_STRIP", "symbols");
    if !features.is_empty() {
        command.args(["--features", features]);
    }
    output(&mut command)?;
    Ok(target.join("release").join(PROGRAM))
}

fn install(built: &Path, dir: &Path) -> Result<String, String> {
    let to = dir.join(PROGRAM);
    let error = |e: std::io::Error| format!("cannot install {}: {e}", to.display());
    std::fs::create_dir_all(dir).map_err(error)?;
    // Write under another name first, so that nobody runs half a file.
    let partial = dir.join(format!("limitless.{}", std::process::id()));
    std::fs::copy(built, &partial).map_err(error)?;
    std::fs::rename(&partial, &to).map_err(error)?;
    Ok(to.to_string_lossy().into_owned())
}

/// Fingerprint of a file's content.
pub fn file_hash(path: &Path) -> Result<u64, String> {
    let bytes = std::fs::read(path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    // FNV-1a. This guards against mix-ups, not against malice.
    Ok(bytes.iter().fold(0xcbf2_9ce4_8422_2325, |h, &b| {
        (h ^ b as u64).wrapping_mul(0x0000_0100_0000_01b3)
    }))
}

/// Describes the engine that this program itself was built with. The version
/// alone says little, but the signature stands in the messages of commits.
pub fn built_in_engine() -> String {
    let nodes = limitless::bench::run(limitless::bench::DEFAULT_DEPTH, |_| {}).nodes();
    format!("{} (bench {nodes})", limitless::protocol::version())
}

/// Node counts of the engine's own benchmark.
#[derive(Clone, Debug, PartialEq)]
pub struct Signature {
    pub total: u64,
    pub nps: u64,
    pub variants: Vec<(String, u64)>,
}

/// Runs `<engine> bench <depth>`. Engines of other origin do not have it, and
/// who knows what they do instead.
pub fn signature(path: &str, depth: u32) -> Option<Signature> {
    const MANY: usize = 1000;
    static NEVER: AtomicBool = AtomicBool::new(false);
    let mut bench = Process::start(path, &["bench", &depth.to_string()], None, &NEVER).ok()?;
    bench.close_input();
    let mut variants = Vec::new();
    loop {
        // There is a line for every variant, which takes a moment, not minutes.
        let (_, line) = bench.line(Instant::now(), HANDSHAKE_TIMEOUT).ok()?;
        let words: Vec<&str> = line.split_whitespace().collect();
        match words[..] {
            [code, nodes] if variants.len() < MANY => {
                variants.push((code.to_string(), nodes.parse().ok()?));
            }
            [total, "nodes", nps, "nps"] => {
                return Some(Signature {
                    total: total.parse().ok()?,
                    nps: nps.parse().ok()?,
                    variants,
                });
            }
            _ => return None,
        }
    }
}
