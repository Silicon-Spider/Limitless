# Testing and tuning

Everything that is supposed to make Limitless stronger has to prove it by playing.
This page explains how to run such a test, how to read the result, and how to
tune. All of it is done by one program, the `lab`:

```bash
cargo build --release
```

```bash
./target/release/lab --help
```

## A test in one minute

Change something in the engine, do not commit it yet, and let the working tree
play against the last commit:

```bash
./target/release/lab sprt --base HEAD --name "my idea"
```

The lab builds both engines, checks that they really differ, and plays pairs of
games until the sequential test (SPRT) comes to a decision. The last lines say
which:

| Verdict | Exit code | Meaning |
|---|---|---|
| pass | 0 | The change is an improvement. Commit it. |
| fail | 1 | It is not. Drop it, and note that it was tried. |
| inconclusive | 2 | `--max-games` was reached first. Neither of the above. |
| void | 3 | An engine crashed, played an illegal move or kept losing on time. The numbers mean nothing until that is fixed. |
| | 4 | The command itself was wrong. |
| interrupted | 130 | Somebody pressed Ctrl-C. Continue with the same command plus `--resume --out <folder>`. |

## Engines

`--base` and `--new` accept the path of a binary, any git revision (`HEAD~3`,
`main`, a tag, a commit) or `worktree`, the current state of the files, which is
the default for `--new`. Revisions are built once and cached in `runs/bin` by the
content of the engine's source, so testing against an old version costs nothing
the second time.

Before playing, the lab compares the *bench signatures* of the two engines, the
number of nodes they need for a fixed set of positions. If they are equal, both
search the same tree, at least to the depth of the comparison, and there is probably
nothing to test: compare the speed printed by `limitless bench` instead. A change to
time management, or one that only acts at greater depths, does not show in the
signature; use `--allow-equal` for those. If the signatures differ only for some
variants, the lab says so: a change to knightriders does not have to be tested in
Classical, and `--variants` can restrict the test to where it matters.

### Engines by others

The path can lead to any program that speaks the dialogue described in
[DESIGN.md](DESIGN.md#speaking-to-the-engine): `position icn`, `go` with clocks or a fixed
time, `info` with depth, score and nodes, `bestmove`. That is how the match against
Apeiron in the README was played, through a small adapter. The adapter is not in this
repository, because it is linked with code under the GPL.

```bash
./target/release/lab match --new worktree --base <path of the adapter> \
    --variants wide --tc 10+0.1 --max-games 400 --option Hash=16 --option Threads=1
```

Three things to watch:

* Look at the time per move in the report. At 2+0.02, Apeiron used 14% of its time and
  Limitless 80%; Limitless came out 90 Elo ahead, which says nothing about strength. From
  10+0.1 on they used about the same.
* Engines count and check nodes differently, so equal node limits are not equal terms,
  and `--node-clock` needs an engine that knows the option.
* When one side wins nearly everything, more games hardly make the number better. Give
  one side more time (`--base-tc`) until the match is even, with a fixed time per move so
  that the clock handling of the engines does not matter. Allow for engines that stop a
  little late with `--margin 200`.

## What is measured

**Pairs.** Every opening is played twice with colours reversed. The two games are
not independent, since an opening that favours White usually gives each side one
win, so the unit of observation is the pair, with five possible results: 0, ½, 1,
1½ or 2 points.

**Normalised Elo.** The bounds are in nElo by default. It measures how large the
advantage is compared with the noise, so a test costs the same whatever the draw
rate, which differs a lot between variants. For small differences, one Elo is
1.1 to 1.6 nElo, more if there are many draws. Use `--model logistic` for bounds
in ordinary Elo.

**The test.** H0 says the new version is `elo0` stronger, H1 says `elo1`. After
every pair the log-likelihood ratio (LLR) tells how much better H1 explains the
results. At +2.94 the change passes, at -2.94 it fails; each of the two errors
happens in 5% of the cases. The statistics are checked against published results
of other projects and against an independent high-precision implementation
(`crates/lab/data/stats_vectors.json`).

## Reading a report

This is the end of a real test, the second fit of the evaluation weights:

```
Elo    +42.47 ± 27.06   nElo +47.51 ± 29.92   (95%)   LOS 99.9%
Games  518 : +246 =89 -183   draws 17.2%   White wins 42.5%   173 plies on average
Pairs  [32, 27, 104, 38, 58] (0, ½, 1, 1½, 2 points)   won/lost 1.63
LLR    +3.151   bounds (-2.94, +2.94)   nElo [0, 20]
new    depth 5.05   83 knps   27 ms per move
base   depth 5.12   83 knps   27 ms per move
Ends   Material adjudication 361, Checkmate 64, Threefold repetition 36, ...
```

* *Pairs* is what everything else is calculated from. In 104 pairs each side got one
  point; the new version won both games 58 times and lost both 32 times.
* *LLR* has crossed the upper bound, so the test has passed.
* *new* and *base* show whether one side searches deeper or faster. A change to the
  evaluation that costs speed shows here.
* *White wins* and *draws* tell something about the openings, not about the engines.
* The Elo estimate is what it is: about 40, give or take 27, and on the high side
  because the test stopped as soon as it looked good.

A table with the results of each variant follows.

## Which bounds, how long

`lab plan` shows what a test costs before it is run. With the default bounds:

```
$ lab plan --bounds 0,10
Hours are for 4 games at a time of 12 seconds each.

true nElo   chance to pass   games    hours
      -5.0            0.3%    3535      2.9
      +0.0            5.0%    6398      5.3
      +5.0           50.0%   10465      8.7
     +10.0           95.0%    6398      5.3
     +20.0          100.0%    2369      2.0
```

| Situation | Bounds | Games at a bound |
|---|---|---|
| Early on, or a change that should be worth a lot | `0,20` | about 1,600 |
| Normal (default) | `0,10` | about 6,400 |
| A mature engine, small gains | `0,5` | about 26,000 |
| Removing code: it must not be worse | `-10,0` or `-5,0` | as above |

With the last kind of bounds, *pass* means "does no harm worth mentioning", not
"is an improvement".

The default time control is 4 s + 0.04 s per side. Games of infinite chess take
about 150 to 200 plies, so that is around 12 seconds per game. Changes that
matter more in long games (time management, reductions, hash usage) deserve a
second test at a longer time control, for example `--tc 20+0.2`.

Leave the machine alone during timed tests. By default the lab plays one game per
*physical* core at a time (`--concurrency`); more would slow the engines down. Node
limits (`--tc nodes=5000`) make games exactly repeatable and independent of the load,
but do not notice that a change costs speed.

In between is a clock that counts nodes: with `--tc 4+0.04 --node-clock 200`, two
hundred nodes are a millisecond for the engines and for the referee. Such games are
as repeatable as those with a node limit, but they also depend on how an engine
divides its time. This is the way to test and tune time management, and the only
one if the machine has other things to do.

## Rules that keep results honest

1. Decide the bounds before the test. Do not change them afterwards.
2. Never stop a test because it looks good or bad. The SPRT decides when it is over;
   that is what makes its error rates true. Once it has decided, more games do not
   count.
3. Inconclusive is not a pass. A test that ran out of games undecided may be
   continued with the same bounds.
4. If you test ten ideas that are worth nothing, the chance that at least one of
   them passes is 40%. Prefer ideas with a reason behind them, and test again what
   looks too good.
5. The Elo estimate at the end of a passed test is too high on average, because
   tests stop at lucky moments. Measure progress between versions with a separate
   match of fixed length: `lab match --base v1 --new HEAD --max-games 4000`. Every
   run gets openings of its own, unless a `--seed` is given, so this really is a new
   measurement.
6. Record failures, too. `--ledger testing/ledger.jsonl` appends one line per
   finished test.

## Variants and openings

`--variants core` (the default) plays a mix of 12 variants, `wide` 16, `all` all 19
that can be played as a game (the showcase Omega is a demonstration of a forced
win); a list of names works as well. Every block of the schedule contains each variant
equally often in random order, so the mix is balanced at any moment. Pairs are also *counted* in the order of the schedule, not
in the order in which they finish, because short games are not typical games.

Openings come from a book, a text file with one opening per line. Which opening is
played when, and who begins, follows from the seed and the number of the pair alone.
The seed is a new one for every run and is written to its `manifest.json`; `--seed`
sets it. So a test can be repeated exactly, split over machines and continued after an
interruption. With node or depth limits a match or SPRT never
uses an opening twice, since that would only repeat the same games; such a run ends
when the book is used up.

`books/standard.txt` contains 1,000 openings for each variant. (`books/first.txt`, with
100 openings for each of 16 variants, belongs to the first tests in the ledger.) A book
that has been used in tests must not be changed; make a new one instead:

```bash
./target/release/lab book --out books/new.txt --variants all --per-variant 1000 --seed 7
```

## Referee

The lab keeps the clock itself, knows the rules, and ends games as
infinitechess.org would. To save time it also ends games that are decided, but
only if *both* engines have agreed about that for several moves: a change that
merely makes the engine more optimistic must not award itself wins. Games are cut
off after 400 plies (`--max-plies`) and count as draws then, unless both engines see
the same side at least six pawns ahead.

A time loss counts as a loss. When there are at least five and more than one in a
hundred games (or three in a hundred of one variant), the test is void. A crash or an
illegal move ruins the pair, and with it the test: an engine with a bug that strikes
once in a thousand games would otherwise look a little weaker instead of broken. The
same goes for an engine that twice does not answer at all.

The report ends with a table per variant. With a dozen variants, one of them
looks bad nearly every time. The last line says whether they differ by more than
chance.

## Splitting a test over several machines

`--shard 3/20` plays every twentieth pair, starting with the third. All shards of a
test use the same `--seed`, book and settings, and each plays a fixed number of games
(`--max-games`). They are put together with

```bash
./target/release/lab merge runs/shard-*
```

A shard has no verdict of its own: if it stopped when its own results looked clear,
it would leave gaps that depend on the results. `merge` goes through all pairs in
the order of the schedule and finds the verdict that a single machine would have
found. A part that is void by itself makes the whole test void. To extend a test, play
more shards with `--from <pair>`, where the pairs before that number have been played
already.

`--scale-to-nps 300000` stretches the time control on slow machines and shortens
it on fast ones, so that all of them search equally deep.

## Tests on GitHub

The workflow *SPRT* (`.github/workflows/sprt.yml`) does all this on GitHub's
machines, so that your own stays free:

1. Push the change to a branch.
2. Open the Actions tab, choose *SPRT* and then *Run workflow*. Choose the branch at the
   top and say in a few words what is tested. Everything else can stay as it is: the
   branch plays against `main`.
3. The verdict stands in the summary of the run, with the report and the line for the
   ledger. The games are in the artifact `merged`. The run is green only if the test has
   passed; red can also mean *fail* or *inconclusive*. If the branch has a pull request,
   this shows there, too.

Runner minutes are limited in a private repository (2,000 a month on the free plan),
so the defaults are frugal: four machines play 200 games each, then all games so far are
judged, and if nothing is decided the next wave begins. From two tests on 1 January 2027,
with one game at a time per machine:

| | Settings | Per game | Minutes per wave | At most |
|---|---|--:|--:|--:|
| Any new idea | the defaults | 1 s | 20 | 170 minutes, 6,400 games |
| With a real clock | `tc` 4+0.04, `games` 100 | 11 s | 80 | 650 minutes, 3,200 games |

On average, a change worth 40 Elo passes after one or two waves, one worth 10 to 20
takes two to seven, and a worthless one nearly all eight. As long as big steps are
possible, `bounds` 0,20 saves time: a worthless idea is usually out after two or three.

With `nodes=3000` a test does not notice that a change costs speed. Compare the knps of both
engines in the report, and repeat what matters with a real clock. In a public repository
minutes are free, and there `shards` can be 16.

If a machine breaks down, the test is void at first; *Re-run failed jobs* lets it
continue where it was and repairs the result. That is no second chance for an engine that
has crashed. *Re-run all jobs* is refused, because GitHub deletes the games then, and a
repetition would be one.

## Tuning

Parameters live in tables in the source: `parameters! { ... }` for search, time
management and the values of pieces in exchanges, `weights! { ... }` for the
evaluation. They are constants in normal builds. For tuning by playing, the lab
builds a special version of the engine in which the former are options; the weights
of the evaluation are fitted to games instead.

### Search and time parameters: factor matches

```bash
./target/release/lab factor --params "search.*,time.*" --pairs 4000 --scale 2 --node-clock 60
```

In every pair, each parameter is raised for one side and lowered for the other, at
random. A regression then finds the effect of every single one, as precisely as if
the whole match had been about it alone. The result lists the effects with their
error margins and proposes new values: a full step where the effect is clear, half a
step where it is likely. `--scale 2` doubles the steps, which makes effects easier to
see while parameters are still far from their best values. The default time control is
2+0.02, half of that of tests. Write the proposals into the source with

```bash
./target/release/lab apply runs/<folder>/result.json
```

and confirm the whole set with one SPRT. The first match of this kind took three
quarters of an hour on four cores, found 19 clear effects among 69 parameters, and
was worth about 40 Elo. Repeat it from the new values until nothing stands out any
more. When many effects point the same way, for example all towards a wider search,
they do not add up: the second match was an improvement only with half steps, and only
for the clear effects. If the default value of a parameter means "off", do not trust a proposal of half
a step: it has never been played.

`lab spsa` is the alternative for polishing many parameters over tens of thousands
of games. It follows the gradient, so it can travel further, but it needs more
games and good step sizes.

### Evaluation weights: fitting to games

```bash
./target/release/lab datagen --games 20000 --nodes 1500 --out runs/data-1
```

```bash
./target/release/lab texel runs/data-1 --apply crates/limitless/src/eval/weights.rs
```

The first command produces games at a small number of nodes per move, the second
adjusts all weights so that the evaluation predicts their results (and the
engine's own scores) as well as possible. One game in eight is held out to notice
overfitting. Then, as always:

```bash
./target/release/lab sprt --base HEAD --name "new weights"
```

A better prediction is not yet a stronger engine.

Some rules of the evaluation have no weights: how much of a lead counts in endings
that are hard to win, and the bonus for hunting a lone king. At the end of its output
`texel` compares prediction and actual results for such positions. If the two columns
differ, `winning_chances` in `crates/limitless/src/eval/mod.rs` is the place to look.

Games from ordinary tests can be used as training data, too: add their folders to
the command, as in `lab texel runs/data-1 runs/<test>`.

`datagen` and `texel` use the engine that the lab itself was built with. So run
`cargo build --release` after changing the engine and before producing more games.

## Other checks

| Command | Purpose |
|---|---|
| `scripts/check.sh` | Format, lints, all tests and the signature, as GitHub does for every pull request. |
| `limitless bench` | Node count (signature) and speed. A change that is not meant to affect play must leave the count alone. Write it into the last line of the commit message as `Bench: 1234567`; GitHub compares it with the real one. (The lab compares engines one ply less deep, so it shows other numbers.) |
| `cargo test` | Rules against infinitechess.org's, perft numbers, invariances of evaluation and search, statistics of the lab. |
| `lab mates` | How well the engine mates a lone king with 34 different armies, some on boards of several sizes. Matches hardly ever test this, and on a board without edges it is difficult. Uses the engine that the lab was built with. |
| `cargo run --release -p limitless --example speed` | Nanoseconds per call of the building blocks. |
