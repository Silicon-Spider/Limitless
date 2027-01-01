/**
 * The other side of the conversation: what infinitechess.org sends to an engine,
 * and referees who judge the answers.
 */

import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { existsSync, readFileSync } from "node:fs";
import { createInterface } from "node:readline";
import { Worker } from "node:worker_threads";
import { Limitless } from "../limitless.js";

const here = (path) => new URL(path, import.meta.url);
const WASM = here("../dist/limitless.wasm");

if (!existsSync(WASM)) throw new Error("run web/build.sh first");
export const module = await Limitless.compile(readFileSync(WASM));

/** The variants the engine knows: `{ code, name, icn }`. */
export const variants = readFileSync(
  here("../../crates/limitless/src/variants.txt"),
  "utf8",
)
  .split("\n")
  .filter((line) => line && !line.startsWith("#"))
  .map((line) => {
    const [code, name, icn] = line.split("\t");
    return { code, name, icn };
  });

/** Distance to the edge of the board that the engine is registered with. */
export const BORDER = 10n ** 15n;

/**
 * Adds the border to a starting position that has none. The website measures the
 * distance from the box around the pieces.
 */
export function bordered(icn) {
  if (/ -?\d+,-?\d+,-?\d+,-?\d+ /.test(icn)) return icn;
  const pieces = icn.slice(icn.lastIndexOf(" ") + 1);
  const edges = [0, 1].flatMap((axis) => {
    const values = pieces
      .match(/-?\d+,-?\d+/g)
      .map((square) => Number(square.split(",")[axis]));
    return [
      BigInt(Math.min(...values)) - BORDER,
      BigInt(Math.max(...values)) + BORDER,
    ];
  });
  return icn.replace(pieces, `${edges} ${pieces}`);
}

// ---------------------------------------------------------------------------
// Messages
// ---------------------------------------------------------------------------

/** Piece numbers of the website, without the owner's share. */
const TYPES = {
  vo: 0,
  ob: 1,
  k: 2,
  gi: 3,
  ca: 4,
  ze: 5,
  nr: 6,
  am: 7,
  q: 8,
  rq: 9,
  ha: 10,
  ch: 11,
  ar: 12,
  ce: 13,
  rc: 14,
  ro: 15,
  n: 16,
  gu: 17,
  hu: 18,
  r: 19,
  b: 20,
  p: 21,
};

const NEUTRAL = 0;
const WHITE = 1;
const BLACK = 2;

function typeOf(code) {
  const kind = TYPES[code.toLowerCase()];
  assert.notEqual(kind, undefined, code);
  if (kind <= TYPES.ob) return kind + 22 * NEUTRAL;
  return kind + 22 * (code === code.toLowerCase() ? BLACK : WHITE);
}

const pair = (text) => text.split(",").map(BigInt);

/** `(a|b)` as an object with the keys 1 and 2. */
function perPlayer(text, read) {
  const [white, black] = text.slice(1, -1).split("|").map(read);
  return { [WHITE]: white, [BLACK]: black };
}

/**
 * The website's description of a game, made from ICN in the strict form.
 *
 * @param {string} icn the starting position
 * @param {string[]} moves
 */
export function gameFrom(icn, moves = []) {
  const gameRules = {
    turnOrder: [WHITE, BLACK],
    winConditions: { [WHITE]: ["checkmate"], [BLACK]: ["checkmate"] },
  };
  const state = { specialRights: new Set() };
  const position = new Map();
  let fullMove = 1;
  for (const part of icn.split(" ")) {
    let match;
    if (part === "w" || part === "b") {
      if (part === "b") gameRules.turnOrder.reverse();
    } else if (/^-?\d+,-?\d+$/.test(part)) {
      const [x, y] = pair(part);
      const forward = gameRules.turnOrder[0] === BLACK ? 1n : -1n;
      state.enpassant = { square: [x, y], pawn: [x, y + forward] };
    } else if ((match = /^(\d+)\/(\d+)$/.exec(part))) {
      state.moveRuleState = Number(match[1]);
      gameRules.moveRule = Number(match[2]);
    } else if (/^\d+$/.test(part)) {
      fullMove = Number(part);
    } else if (/^\([-\d|]/.test(part)) {
      const sides = perPlayer(part, (side) => {
        const [ranks, codes = "q,r,b,n"] = side.split(";");
        return {
          ranks: ranks ? ranks.split(",").map(BigInt) : [],
          allowed: ranks ? codes.split(",").map((code) => TYPES[code]) : [],
        };
      });
      const all = (key) => ({
        [WHITE]: sides[WHITE][key],
        [BLACK]: sides[BLACK][key],
      });
      gameRules.promotionRanks = all("ranks");
      gameRules.promotionsAllowed = all("allowed");
    } else if (/^\([a-z]/.test(part)) {
      gameRules.winConditions = perPlayer(part, (side) => side.split(","));
    } else if (/^[a-z,]+$/.test(part)) {
      const list = part.split(",");
      gameRules.winConditions = { [WHITE]: list, [BLACK]: [...list] };
    } else if (/^[-\d_]+(,[-\d_]+){3}$/.test(part)) {
      const [left, right, bottom, top] = part
        .split(",")
        .map((edge) => (edge === "_" ? null : BigInt(edge)));
      gameRules.worldBorder = { left, right, bottom, top };
    } else {
      for (const piece of part.split("|")) {
        const [, code, square, special] =
          /^([A-Za-z]+)(-?\d+,-?\d+)(\+?)$/.exec(piece) ??
          assert.fail(`cannot read ${piece}`);
        position.set(square, typeOf(code));
        if (special) state.specialRights.add(square);
      }
    }
  }
  return {
    metadata: { Event: "Casual game", Site: "https://www.infinitechess.org/" },
    position,
    gameRules,
    fullMove,
    state_global: state,
    moves: moves.map((token) => {
      const [startCoords, endCoords] = token.split("=")[0].split(">").map(pair);
      return { startCoords, endCoords, token, flags: {} };
    }),
  };
}

/**
 * Everything the website puts into a request.
 *
 * @param {object} lf
 * @param {object} [options]
 * @param {number} [options.moveTime] milliseconds per move, sent in any case
 * @param {{ time: number, increment: number }} [options.clock] the engine's own
 * @param {number} [options.level]
 */
export function request(lf, { moveTime = 30, clock, level } = {}) {
  const { turnOrder } = lf.gameRules;
  const youAreColor = turnOrder[lf.moves.length % turnOrder.length];
  const message = {
    lf,
    stringGamefile: '{"position":{"$$type":"Map","value":[]}}',
    youAreColor,
    engineConfig: {
      engineTimeLimitPerMoveMillis: moveTime,
      strengthLevel: level,
    },
    wtime: undefined,
    btime: undefined,
    winc: undefined,
    binc: undefined,
  };
  if (clock) {
    // Mixing the clocks up would be a pity, so make that noticeable.
    const other = { time: 10_000_000, increment: 100_000 };
    const [white, black] =
      youAreColor === WHITE ? [clock, other] : [other, clock];
    Object.assign(message, {
      wtime: white.time,
      winc: white.increment,
      btime: black.time,
      binc: black.increment,
    });
  }
  return message;
}

// ---------------------------------------------------------------------------
// The engine
// ---------------------------------------------------------------------------

/** Milliseconds after which an answer is not expected to come any more. */
const PATIENCE = 60_000;

/** web/worker.js in a thread, see scope.mjs. */
export class EngineWorker {
  /** What the worker has printed with `console.error`. */
  errors = [];
  /** Functions of the module that have been called. */
  calls = [];
  /**
   * Milliseconds the worker took for its latest message, not counting how long the
   * message had to wait until the test, which may be busy, took notice of it.
   */
  time = 0;
  #thread;
  #messages = [];
  #waiting = [];
  #failure = null;

  /**
   * @param {TestContext} t the test, at whose end the worker is stopped
   * @param {object} [options]
   * @param {string | null} [options.wasm] what the worker finds when it loads
   *     the module
   * @param {number} [options.crashes] searches that crash
   * @param {number} [options.tick] milliseconds that pass whenever the engine
   *     looks at the clock, and only then. Without it, time is what it always is.
   */
  constructor(t, { wasm = WASM.href, crashes = 0, tick } = {}) {
    t.after(() => this.#thread.terminate());
    this.#thread = new Worker(here("scope.mjs"), {
      workerData: { wasm, crashes, tick },
    });
    this.#thread.on("message", ({ message, time, error, call }) => {
      if (error !== undefined) this.errors.push(error);
      else if (call !== undefined) this.calls.push(call);
      else {
        this.#messages.push(message);
        this.time = time;
      }
      this.#deliver();
    });
    this.#thread.on("error", (error) => {
      this.#failure = error;
      this.#deliver();
    });
  }

  static async start(t, options) {
    const worker = new EngineWorker(t, options);
    assert.equal(await worker.next(), "readyok");
    return worker;
  }

  #deliver() {
    while (this.#waiting.length && (this.#messages.length || this.#failure)) {
      const { resolve, reject } = this.#waiting.shift();
      if (this.#messages.length) resolve(this.#messages.shift());
      else reject(this.#failure);
    }
  }

  send(message) {
    this.#thread.postMessage(message);
  }

  /** The next message of the worker. */
  next() {
    return new Promise((resolve, reject) => {
      const timer = setTimeout(() => reject(new Error("no answer")), PATIENCE);
      const done = (settle) => (value) => {
        clearTimeout(timer);
        settle(value);
      };
      this.#waiting.push({ resolve: done(resolve), reject: done(reject) });
      this.#deliver();
    });
  }

  /** Messages that nobody has asked for. */
  get unread() {
    return this.#messages;
  }

  ask(message) {
    this.send(message);
    return this.next();
  }

  /** Asks for a move, which must be a move or null. */
  async move(lf, options) {
    const { type, data } = await this.ask(request(lf, options));
    assert.equal(type, "move");
    if (data !== null)
      assert.match(data, /^-?\d+,-?\d+>-?\d+,-?\d+(=[A-Za-z]{1,2})?$/);
    return data;
  }
}

// ---------------------------------------------------------------------------
// Referees
// ---------------------------------------------------------------------------

const TARGET = process.env.CARGO_TARGET_DIR ?? here("../../target").pathname;
export const nativeEngine =
  process.env.LIMITLESS_BIN ?? `${TARGET}/release/limitless`;
export const hasNativeEngine = existsSync(nativeEngine);

/**
 * Judges games by the rules, without help from the worker: with the module in
 * the thread of the test, and with the native engine if it has been built.
 */
export class Referee {
  #engine = new Limitless(module, { hashMb: 1, seed: 1 });
  #native;
  #lines;

  /** @param {TestContext} t the test for which the referee works */
  constructor(t) {
    if (!hasNativeEngine) return;
    this.#native = spawn(nativeEngine, {
      stdio: ["pipe", "pipe", "inherit"],
    });
    this.#lines = createInterface({ input: this.#native.stdout })[
      Symbol.asyncIterator
    ]();
    t.after(() => this.#native.stdin.end());
  }

  /**
   * Fails if one of the moves is illegal.
   *
   * @returns {{ result: string, reason: string } | null} how the game has ended
   */
  async judge(icn, moves) {
    const ending = this.#engine.setPosition(`${icn} ${moves.join("|")}`);
    if (this.#native) {
      const text = moves.length ? ` moves ${moves.join(" ")}` : "";
      this.#native.stdin.write(`position icn ${icn}${text}\nisready\n`);
      // If there is something wrong with the game, the engine says so first.
      assert.equal((await this.#lines.next()).value, "readyok");
    }
    return ending;
  }

  /** Legal moves in the position that was judged last. */
  moves() {
    return this.#engine.moves();
  }
}

/** Reproducible random numbers from 0 to 1, by the method of Lehmer. */
export function randomNumbers(seed) {
  const modulus = 2 ** 31 - 1;
  let state = 1 + ((seed * 1_000_003) % (modulus - 1));
  return () => {
    state = (state * 48271) % modulus;
    return state / modulus;
  };
}
