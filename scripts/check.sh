#!/usr/bin/env bash
# Runs the checks of .github/workflows/ci.yml on this machine and stops at the
# first one that fails.
#
#   scripts/check.sh              all of them
#   scripts/check.sh fmt lint     only these: fmt, lint, test, bench
#
# In addition, CI builds with the oldest supported version of Rust and for
# WebAssembly, and compares the bench signature with that of the base.
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/.."

check_fmt() {
    cargo fmt --all --check
}

check_lint() {
    cargo clippy --workspace --all-targets --locked -- -D warnings
    # The engine for tuning is built only when somebody tunes, so nobody else
    # would notice that it is broken.
    cargo clippy --package limitless --features tune --all-targets --locked -- -D warnings
}

check_test() {
    cargo test --workspace --locked
}

# The signature of the engine, as a line for the commit message. If the last
# commit states one and the engine has not been changed since, it has to be right.
check_bench() {
    local nodes stated
    nodes=$(cargo run --release --locked --quiet --package limitless --bin limitless -- bench |
        awk 'END { print $1 }')
    echo "Bench: $nodes"
    if git diff --quiet HEAD -- crates/limitless Cargo.toml Cargo.lock; then
        stated=$(git log -1 --format=%B |
            sed -nE 's/^[^[:alnum:]]*[Bb]ench[^[:alnum:]]+([0-9]+).*/\1/p' | tail -n 1)
        if [[ -n $stated && $stated != "$nodes" ]]; then
            echo "The message of the last commit says $stated." >&2
            return 1
        fi
    fi
}

if (($# == 0)); then
    set -- fmt lint test bench
fi
for name in "$@"; do
    case $name in
        fmt | lint | test | bench) ;;
        *)
            echo "There is no check called '$name', only fmt, lint, test and bench." >&2
            exit 2
            ;;
    esac
done
for name in "$@"; do
    echo "== $name"
    "check_$name"
done
echo "All good."
