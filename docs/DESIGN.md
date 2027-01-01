# How Limitless works

Infinite chess is played on a board without edges. Pieces move as in chess, joined
by a dozen others, and a rook on an open rank can go a million squares to the
right. This page describes how the engine copes with that, part by part. The
module documentation in the source goes into more detail.

## The problem

| In orthodox chess | On an infinite board |
|---|---|
| The board is an array of 64 squares, or a set of 64-bit masks | There is no array. Coordinates are 64-bit integers. |
| A sliding piece has at most 14 (rook) or 27 (queen) moves | It usually has infinitely many |
| Positions have about 35 moves | A few hundred remain after dropping the pointless ones |
| Tables are indexed by square | Squares have to be folded into tables |
| The centre and the edges give orientation | There are none; only the pieces matter |
| King and rook mate a lone king | King and queen do not |

## The board: a graph of neighbours

`graph.rs`

What a sliding piece needs to know is who is next in each direction. So that is
what the board stores: every piece is a node with a link to its nearest neighbour
in each of the 8 directions of orthodox chess, and in 8 more if knightriders can
occur in the game.

```
        r . . . . . . n          The rook's right link points to the knight,
        .     .                  the knight's left link to the rook, no matter
        .        .               how many empty squares lie between them.
        P           b
```

Nearly everything follows from the links:

* The first blocker of a slider, and thereby its captures, is one memory access.
* Checks, pins and discovered checks are found by following links from the king.
* Exchanges on a square are resolved by walking outwards from the victim: its
  neighbours are the attackers and defenders, and the pieces behind them are the
  next links.
* The evaluation learns who attacks and who protects whom in one pass over all
  links.

The links are kept up to date with a trick known as *dancing links*. To lift a
piece off the board, join its two neighbours on every line. The lifted node keeps
its own links, so putting it back is the same few writes in reverse, without any
search. A capture needs no search either: the capturing piece takes over the links
of its victim. Only a quiet move has to find out where it lands. For that there is
one small table which maps lines and squares to pieces; its indices are the low
bits of the coordinates, which wraps the plane onto a torus. Changes to the table
are logged and rolled back on unmake.

Making and unmaking a move takes about 60 ns, whatever the distances.

`geometry.rs` describes the eight families of parallel lines. A line is identified
by one integer, a position on it by another, so "do these squares share a line?"
is a comparison and "how far apart?" a subtraction. All coordinates up to 2^59 in
either direction are supported without overflow.

## Identity of positions

`zobrist.rs`

A position's hash is the XOR of one number per piece, as usual, but the numbers
are computed from kind, colour and coordinates by two rounds of full-width
multiplication, since no table could hold them.

Squares are measured from the centre of mass of the starting position, not from
the origin. As a consequence the engine plays *exactly* the same no matter where
on the plane a game takes place; a test moves games by 2^50 squares and compares.
History tables and stored moves use the same relative coordinates. The rules are part
of the hash and measured in the same way, because the same pieces mean something else
with a border nearby or a promotion rank further away.

## Moves: legal ones and useful ones

`movegen.rs`, `slides.rs`

The set of legal moves is usually infinite. The engine can decide for any given
move whether it is legal, so it understands everything the opponent plays, but it
only considers a finite set of *candidates*.

Most kinds of moves are generated completely: captures (a slider can capture only
its neighbours), the moves of all short-range pieces, castling, and all replies to
a check, because a slider crosses the checking line in one point at most. A choice
is made only for quiet moves of sliders:

> Let a queen travel along a ray and watch which other pieces she attacks or
> protects *sideways*. That changes only at certain squares: where a line through
> her new square meets another piece with nothing in between. Between those
> squares, one destination is nearly as good as another.

These special squares can be enumerated exactly. The slider's free path ends at
its neighbour, and the target can be seen from as far as *its* neighbour in that
direction; both ends are known from the links, and where the two lines cross is a
small linear equation. Some more squares are added, because attacking and protecting
is not everything:

* short steps for regrouping;
* squares that control the lines next to the enemy king (a king in the open can only
  be fenced in);
* squares from which a compound piece could give a knight's check;
* squares between one of our pieces and a slider that attacks it, on lines that the
  moving slider does not use itself, and squares from which the way of a pawn that is
  about to promote can be guarded (not at nodes close to the leaves).

How much a move attacks is known as a by-product, and is passed on to move
ordering.

At nodes close to the leaves the generator is narrower: fewer targets, shorter
steps. At the root it is wider.

## Exchanges

`see.rs`

Static exchange evaluation answers whether a sequence of captures on one square
wins material. The links of the victim are all it needs, x-rays included. Leapers
are found by comparing offsets.

## Evaluation

`eval/`

There is no centre and no rim, and controlling empty space is worth nothing where
space is endless. What remains meaningful is how pieces relate to each other:

| Group | What is counted |
|---|---|
| Material | One value per kind of piece; bishops on both colours |
| Pawns | Steps to promotion; passed pawns, candidates, a clear way, pawns nobody can catch; protected, side by side, isolated, doubled, blocked |
| Threats | Pieces that are attacked and unprotected, attacked by something cheaper, attacked by a pawn; loose and pinned pieces |
| Lines | What each slider meets first in each direction and how far away it is |
| Position | Closeness to both kings; distance from the scene of action, for sliders measured from their nearest line |
| King safety | Pieces that bear on the king's surroundings and *safe checks*, combined into one danger index; what shields the king on lines that enemy sliders could use |

Each item is a count, multiplied by a weight for the middlegame and one for the
endgame, blended by the material left on the board. Because the score is linear in
the weights, the same code can report the counts instead of the score, and all
weights can be fitted to game results at once (see [TESTING.md](TESTING.md)).

Two things come on top:

* **Can this be won?** On an open board, a queen cannot mate a lone king, and
  infinitechess.org ends such games as draws. Other armies are not declared drawn
  but are just as helpless; a test tries all arrangements of up to two pieces with
  their king and compares. A lead is scaled by how many pawns would have to promote
  before the stronger side could mate at all, and if there are no pawns, by how much
  it is ahead. `lab texel` shows whether these scales agree with the results of games.
* **Hunting a lone king.** The evaluation lets the king walk in all directions
  within a window of 13 by 13 squares, without stepping into an attack, and counts
  the squares it can reach. A rook on the next rank halves the number, a second one
  on the other side leaves a corridor, and a border, a pair of bishops or a hawk
  count for exactly what they take away. The fewer squares, and the closer the
  hunters, the better, provided that the army can mate at all. This covers all kinds
  of armies without knowing any of them;
  the only special case is a bishop with knights near the corner of a board, where
  the right corner is what counts.

## Search

`search/`

The skeleton is a principal variation search with iterative deepening, aspiration
windows and a transposition table, as in any modern engine:

* **Pruning whole nodes**: reverse futility, razoring, null move with verification
  at high depth, ProbCut.
* **Pruning moves**: late quiet moves, futility, history, and losing exchanges.
* **Reductions** of late moves, also at the root (but no move is ever dropped
  there), adjusted by history, node type, checks and killers; one ply less when
  there is no move from the table.
* **Extensions**: singular moves, and checks near the horizon.
* **Quiescence**: captures and promotions that do not lose material, and quiet replies
  to a check until one of them holds. If the two best captures at a node do not help,
  only recaptures are tried after them, or there would be no end to it where dozens of
  pieces stand close together.

What differs is calibration, because nodes have five to ten times as many moves:

* Moves are generated and picked in stages, so a node that is cut off by its first
  move never generates the rest.
* Quiet moves are ordered by history and by what can be seen directly: does the
  move attack something, rescue something, or walk into a pawn? The latter works
  for squares nobody has been to before, which is most of them.
* History tables are indexed by piece and destination, folded onto a small torus
  of 16 by 16 (or 8 by 8) squares. Small tables learn faster than precise ones.
* The static evaluation is corrected by what searches of similar positions (same
  pawns, or same pieces of one side) found out.

Several threads can search together, sharing the transposition table.

**Time.** Games are long; 100 moves a side is ordinary. The planned time per move is
extended when the best move changes or the score drops, and cut short when the
decision is easy. Since every iteration takes about as long as all before it, no new
one is begun after a little more than half of that time. An engine that has used up
its clock can live off the increment for as long as it takes.

## Rules

`rules.rs`, `outcome.rs`, `insufficient.rs`, `attacks.rs`

All rules follow infinitechess.org: win conditions (checkmate, capture of a king or
of all kings, capture of everything, king of the hill), several or no kings,
promotion ranks and pieces per side, world borders, the move rule, threefold
repetition, and the list of material that counts as a draw. They were checked against
the website's own code as a black box: legal moves in about a thousand random
positions with all kinds of pieces, thousands of random games from beginning to end,
material verdicts, and perft numbers for all starting positions. Part of that is
recorded and repeated by `cargo test`, together with a comparison of 2,500 random
boards with the simplest possible implementation of the rules.

Every piece of the website is supported, including knightriders, huygens (which
jump by prime numbers) and roses (which move in circles). Not supported are the 4D
and 5D variants, which are played on a grid of separate boards. Three gigantic
showcases (Omega Squared, Cubed and Fourth) are left out of the list of variants.

## Speaking to the engine

`protocol.rs`, `icn.rs`

The engine speaks UCI over standard input and output. Positions are given in
Infinite Chess Notation or by the name of a variant:

```
position variant Classical moves 5,2>5,4 5,7>5,5
position icn w 0/100 1 (8|1) K5,1+|k5,8+|P1,2+|q4,8
go wtime 60000 btime 60000 winc 1000 binc 1000
```

`crates/wasm` and `web/` contain the browser version and an adapter for the
website's engine interface.

## Known limits, and ideas not yet tried

Further ideas, with the results of first attempts, are in [IDEAS.md](IDEAS.md).

* **The evaluation overlooks something important early in the game.** In matches
  against Apeiron (see the [README](../README.md#how-strong-is-it)), Limitless lost 370
  of 400 games with equal time. Twelve moves after the opening it believed itself ahead in
  70% of the games it was going to lose, when Apeiron typically saw itself three pawns
  ahead already; it agreed about twenty moves later. Searching deeper does not repair
  that. With sixteen times the time the match was even, and still Apeiron's scores at the
  same point of a game told more about the result, from a search to depth 8 against
  Limitless's 13 (though the two may count depth differently). What exactly is overlooked
  has not been examined. One suspicion is that the weights were fitted to games of
  Limitless against itself, in which neither side punishes what both overlook.
* Coordinates beyond 2^59 and positions with more than 60,000 pieces are rejected.
* Quiet moves of huygens are generated only up to a fixed distance.
* Exchange evaluation treats huygens and roses that are blocked at first as blocked
  for good.
* There is no neural network. The feature counts of the evaluation would be a
  natural input for a small one. A quick experiment with 13,000 games (32 and 16
  hidden units on all counts of both sides) predicted held-out results only 0.9%
  better than the fitted weights, so it would need far more data to pay for the
  time it costs. For comparison, the first fit of the weights gained 2.5%.
* Terms for escape squares of the king, pieces protected by pawns, the number of
  attackers, and threats depending on who is to move improved that prediction by
  0.2% together, and were left out.
* Mating a lone king in the open is not solved. With 10,000 nodes per move,
  `lab mates` succeeds with 25 of its 34 armies from every start and with three only
  sometimes. Six have never mated within 200 half-moves: king, rook and two knights;
  two kings and rook; king, two knights and six bishops of one colour; king, two hawks
  and bishop; and king with three hawks or three knightriders.
