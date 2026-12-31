# Where things come from

Limitless is written from scratch. No source code was copied or translated from
any other program. This page records what was looked at, what was learned from
it, and how the two were kept apart, so that the question can still be answered
in a few years.

## Procedure

Two projects matter most in this field, and both have copyleft licences:

* [Apeiron](https://github.com/FirePlank/infinite-chess-engine) (formerly
  HydroChess), an infinite chess engine under the GPL, and
* [infinitechess.org](https://github.com/Infinite-Chess/infinitechess.org), the
  website and its rules implementation, under the AGPL.

Work was split in two steps:

1. **Notes.** The projects were studied and described in prose: which ideas they
   use, what their published test results say about them, which mistakes they
   report. The notes contain no code, no identifiers and no tuned constants.
2. **Implementation.** The code here was written from those notes, from the
   projects' public documentation and from general literature, without the
   source of either project at hand.

The website's rules code was also run as a *black box*: positions in, legal moves
out. The files in `crates/limitless/tests/data` that say so are such outputs,
produced for positions generated here.

## Ideas taken from Apeiron

Credit belongs there for having explored this game first. These ideas came from
its documentation or from the notes about it:

* Quiet moves of sliders have to be restricted to squares with a purpose; most
  of the infinitely many others are noise.
* Generating the squares beside a bare king from which a slider fences it in
  matters more for mating it than any evaluation term.
* Checks that the enemy can give without losing the piece are the most valuable
  single thing to know about king safety.
* Closeness to the kings, distances measured from the scene of action instead of
  from a centre of the board, pawns judged by the promotion rank ahead of them.
* Search lessons: reduce late moves at the root but never drop them, prune in
  principal-variation nodes once they leave the previous best line, never store
  the move of a node that failed low, keep history tables small, and expect
  games to be long when dividing the time.
* A separate suite of mates against a lone king, because ordinary matches do not
  measure that skill.
* Matches in which many settings are chosen at random at once, analysed by
  regression ("factor matches" here).

Where the notes reported a mistake that had to be corrected later, such as
counting unfinished games as draws or judging a sequential test in order of
arrival, Limitless tries to avoid it by design.

## What is different here

* The board is a graph in which every piece links to its nearest neighbours, kept
  up to date by linking and unlinking (`graph.rs`), instead of tiles, bit masks
  and sorted lists.
* Quiet slider moves are chosen exactly, from first principles: those squares from
  which another piece comes into view along a different line (`slides.rs`). There
  are no caps by distance and no cached candidate lists.
* Positions are hashed relative to their own centre, so play does not depend on
  where on the plane a game takes place, however far out (`zobrist.rs`).
* The room of a lone king is measured by letting it walk, which treats walls,
  borders, leapers and bishops alike (`eval/mod.rs`, `Roam`).
* The evaluation is linear in its weights throughout, so one fit covers all of it.
* The test tools (`crates/lab`) are an independent design: an external referee
  with its own clock, complete records of every game, a schedule fixed in
  advance, and tests that are decided in the order of that schedule.

## General sources

* Principal variation search, transposition tables, null move, late-move
  reductions, history heuristics, correction history, singular extensions, lazy
  SMP and so on are common knowledge in chess programming. Ideas of this kind
  were taken from general descriptions, not from anyone's code.
* Linking and unlinking list nodes so that the operation can be undone: H.
  Hitotumatu and K. Noshita (1979), made popular by D. Knuth as "dancing links".
* Sequential tests: A. Wald; the generalised likelihood ratio for game results
  and normalised Elo: M. Van den Bergh. Pairs of games with reversed colours and
  the five-way ("pentanomial") model are standard since fishtest.
* SPSA: J. Spall. Tuning by fitting an evaluation to game results: P. Österlund's
  "Texel's tuning method".
* Published results of the Stockfish and other open testing projects serve as
  numerical test cases for the statistics (`crates/lab/data`).

## Rules, notation and variants

The rules, Infinite Chess Notation and the starting positions of the variants are
those of infinitechess.org, where the variants are published and their designers
credited. The positions in `variants.txt` are facts about games people play; the
arrangements remain the work of their designers.

## Licence

No licence has been chosen for Limitless yet. Until there is one, nobody but the
owner has permission to use, copy or change it. Since no copyleft code is
included, the choice is free.
