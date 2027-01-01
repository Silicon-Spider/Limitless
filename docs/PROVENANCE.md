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
   report. The notes about Apeiron contain no code, no identifiers and none of the
   tuned numbers of its search and evaluation. The notes about the website also
   contain what is needed to talk to it and to agree with it: the fields of its engine
   messages, its numbers for pieces, and the list of its practice positions. The notes
   are not part of this repository. Its owner keeps them as `limitless-notes.tar.gz`,
   SHA-256 `71e1ac863364f197476636a32efdde52477f0cfdd69e0b14384c61fd4941ebc6`.
2. **Implementation.** The code here was written from those notes, from the
   projects' public documentation and from general literature, without the
   source of either project at hand.

The website's rules code was also run as a *black box*: positions in, legal moves
and verdicts out. The files in `crates/limitless/tests/data` that say so are such
outputs. Most of the positions in them were generated here; `variant_perft.txt` uses
the starting positions of the variants.

When everything was finished, a separate reviewer who had both projects at hand
compared them with this repository, by fingerprints of the token sequences and by
reading the central parts side by side. No function, algorithm or tuned table was
found to be copied or translated. The longest common run of tokens is a well-known
random number generator (SplitMix64). What the review did find, the order of two
lists of facts and some overstatements on this page, has been corrected.

After that, on 1 January 2027, Apeiron 9.2.0 (commit `4c5988e`) was built and played
against Limitless. The adapter for it was written and checked separately, by readers of
Apeiron's source who did not work on Limitless. Their report covered settings, fairness
and results, and nothing about how Apeiron works inside. No change to Limitless has come
from it so far. What DESIGN.md says about the lost games was derived from the recorded
scores and results alone. Neither Apeiron nor the adapter is part of this repository.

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
* Tools: caching engines by the content of their source, refusing to test two
  identical engines, and using the games of tests as training data.

Two ideas were worked out here independently, but Apeiron had them before: a slider
should go where another piece comes into view along a different line, and the room of
a lone king can be measured by letting it walk within a window. The
implementations have nothing in common.

Where the notes reported a mistake that had to be corrected later, such as
counting unfinished games as draws or judging a sequential test in order of
arrival, Limitless tries to avoid it by design.

## What is different here

* The board is a graph in which every piece links to its nearest neighbours, kept
  up to date by linking and unlinking (`graph.rs`), instead of tiles, bit masks
  and sorted lists.
* The squares for quiet slider moves are computed exactly at every node, from the
  links alone (`slides.rs`). There are no caps by distance and no cached candidate
  lists that could be out of date.
* Positions are hashed relative to their own centre, so play does not depend on
  where on the plane a game takes place, however far out (`zobrist.rs`).
* The room of a lone king replaces nearly all special knowledge about mating it:
  walls, borders, leapers and bishops are all just squares that it cannot enter
  (`eval/hunt.rs`).
* The evaluation is linear in its weights throughout, so one fit covers all of it.
* The test tools (`crates/lab`) are an independent design: an external referee
  with its own clock, complete records of every game, a schedule fixed in
  advance, and tests that are decided in the order of that schedule.

## General sources

* Principal variation search, transposition tables, null move, late-move
  reductions, history heuristics, correction history, singular extensions, lazy
  SMP and so on are common knowledge in chess programming. Many of them took their
  present form in Stockfish. They were written from general knowledge of the
  techniques, not from anyone's code.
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

The rules are those of infinitechess.org, and the engine has to agree with them to
the letter. That includes facts that look like code, such as the order in which
endings are tested and how they are called. Which material counts as a draw was found
out by asking the rules code, as a black box, for its verdict on six million
positions; the tables in `insufficient.rs` are the shortest description of the
answers.

The notation, ICN, was designed by Andreas Tsevas, whose
[specification](https://github.com/tsevasa/infinite-chess-notation) is in the public
domain. Its example game appears in the tests.

The variants are published on infinitechess.org. `variants.txt` lists where the
pieces stand and under which rules the variants are played, in an order of its own.
The arrangements are the work of their designers. The website names Andreas Tsevas
(Core, Space, Space Classic, Confined Classical), V. Reinhart (Chess on an Infinite
Plane), Inaccessible Cardinal (Pawn Horde, Knightline), Clicktuck Suskriberz
(Abundance), SexyLexi (Pawndard, Classical+) and cycy98 (Knighted Chess), and
further people for the Omega showcases. We have found no names for the others.

The armies that `lab mates` sets against a lone king are those of the website's
practice mode.

## Licence

No licence has been chosen for Limitless yet. Until there is one, nobody but the
owner has permission to use, copy or change it. Since no copyleft code is
included, the choice is free.
