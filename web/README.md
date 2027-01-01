# Limitless in the browser

The engine as a WebAssembly module, and the scripts that make it an opponent on
[infinitechess.org](https://www.infinitechess.org).

## Building

```bash
web/build.sh
```

This needs the WebAssembly target of Rust
(`rustup target add wasm32-unknown-unknown`) and puts everything a website has to
serve into `web/dist/`:

| File | Content |
|---|---|
| `limitless.wasm` | The engine, built from `crates/wasm`. Just under 500 kB, or 170 kB compressed |
| `limitless.js` | A class around it, for use on any page |
| `adapter.js` | Translates between the messages of infinitechess.org and the engine |
| `worker.js` | The web worker, two lines that start the adapter |

The scripts are plain ES modules without dependencies.

## On any page

```js
import { Limitless } from "./limitless.js";

const engine = new Limitless(await Limitless.compile("limitless.wasm"));
engine.setPosition("w (8|1) K5,1+|R8,1+|P2,7|k5,8 5,1>7,1|5,8>4,8");
const { move, score, mate, pv } = engine.search({ moveTime: 1000 });
```

Positions and moves are in ICN, the notation of the website. A search blocks its
thread and cannot be interrupted, so it belongs in a worker.

## On infinitechess.org

This describes the website as it was in October 2026.

**The worker.** The website runs `engines/<name>.js` as a module worker, and
`<name>` is how it refers to the engine everywhere else. Copy `web/dist/` to
`engines/limitless/`, add a file `engines/limitless.ts`, and make it an entry point
of the build:

```ts
import { serve } from "./limitless/adapter.js";

serve(self, new URL("./limitless/limitless.wasm", import.meta.url));
```

The second argument is the address of the module. If the build gives the file
another name or place, pass that. TypeScript has to be told to accept JavaScript
(`allowJs`).

**The dictionary of engines** gets an entry with the key `limitless`:

| Field | Value |
|---|---|
| `displayName` | `"Limitless"` |
| `maxStrengthLevel` | `3` |
| `defaultTimeLimitPerMoveMillis` | `4000` |
| `worldBorder` | `10n ** 15n` |

The engine is exact up to coordinates of 2^59, almost 600 times as far. But the
website measures the border from the starting position, which in a custom game may
be anywhere, and a border beyond 2^59 would let people go where the engine cannot
follow.

**Menus.** The play menu and the board editor each name their engine in the code,
so both need to learn that there is a choice.

**The capability card** says what can be played:

| | Supported | Not supported |
|---|---|---|
| Variants | All of `crates/limitless/src/variants.txt`: the whole list of the website, except | `4x4x4x4_Chess` and `5D_Chess`, where pieces move in their own way; `Omega_Squared`, `Omega_Cubed` and `Omega_Fourth`, which are too large |
| Pieces | All types, royal queens included. Those that belong to nobody count as obstacles | Pieces of a third player |
| Number of pieces | About 500, most of them pawns or obstacles | More are accepted and answered in time, but seen badly: with 1000 pieces a few seconds are enough for depth 1 to 5, with 2000 not even for that |
| Turn order | White and Black alternate; either may begin | Anything else |
| Ways to win | All five, in any combination and different for each side | |
| Promotion | Any number of ranks, any types | |
| Border | Any, also on some sides only. Pieces have to be inside | |
| Coordinates | Up to 2^59 = 576460752303423488 in every direction | |
| Slide limit | | It is ignored, so moves may turn out illegal |

### What to expect from the worker

* It posts `'readyok'` when the engine is ready. If the module cannot be loaded, it
  throws an exception, which the page receives as an `error` event.
* Every request gets exactly one answer. `null` instead of a move means that there
  is no legal move, or that the request makes no sense to the engine; the console
  has the reason. The website treats that as a resignation, so it should not offer
  what is not supported.
* Requests with `requestGeneratedMoves` are answered with the moves the engine takes
  into consideration, which on an open board is a selection.
* With a clock, the engine manages its time by itself and keeps 50 ms in reserve for
  the way of the messages. It reckons with at most an hour on the clock and a minute
  per move, so even with endless time it usually answers within about two minutes.
  Without a clock it uses `engineConfig.engineTimeLimitPerMoveMillis`. If there is
  only one legal move, it plays that at once.
* It remembers what it has found out during a game (64 MiB of hash table), but every
  request is understood on its own.
* Should the engine crash, the worker reports that on the console, starts a new one
  and has it answer after a short look at the position.

### Strength

Level 3 is everything the engine has. The others look for the best move among only
400 (level 1) or 6000 positions (level 2). Then they draw lots between that move and
a few random ones that seem at most 1.2 or 0.4 pawns worse. So they vary their play,
follow no plan and overlook what takes a few moves to work, but do not leave pieces
hanging. The numbers are in `crates/wasm/src/session.rs`, along with a way to
measure what they do.

The steps are large. In matches of 40 games in four variants, level 2 won every game
against level 1, and level 3, with 50,000 positions or a quarter of a second per
move, won every game against level 2.

### Limits of the platform

* One thread. WebAssembly can use more only on pages that are isolated from other
  origins, which the website is not.
* It is about three quarters as fast as the native engine. Apart from that, both are
  the same: they visit the same positions and play the same moves.

## Tests

```bash
cargo build --release
web/build.sh
LIMITLESS_BIN=target/release/limitless node --test web/test/*.test.mjs
```

The tests run the real worker and the real module in Node, 20 or newer, with a
website that has been reduced to its messages. The native engine judges whether the
moves are legal and compares its benchmark with that of the module. Without
`LIMITLESS_BIN` the comparison is left out. No browser takes part in this; so far the
worker has been tried by hand in Chromium only.
