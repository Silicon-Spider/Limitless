/** Requests that need special care, and what the worker makes of them. */

import assert from "node:assert/strict";
import { test } from "node:test";
import { chooseLimits, startIcn } from "../adapter.js";
import { Limitless } from "../limitless.js";
import {
  BORDER,
  EngineWorker,
  Referee,
  bordered,
  gameFrom,
  module,
  request,
  variants,
} from "./site.mjs";

const CLASSICAL = variants.find(({ code }) => code === "Classical").icn;

/** Rules that can be different for each player. */
const PER_PLAYER = ["winConditions", "promotionRanks", "promotionsAllowed"];

/** Time to find an obvious move even if the machine is busy. */
const ENOUGH = { moveTime: 500 };

/** An engine that is expected to have no complaints, and a referee. */
async function meet(t) {
  const engine = await EngineWorker.start(t);
  const referee = new Referee(t);
  t.after(() => {
    assert.deepEqual(engine.errors, []);
    assert.deepEqual(engine.unread, []);
  });
  return { engine, referee };
}

/** The answer to a debug request. */
async function generated(engine, lf) {
  const { type, data } = await engine.ask({
    ...request(lf),
    requestGeneratedMoves: true,
  });
  assert.equal(type, "generatedMoves");
  return data;
}

test("nothing gets lost in the translation to ICN", async (t) => {
  // All the things a description can contain, and pieces no variant has.
  const everything =
    "b 4,3 3/100 7 (8,17;n,q|) _,20,-30,_ (checkmate,koth|allpiecescaptured) " +
    "P4,4|p5,4|K0,0+|rc9,9+|ob2,2|vo3,3|RQ-7,-7|hu1,1|CA5,5|gi6,6|ZE7,8|ce8,7";
  for (const icn of [everything, ...variants.map(({ icn }) => icn)]) {
    const { position, gameRules, state_global } = gameFrom(icn);
    const again = gameFrom(startIcn(gameFrom(icn)));
    assert.deepEqual(again.position, position, icn);
    assert.deepEqual(again.gameRules, gameRules, icn);
    assert.deepEqual(again.state_global, state_global, icn);
    // What the players have may be in a Map as well.
    const maps = gameFrom(icn);
    for (const rule of PER_PLAYER.filter((rule) => gameRules[rule]))
      maps.gameRules[rule] = new Map([
        [1, gameRules[rule][1]],
        [2, gameRules[rule][2]],
      ]);
    assert.equal(startIcn(maps), startIcn(gameFrom(icn)));
  }
  // The engine understands it, too.
  const { engine } = await meet(t);
  const moves = await generated(engine, gameFrom(everything));
  assert(moves.includes("5,4>4,3"));
});

test("promotions", async (t) => {
  const { engine, referee } = await meet(t);
  for (const [icn, move] of [
    ["w (8|1) 1,8,1,8 P1,7|K5,6|k5,8", "1,7>1,8=Q"],
    ["b (8|1) 1,8,1,8 p1,2|k5,3|K5,1", "1,2>1,1=q"],
    ["w (8;n,q,am|1;n,q,am) 1,8,1,8 P1,7|K5,6|k5,8", "1,7>1,8=AM"],
    ["b (8;n,q,am|1;n,q,am) 1,8,1,8 p1,2|k5,3|K5,1", "1,2>1,1=am"],
    // Nothing else is allowed here, and nothing else can move.
    ["w (8;n|1;n) 1,8,1,8 K1,1|q3,2|P5,7|k8,6", "5,7>5,8=N"],
    // More than one rank per player.
    ["w (8,17|1,10) P1,16|K5,14|k5,17|p9,9|P9,8", "1,16>1,17=Q"],
  ]) {
    assert.equal(await engine.move(gameFrom(icn), ENOUGH), move, icn);
    await referee.judge(icn, [move]);
  }
});

test("a game with a promotion", async (t) => {
  const { engine, referee } = await meet(t);
  const text =
    "4,2>4,4|4,7>4,6|4,4>4,5|3,7>3,5|4,5>3,6|6,8>3,11|3,6>2,7|3,11>-4,4|2,7>1,8=Q";
  const moves = text.split("|");
  const reply = await engine.move(gameFrom(CLASSICAL, moves));
  await referee.judge(CLASSICAL, [...moves, reply]);
});

test("en passant", async (t) => {
  const { engine, referee } = await meet(t);
  // A pawn gives check, and nothing helps but capturing it on the way.
  const icn = "w (8|1) 1,8,1,8 P4,2+|p5,4|k5,5|R4,1|R6,1|Q8,6|N3,3|K1,1";
  const [check, reply] = ["4,2>4,4", "5,4>4,3"];
  assert.equal(await engine.move(gameFrom(icn, [check])), reply);
  await referee.judge(icn, [check, reply]);

  // The same if the double step came before the starting position.
  const lf = gameFrom(
    "b 4,3 (8|1) 1,8,1,8 P4,4|p5,4|k5,5|R4,1|R6,1|Q8,6|N3,3|K1,1",
  );
  for (const square of [[4n, 3n], [4, 3], "4,3"]) {
    lf.state_global.enpassant.square = square;
    assert.equal(await engine.move(lf), reply);
  }
});

test("an en passant square that makes no sense means nothing", async (t) => {
  const { engine } = await meet(t);
  const lf = gameFrom("b (8|1) 1,8,1,8 P4,4|p5,4|P7,4|B7,3|k5,8|q6,6|K1,1");
  for (const square of [
    [2n, 3n], // No pawn stands on 2,4.
    [5n, 3n], // The pawn on 5,4 belongs to Black.
    [7n, 3n], // The bishop would have been in the way.
  ]) {
    lf.state_global.enpassant = { square, pawn: [square[0], 4n] };
    assert.notEqual(await engine.move(lf), null);
    assert(!(await generated(engine, lf)).includes("5,4>4,3"));
  }
});

test("pieces that belong to nobody are in the way", async (t) => {
  const { engine } = await meet(t);
  const lf = gameFrom("w (8|1) 1,8,1,8 R1,1|K5,1|k5,8|p1,8");
  assert((await generated(engine, lf)).includes("1,1>1,8"));
  lf.position.set("1,4", 8); // a queen without an owner
  const moves = await generated(engine, lf);
  assert(moves.includes("1,1>1,4"), "it can be taken");
  assert(!moves.includes("1,1>1,8"), "and is in the way until then");
});

test("castling requires a special right", async (t) => {
  const { engine, referee } = await meet(t);
  const icn = "w K5,1+|R8,1+|R-200,1+|k5,8|p5,7";
  const castling = ["5,1>7,1", "5,1>3,1"];
  const lf = gameFrom(icn);
  const possible = async () => {
    const moves = await generated(engine, lf);
    return castling.map((move) => moves.includes(move));
  };
  assert.deepEqual(await possible(), [true, true]);
  lf.state_global.specialRights.delete("8,1");
  assert.deepEqual(await possible(), [false, true]);
  lf.state_global.specialRights.clear();
  assert.deepEqual(await possible(), [false, false]);

  const reply = await engine.move(gameFrom(icn, [castling[1]]));
  await referee.judge(icn, [castling[1], reply]);
});

test("so does the double step of a pawn", async (t) => {
  const { engine } = await meet(t);
  const lf = gameFrom("w K0,0|P4,2+|P6,2|k5,8");
  const moves = await generated(engine, lf);
  assert(moves.includes("4,2>4,4"));
  assert(!moves.includes("6,2>6,4"));
});

test("borders", async (t) => {
  const { engine } = await meet(t);
  // The king stands in the corner of a board that has no left and no lower
  // edge, and the rook leaves it one square.
  const lf = gameFrom("w _,0,_,0 K0,0|r-1,-50|k-9,-9");
  assert.equal(lf.gameRules.worldBorder.left, null);
  assert.deepEqual(await generated(engine, lf), ["0,0>0,-1"]);
  assert.equal(await engine.move(lf), "0,0>0,-1");
  // Numbers will do as well as BigInts.
  lf.gameRules.worldBorder = { left: -9, right: 0, bottom: -50, top: 0 };
  assert.deepEqual(await generated(engine, lf), ["0,0>0,-1"]);
  // Without any edge the king has four more squares.
  const open = { left: null, right: null, bottom: null, top: null };
  for (const border of [open, undefined]) {
    lf.gameRules.worldBorder = border;
    assert.equal((await generated(engine, lf)).length, 5);
  }
});

test("the end of the game is not an error", async (t) => {
  const { engine } = await meet(t);
  const stalemate = gameFrom("w 1,8,1,8 K1,1|q3,2|k8,8");
  assert.equal(await engine.move(stalemate), null);
  assert.deepEqual(await generated(engine, stalemate), []);
});

test("other ways to win", async (t) => {
  const { engine } = await meet(t);
  const lf = gameFrom("w royalcapture K1,1|R5,5|k5,9|q9,9");
  assert.equal(await engine.move(lf, ENOUGH), "5,5>5,9");
});

test("coordinates of any size", async (t) => {
  const { engine, referee } = await meet(t);
  // A queen on the very edge of the board. One step more is too much.
  const start = bordered(CLASSICAL);
  const [x, y] = [4n + BORDER, 1n - BORDER];
  const game = [`4,1>${x},${y}`];
  game.push(await engine.move(gameFrom(start, game)));
  await referee.judge(start, game);
  await assert.rejects(
    referee.judge(start, [`4,1>${x + 1n},${y - 1n}`]),
    /illegal/,
  );

  // Every digit counts. Beyond 2^53 ordinary numbers have gaps, and 2^59 is as
  // far as the engine goes.
  for (const edge of [BORDER, 2n ** 53n + 1n, 2n ** 59n]) {
    const icn = `w K0,0|R${edge},7|q${edge},${-edge}|k40,3|p5,5|p6,6`;
    const move = await engine.move(gameFrom(icn), ENOUGH);
    assert.equal(move, `${edge},7>${edge},${-edge}`);
    await referee.judge(icn, [move]);
  }
});

test("debug requests list legal moves and never play one", async (t) => {
  const { engine, referee } = await meet(t);
  for (const { code, icn } of variants) {
    const moves = await generated(engine, gameFrom(icn));
    assert(moves.length > 0, code);
    assert.equal(new Set(moves).size, moves.length, code);
    for (const move of moves) await referee.judge(icn, [move]);
  }
  // It does not matter here what a pawn turns into.
  const lf = gameFrom("w (8|1) P1,7|K5,6|k9,9");
  const moves = await generated(engine, lf);
  assert.equal(moves.filter((move) => move.startsWith("1,7>")).length, 1);
  assert(moves.includes("1,7>1,8"));
});

test("the game can continue from any position", async (t) => {
  const { engine, referee } = await meet(t);
  const game = "5,2>5,4|5,7>5,5|7,1>6,3|2,8>3,6|6,1>3,4|7,8>6,6|5,1>7,1".split(
    "|",
  );
  for (const plies of [1, 5, 2, 7, 7, 0, 3]) {
    const moves = game.slice(0, plies);
    const reply = await engine.move(gameFrom(CLASSICAL, moves));
    await referee.judge(CLASSICAL, [...moves, reply]);
  }
});

test("the time per move counts only without a clock", async (t) => {
  const { engine } = await meet(t);
  const lf = gameFrom(CLASSICAL);
  const measure = async (options) => {
    const start = performance.now();
    assert.notEqual(await engine.move(lf, options), null);
    return performance.now() - start;
  };
  for (const clock of [undefined, { time: 0, increment: 0 }]) {
    const time = await measure({ moveTime: 400, clock });
    assert(time > 350 && time < 2000, `${time} ms instead of 400`);
  }
  const clock = { time: 2000, increment: 20 };
  const time = await measure({ moveTime: 60_000, clock });
  assert(time < 1000, `${time} ms with two seconds on the clock`);
});

test("clocks that make no sense", () => {
  const choose = (time, increment) =>
    chooseLimits({
      youAreColor: 2,
      engineConfig: { engineTimeLimitPerMoveMillis: 700 },
      wtime: 5000,
      btime: time,
      winc: 50,
      binc: increment,
    });
  // There is a time per move for games without a clock.
  for (const nothing of [0, -1, NaN, Infinity, undefined, null, "", {}])
    assert.deepEqual(choose(nothing, nothing), { moveTime: 700, level: 3 });
  assert.deepEqual(choose(20, 0), { time: 0, increment: 0, level: 3 });
  assert.deepEqual(choose(undefined, 90), { time: 0, increment: 90, level: 3 });
  // Forty minutes plus twenty seconds, the most the website suggests, count in
  // full, but nobody wants to wait for a day, let alone for ages.
  const most = { time: 2_399_950, increment: 20_000, level: 3 };
  assert.deepEqual(choose(2_400_000, 20_000), most);
  const engine = new Limitless(module, { hashMb: 1 });
  engine.setPosition(CLASSICAL);
  for (const ages of [2 ** 53, 1e21, Number.MAX_VALUE, 10n ** 30n]) {
    const limits = choose(ages, ages);
    assert(limits.time <= 3_600_000 && limits.increment <= 60_000);
    assert.notEqual(engine.search({ ...limits, depth: 1 }).move, null);
    const { moveTime } = chooseLimits({
      engineConfig: { engineTimeLimitPerMoveMillis: ages },
    });
    assert(moveTime <= 3_600_000);
  }
});

/** Sixteen queens that all attack each other, which leads to endless captures. */
const THICKET =
  "w K30,-20|k-37,20|" +
  Array.from({ length: 16 }, (_, i) => {
    const [x, y] = [i % 4, Math.floor(i / 4)];
    return `${(x + y) % 2 ? "q" : "Q"}${x},${y}`;
  }).join("|");

test("no level gets lost in a thicket", async (t) => {
  const { engine, referee } = await meet(t);
  for (const level of [1, 2, 3]) {
    const move = await engine.move(gameFrom(THICKET), { moveTime: 200, level });
    assert(engine.time < 2000, `level ${level}: ${engine.time} ms, not 200`);
    await referee.judge(THICKET, [move]);
  }
});

test("no time is spent on the only legal move", async (t) => {
  const { engine } = await meet(t);
  const lf = gameFrom("w 1,8,1,8 K1,1|q3,2|P5,4|k8,8");
  const start = performance.now();
  assert.equal(await engine.move(lf, { moveTime: 60_000 }), "5,4>5,5");
  assert(performance.now() - start < 1000);
});

test("only a new game clears the memory", async (t) => {
  const { engine } = await meet(t);
  const game = "5,2>5,4|5,7>5,5|7,1>6,3|2,8>3,6|2,1>3,3".split("|");
  const count = (name) => engine.calls.filter((call) => call === name).length;
  await engine.move(gameFrom(CLASSICAL, game.slice(0, 1)));
  await engine.move(gameFrom(CLASSICAL, game.slice(0, 3)));
  await generated(engine, gameFrom("w K0,0|R1,1|k9,9"));
  await engine.move(gameFrom(CLASSICAL, game));
  assert.equal(count("limitless_search"), 3);
  assert.equal(count("limitless_new_game"), 0);
  await engine.move(gameFrom("w K0,0|R1,1|k9,9|p9,8"));
  assert.equal(count("limitless_new_game"), 1);
  assert.equal(count("limitless_new"), 1);
});

test("nonsense gets an answer, too", async (t) => {
  const engine = await EngineWorker.start(t);
  const changed = (change) => {
    const lf = gameFrom(CLASSICAL);
    change(lf);
    return request(lf);
  };
  for (const [what, message] of Object.entries({
    nothing: undefined,
    null: null,
    "a number": 42,
    "a text": "go",
    "an empty object": {},
    "no game": { ...request(gameFrom(CLASSICAL)), lf: null },
    "an empty game": { ...request(gameFrom(CLASSICAL)), lf: {} },
    "an illegal move": request(gameFrom(CLASSICAL, ["5,2>5,5"])),
    "a move without text": changed((lf) => lf.moves.push({})),
    "an unknown piece": changed((lf) => lf.position.set("0,0", 200)),
    "a third player's piece": changed((lf) => lf.position.set("0,0", 74)),
    "half a square": changed((lf) => lf.position.set("1.5,3", 43)),
    "a square beyond the limit": changed((lf) =>
      lf.position.set(`${2n ** 59n + 1n},0`, 43),
    ),
    "a piece beyond the border": changed((lf) => {
      lf.gameRules.worldBorder = { left: 2n, right: 8n, bottom: 1n, top: 8n };
    }),
    "three players": changed((lf) => {
      lf.gameRules.turnOrder = [1, 2, 3];
    }),
    "an unknown way to win": changed((lf) => {
      lf.gameRules.winConditions[1] = ["threecheck"];
    }),
    "no way to win": changed((lf) => {
      lf.gameRules.winConditions = { 1: [], 2: [] };
    }),
    "a variant with its own movement": changed((lf) => {
      lf.metadata.Variant = "4×4×4×4 Chess";
    }),
  })) {
    engine.errors.length = 0;
    const move = await engine.ask(message);
    assert.deepEqual(move, { type: "move", data: null }, what);
    assert.equal(engine.errors.length, 1, what);
    if (typeof message !== "object") continue;
    const debug = await engine.ask({ ...message, requestGeneratedMoves: true });
    assert.deepEqual(debug, { type: "generatedMoves", data: [] }, what);
  }
  // None of this has done any damage.
  assert.notEqual(await engine.move(gameFrom(CLASSICAL)), null);
  assert.deepEqual(engine.unread, []);
});

test("a crash costs the engine its memory but not the game", async (t) => {
  const engine = await EngineWorker.start(t, { crashes: 1 });
  assert.notEqual(await engine.move(gameFrom(CLASSICAL)), null);
  assert.equal(engine.errors.length, 1);
  assert.match(engine.errors[0], /crashed: no time/);
});

test("two crashes in a row are a reason to give up", async (t) => {
  const engine = await EngineWorker.start(t, { crashes: 2 });
  assert.equal(await engine.move(gameFrom(CLASSICAL)), null);
  assert.equal(engine.errors.length, 2);
  // But not for good.
  assert.notEqual(await engine.move(gameFrom(CLASSICAL)), null);
});

test("the website notices if the module cannot be loaded", async (t) => {
  for (const wasm of [null, import.meta.url]) {
    const engine = new EngineWorker(t, { wasm });
    await assert.rejects(engine.next());
    assert.deepEqual(engine.unread, []);
  }
});
