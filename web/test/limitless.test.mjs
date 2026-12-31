/** The class around the WebAssembly module, and the module itself. */

import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { test } from "node:test";
import { Limitless } from "../limitless.js";
import { module, variants } from "./site.mjs";

const START = '[Variant "Classical"] ';

test("positions and how games end", () => {
  const engine = new Limitless(module, { hashMb: 1 });
  assert.equal(engine.setPosition(`${START} 5,2>5,4|5,7>5,5`), null);
  const moves = engine.moves();
  assert(moves.includes("7,1>6,3"));
  // Nonsense is refused and changes nothing.
  for (const icn of ["", "nonsense", `${START} 5,2>5,5`, "K1,1|zz3,3"]) {
    assert.throws(() => engine.setPosition(icn), Error, icn);
    assert(!engine.crashed);
  }
  assert.deepEqual(engine.moves(), moves);

  assert.deepEqual(engine.setPosition("b 1,8,1,8 K5,6|Q5,7|k5,8"), {
    result: "1-0",
    reason: "Checkmate",
  });
  assert.deepEqual(engine.moves(), []);
  assert.equal(engine.search({ depth: 3 }).move, null);
});

test("a search keeps its limits and explains itself", () => {
  const engine = new Limitless(module, { hashMb: 8 });
  engine.setPosition(START);
  const byDepth = engine.search({ depth: 5 });
  assert.equal(byDepth.depth, 5);
  assert.equal(byDepth.pv[0], byDepth.move);
  assert.equal(typeof byDepth.score, "number");
  assert.equal(byDepth.mate, null);
  assert(engine.search({ nodes: 3000 }).nodes < 4000);
  assert(engine.search({ moveTime: 100 }).time < 1000);
  assert(engine.search({ time: 1000.5, increment: 10 }).time < 1000);

  engine.setPosition("w 1,8,1,8 K5,6|R1,1|k5,8|p8,7");
  const { move, score, mate } = engine.search({ depth: 4 });
  assert.deepEqual([move, score, mate], ["1,1>1,8", null, 1]);

  for (const limits of [
    {},
    { level: 2 },
    { depth: NaN },
    { depth: 2, level: 4 },
  ])
    assert.throws(() => engine.search(limits), Error, JSON.stringify(limits));
  assert(!engine.crashed);
});

test("seeds decide what the lower levels play", () => {
  const play = (seed, level) => {
    const engine = new Limitless(module, { hashMb: 1, seed });
    engine.setPosition(START);
    return engine.search({ depth: 4, level }).move;
  };
  const seeds = [1, 2, 3, 4, 5, 6, 7, 8];
  assert(new Set(seeds.map((seed) => play(seed, 1))).size > 2);
  assert.equal(new Set(seeds.map((seed) => play(seed, 3))).size, 1);
  assert.equal(play(5, 1), play(5, 1));
});

test("a crash is final for the engine but not for the module", (t) => {
  const engine = new Limitless(module, { hashMb: 1 });
  engine.setPosition(START);
  t.mock.method(performance, "now", () => {
    throw new Error("the clock is broken");
  });
  assert.throws(
    () => engine.search({ depth: 3 }),
    /crashed: the clock is broken/,
  );
  t.mock.restoreAll();
  assert(engine.crashed);
  assert.throws(
    () => engine.search({ depth: 3 }),
    /crashed: the clock is broken/,
  );
  const another = new Limitless(module, { hashMb: 1 });
  another.setPosition(START);
  assert.notEqual(another.search({ depth: 3 }).move, null);
});

test("a panic says what has happened before the module traps", () => {
  let message;
  const { exports } = new WebAssembly.Instance(module, {
    limitless: {
      now: () => 0,
      panicked(address, length) {
        const bytes = new Uint8Array(exports.memory.buffer, address, length);
        message = new TextDecoder().decode(bytes);
      },
    },
  });
  exports.limitless_new(1, 1);
  assert.throws(() => exports.limitless_free(8, -1), WebAssembly.RuntimeError);
  assert.match(message, /^panicked at .*lib\.rs:\d+:\d+:\nno buffer/);
});

test("not enough memory is an ordinary error", () => {
  const { exports } = new WebAssembly.Instance(module, {
    limitless: { now: () => 0, panicked: () => assert.fail("a panic") },
  });
  // Use up the four gigabytes a module can address. Memory that is never written
  // to costs nothing.
  while (exports.limitless_alloc(2 ** 30) !== 0);
  assert.equal(exports.limitless_new(1024, 1), 0);
  assert.notEqual(exports.limitless_new(1, 1), 0);
  assert.equal(exports.limitless_alloc(-1), 0);
});

// Pointers and `usize` have 32 bits in WebAssembly, unlike everywhere else.
test(
  "distances that take more than 32 bits",
  { todo: "is_prime in geometry.rs must not convert distances to usize" },
  () => {
    const engine = new Limitless(module, { hashMb: 1 });
    // Huygens move by prime numbers. 2^32 + 15 is one, 2^32 + 3 is not.
    const capture = (distance) =>
      `w HU0,0|K0,-50|k9,9|q${distance},0|p5,5 0,0>${distance},0`;
    assert.throws(() => engine.setPosition(capture(2 ** 32 + 3)), /illegal/);
    assert.equal(engine.setPosition(capture(2 ** 32 + 15)), null);
  },
);

// Only the caller knows whether both have been built from the same source.
const native = process.env.LIMITLESS_BIN;
test(
  "the module plays exactly like the native engine",
  { skip: !native && "set LIMITLESS_BIN to a native engine to compare with" },
  () => {
    const nodes = (text) => text.replace(/ \d+ nps\s*$/, "");
    const engine = new Limitless(module);
    const expected = execFileSync(native, ["bench", "5"], { encoding: "utf8" });
    assert.equal(nodes(engine.bench(5)), nodes(expected));
    assert.equal(expected.trim().split("\n").length, variants.length + 1);
  },
);
