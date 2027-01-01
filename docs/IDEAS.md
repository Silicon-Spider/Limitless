# Ideas to try

Most of these ideas come from notes for a 5D chess engine and were compared with
Limitless on 1 January 2027: what is worth trying next, what has been tried, and what the
engine does already. Nothing on this page is in the engine unless it says so.

All matches below were played with `--tc nodes=3000 --variants wide --bounds 0,20` and
`books/standard.txt`, on commit `1d37bab`. None of them had a real clock, so they do not
notice what a change costs in speed.

## To try next

### 1. Fit the weights to deeper searches

The weights were fitted to results of short self-play games and to the scores of their
own shallow searches. A deeper search sees what the evaluation overlooks, so it is the
better teacher.

A first attempt took positions from 3,000 games, scored them again with 20,000 nodes
each, and fitted the weights to these scores alone (`lab texel --result-weight 0`).
With only 13,765 training positions this gave:

| Against `1d37bab` | |
|---|---|
| Elo | +12.9 ± 12.3 |
| Games | 2,400 |
| LLR | +1.82, where +2.94 is a pass |

That is **inconclusive**, not a pass. What to do next:

1. Play more games with `lab datagen` and score about ten times as many positions.
   Leave out positions in check and those in which the best move is tactical.
2. Give the lab a command for the second step; it has none yet.
3. Fit, and play a new SPRT. If it passes, repeat it with a real clock.

The attempt took half of its positions from the first 60 half-moves, because that is
where the evaluation [goes wrong](DESIGN.md#known-limits-and-ideas-not-yet-tried).
More nodes per position may be worth more than more positions; that has not been tested.

### 2. A small neural network that sees relations

On a board without edges a network cannot have one input per square. It can have one per
*relation*: who attacks or protects whom, what kinds of pieces they are, and roughly how
far apart. That does not depend on where on the plane the pieces stand.

* Start with attacks alone. Add defences, then pins and x-rays, each as a test of its
  own, since every group of inputs costs time.
* Update the sums by what a move has changed. An input that appears or disappears costs
  a whole row of weights, so keeping the rest should pay here, even though it did not
  for the present evaluation (see below). Compare with a fresh calculation in a test.
* It needs far more data than there is. The
  [experiment in DESIGN.md](DESIGN.md#known-limits-and-ideas-not-yet-tried) with 13,000
  games was 0.9% better than the fitted weights. The deeper scores of the first idea
  would be training data for this one, too.

### 3. Cheaper bookkeeping for contacts

From one evaluation to the next, 83% of the sliders, 85% of the leapers and 95% of the
pawns meet exactly the same pieces as before. The pass that finds these contacts takes
about half of the time of an evaluation, and evaluations about 44% of the time of the
bench. So if that pass cost nothing at all, the engine would be about 1.3 times as fast.

The prototype described below lost more than it gained. It is worth another attempt only
with a cheaper way to find out which pieces a move affects.

## Tried without success

| Idea | Result |
|---|---|
| New terms: enemy pieces behind the first one on a line (x-rays and skewers), several pieces that can be won at once (forks), the only guard of several pieces, a guard that is pinned to its king | **Fail**: −0.4 ± 14.0 Elo in 1,718 games, with and without them, both fitted to deeper searches |
| Keep the contacts of each piece between evaluations and renew those that a move affects | Same bench signature, but about 17% slower. Recording and looking up what has changed cost as much as it saved |
| Fit the weights again to 5,970 new games with 1,500 nodes per move | **Fail**: −3.5 ± 16.1 Elo in 1,296 games, although held-out results were predicted 1.5% better |

The new terms and the deeper fit together passed against `1d37bab` (+33.3 ± 23.5 in 660
games). The first row shows that this was not due to the terms. They were only tested as
terms with fixed weights; a network may still make use of them.

Terms for the king's escape squares did not help earlier, see
[DESIGN.md](DESIGN.md#known-limits-and-ideas-not-yet-tried).

## In the engine already

| Idea | Where |
|---|---|
| Keep the pieces of a line in order, let all of them use it, and repair it after a move | `graph.rs`: links to the nearest neighbours |
| Compare updated lines with lines built from scratch | `Graph::validate` and its tests |
| Look through a king that moves, to see attacks along its line | `attacks.rs`: the `ghost` of an attack |
| Prefer moves that attack two pieces at once | `slides.rs`: merits of a square add up |
| Try the move first that refuted a similar position | Killers and the transposition table |

## Does not apply

* Everything about turns made of moves on several boards: reusing work between candidate
  turns, pairing a king's move with a defence elsewhere, branches and the present.
  Here a turn is one move on one board.
* Reading several parallel lines from one mask of occupied squares. No mask can cover a
  board without edges; the links do that work.
