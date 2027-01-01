# Limitless

An engine for infinite chess, the game played on a board without edges at
[infinitechess.org](https://www.infinitechess.org), together with the tools to
make it stronger: a sequential tester (SPRT), automatic tuning, and a suite of
checks against the official rules.

Written from scratch in Rust, without dependencies.

* **Truly infinite.** Pieces link to their nearest neighbours instead of standing
  on an array, so distances cost nothing. The engine plays the same game around
  the origin and a quadrillion squares away from it.
* **Knows the rules.** All pieces of the website (knightriders, huygens and roses
  included), several kings or none, world borders, all win conditions, and the
  draws the website declares. Moves and results have been compared with the
  website's own code in thousands of random games.
* **Built to be measured.** Every change can be tested with one command that
  builds both versions, plays games with reversed colours from varied openings,
  and says whether the change is an improvement.

## Quick start

You need [Rust](https://rustup.rs) 1.88 or newer.

```bash
cargo build --release
```

Play from the command line (the engine speaks UCI, with moves as `x,y>x,y`):

```bash
printf 'position variant Classical moves 5,2>5,4\ngo movetime 1000\n' | ./target/release/limitless
```

See how fast it is on your machine, and its *signature*, a count of nodes. Two
builds with the same count search the same trees, at least to the depth of the test:

```bash
./target/release/limitless bench
```

Test a change in the working tree against the last commit:

```bash
./target/release/lab sprt --base HEAD
```

## How strong is it?

Far from the top. It is clearly weaker than [Apeiron](https://github.com/FirePlank/infinite-chess-engine),
the engine whose ideas inspired it. Both as native programs, with one thread and 16 MB of
hash, in the 16 variants of `--variants wide`, against Apeiron 9.2.0 on 1 January 2027:

| Time for Limitless | for Apeiron | Won | Drawn | Lost | Elo |
|---|---|--:|--:|--:|---|
| 10 s + 0.1 s | the same | 17 | 13 | 370 | −482 ± 69 |
| 20 s + 0.2 s | the same | 10 | 2 | 188 | −494 ± 134 |
| 0.8 s per move | 0.05 s per move | 58 | 14 | 56 | +5 ± 65 |

So it needs about sixteen times as long to keep up. [Why](docs/DESIGN.md#known-limits-and-ideas-not-yet-tried)
is the best place to start improving it.

Compared with itself, in short games with a real clock (a few seconds per side, or
50 ms per move for the threads):

| | Elo |
|---|---|
| Since the first complete version, before anything was tuned | +447 ± 88 |
| Twice the time | +187 ± 44 |
| Four threads instead of one | +205 ± 73 |

[testing/ledger.jsonl](testing/ledger.jsonl) records every test, failed ones included.

## Documentation

| | |
|---|---|
| [docs/TESTING.md](docs/TESTING.md) | How to test and tune: SPRT, factor matches, SPSA, fitting weights |
| [docs/DESIGN.md](docs/DESIGN.md) | How the engine works |
| [docs/IDEAS.md](docs/IDEAS.md) | Ideas to try next, and what has been tried |
| [web/README.md](web/README.md) | The browser version, and how to plug it into the website |
| [docs/PROVENANCE.md](docs/PROVENANCE.md) | Where the ideas come from, and why no foreign code is in here |

## Layout

| Path | Content |
|---|---|
| `crates/limitless` | The engine: a library and the `limitless` program |
| `crates/lab` | The `lab` program: matches, SPRT, books, data generation, tuning |
| `crates/wasm`, `web` | The engine for the browser |
| `books` | Opening books for tests |
| `testing` | Results of past tests |

## Protocol

`uci`, `isready`, `ucinewgame`, `setoption`, `go`, `stop` and `quit` work as in
UCI. Positions are given by variant or in Infinite Chess Notation:

```
position variant Space moves 4,-30>4,-29
position icn w 0/100 1 (8|1) K5,1+|k5,8+|R1,1+|p4,7+
```

`limitless` also understands `bench [depth]`, `perft <depth>` (for boards with borders
all around), `eval`, `d` (print the position) and `params` (list the tunable
parameters). Options are `Hash`, `Threads`, `Move Overhead`, and `Nodes per ms`, which
makes the engine count nodes instead of looking at the clock. The `go` words `ponder`,
`searchmoves` and `mate` are not supported.

## Licence

None has been chosen yet, so all rights are reserved for the time being.
