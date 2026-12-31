/** Plays the beginning of a game in every variant the engine knows. */

import assert from "node:assert/strict";
import { test } from "node:test";
import {
  EngineWorker,
  Referee,
  bordered,
  gameFrom,
  hasNativeEngine,
  nativeEngine,
  randomNumbers,
  variants,
} from "./site.mjs";

const PLIES = 24;

/**
 * What a human might play: any legal move or, if it can be continued, a much
 * longer one than the engine would ever think of.
 */
async function humanMove(referee, icn, moves, random) {
  const legal = referee.moves();
  const move = legal[Math.floor(random() * legal.length)];
  const [fromX, fromY, toX, toY] = move.match(/-?\d+/g).map(BigInt);
  const steps = BigInt(Math.floor(10 ** (15 * random())));
  const further = (from, to) =>
    from + steps * (to > from ? 1n : to < from ? -1n : 0n);
  const far = `${fromX},${fromY}>${further(fromX, toX)},${further(fromY, toY)}`;
  return referee.judge(icn, [...moves, far]).then(
    () => far,
    () => move,
  );
}

/** The engine plays both sides, but every third move is that of a human. */
async function play(engine, referee, icn, seed, options) {
  const random = randomNumbers(seed);
  const moves = [];
  const clock = options.clock && { ...options.clock };
  while (moves.length < PLIES && !(await referee.judge(icn, moves))) {
    if (moves.length % 3 === 1) {
      moves.push(await humanMove(referee, icn, moves, random));
      continue;
    }
    const move = await engine.move(gameFrom(icn, moves), { ...options, clock });
    assert.notEqual(move, null, engine.errors.join());
    moves.push(move);
    if (clock) {
      clock.time -= engine.time;
      assert(clock.time > 0, `lost on time after ${moves.length} plies`);
      clock.time += clock.increment;
    }
  }
  return moves;
}

test("every variant", { concurrency: 4 }, async (t) => {
  if (!hasNativeEngine)
    t.diagnostic(`no ${nativeEngine}; judging with the module alone`);
  assert.equal(variants.length, 20);
  const tests = variants.map(({ code, icn }, seed) =>
    t.test(code, async (t) => {
      const engine = await EngineWorker.start(t);
      const referee = new Referee(t);
      const start = bordered(icn);
      for (const level of [3, 2, 1])
        await play(engine, referee, start, seed + level, {
          level,
          moveTime: 25,
        });
      // On a busy machine anybody can lose on time. So what counts in this game are
      // looks at the clock. An idle machine needs about five milliseconds from one
      // to the next.
      const punctual = await EngineWorker.start(t, { tick: 5 });
      const clock = { time: 1500, increment: 60 };
      await play(punctual, referee, start, seed, { clock });
      for (const { errors, unread } of [engine, punctual]) {
        assert.deepEqual(errors, []);
        assert.deepEqual(unread, []);
      }
    }),
  );
  await Promise.all(tests);
});
