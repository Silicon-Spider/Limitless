/**
 * The conversation with infinitechess.org.
 *
 * The website starts one worker per game and waits for `'readyok'`. After that
 * it sends a request whenever it is the engine's turn. A request contains the
 * whole game, from the starting position to the latest move, so nothing here
 * depends on earlier requests except how quickly the engine finds its way.
 * Every request gets exactly one answer:
 *
 * - `{ type: 'generatedMoves', data: ['5,2>5,4', ...] }` if it contains
 *   `requestGeneratedMoves: true`, which the website uses for debugging;
 * - `{ type: 'move', data: '1,7>1,8=Q' }` otherwise. No move, `data: null`, makes
 *   the website resign on behalf of the engine.
 */

import { Limitless } from "./limitless.js";

/**
 * ICN codes in the order of the website's piece numbers. The number of a piece
 * is its place in this list plus 22 times its owner: 0 for the neutral pieces, 1
 * for White, 2 for Black.
 */
const CODES =
  "vo ob k gi ca ze nr am q rq ha ch ar ce rc ro n gu hu r b p".split(" ");

/** Here pieces move in ways of their own, which the engine does not know. */
const UNSUPPORTED_VARIANTS = /^(4.4.4.4|5D)/i;

/**
 * Milliseconds that pass on the clock without anybody thinking, while messages
 * are under way and the page is busy.
 */
const MARGIN = 50;

/** Milliseconds per move if a request says nothing about time. */
const DEFAULT_MOVE_TIME = 4000;

const HASH_MB = 64;

/** A duration in milliseconds; 0 if it is missing or makes no sense. */
const duration = (value) => (value > 0 && value < Infinity ? value : 0);

/** Exact text of an integer, whether it is a BigInt or a number. */
const integer = (value) => BigInt(value).toString();

/** `x,y` of a square given as such a text or as a pair of coordinates. */
const square = (value) =>
  typeof value === "string" ? value : [...value].map(integer).join();

/** Members of a Map, Set, array or plain object. */
const members = (collection) =>
  Symbol.iterator in collection ? [...collection] : Object.entries(collection);

function pieceCode(type) {
  const owner = Math.floor(type / CODES.length);
  const code = CODES[type % CODES.length];
  if (owner === 0 && code !== "vo" && code !== "ob") return `0${code}`;
  if (owner > 2) return `${owner}${code}`;
  return owner === 1 ? code.toUpperCase() : code;
}

/** `(White|Black)`, given what to write for player 1 and player 2. */
const perPlayer = (write) => `(${write(1)}|${write(2)})`;

/**
 * The starting position and the rules of a game in ICN.
 *
 * @param {object} lf the website's description of the game
 */
export function startIcn(lf) {
  const { metadata, position, gameRules: rules, state_global: state } = lf;
  if (UNSUPPORTED_VARIANTS.test(metadata?.Variant ?? ""))
    throw new Error(`the variant ${metadata.Variant} is not supported`);
  if (rules.slideLimit != null && rules.slideLimit < Infinity)
    console.warn("Limitless ignores the limit on the length of slides");

  const turnOrder = (rules.turnOrder ?? [1, 2]).join();
  if (turnOrder !== "1,2" && turnOrder !== "2,1")
    throw new Error(`the turn order ${turnOrder} is not supported`);
  const parts = [turnOrder === "1,2" ? "w" : "b"];

  if (state?.enpassant) parts.push(square(state.enpassant.square));
  if (rules.moveRule)
    parts.push(`${state?.moveRuleState ?? 0}/${rules.moveRule}`);

  const { promotionRanks, promotionsAllowed, worldBorder } = rules;
  if (promotionRanks) {
    parts.push(
      perPlayer((player) => {
        const ranks = [promotionRanks[player] ?? []].flat().map(integer);
        const pieces = promotionsAllowed?.[player]?.map(
          (type) => CODES[type % CODES.length],
        );
        if (ranks.length === 0 || pieces?.length === 0) return "";
        return pieces ? `${ranks};${pieces}` : `${ranks}`;
      }),
    );
  }
  if (worldBorder) {
    const { left, right, bottom, top } = worldBorder;
    parts.push(
      [left, right, bottom, top]
        .map((edge) => (edge == null ? "_" : integer(edge)))
        .join(),
    );
  }
  if (rules.winConditions)
    parts.push(
      perPlayer((player) => rules.winConditions[player] ?? "checkmate"),
    );

  const special = new Set(members(state?.specialRights ?? []));
  // The hash table refers to pieces by their place in this list, so the order
  // must not change during a game.
  const pieces = members(position)
    .map(([at, type]) => {
      return `${pieceCode(Number(type))}${at}${special.has(at) ? "+" : ""}`;
    })
    .sort();
  parts.push(pieces.join("|"));
  return parts.join(" ");
}

/** The moves of a game in ICN. */
export function movesIcn(lf) {
  const tokens = (lf.moves ?? []).map((move) => move.token);
  if (!tokens.every(Boolean)) throw new Error("the text of a move is missing");
  return tokens.join("|");
}

/**
 * How long and how well to think about a move.
 *
 * @returns {import("./limitless.js").Limits}
 */
export function chooseLimits(request) {
  const { strengthLevel, engineTimeLimitPerMoveMillis } =
    request.engineConfig ?? {};
  const level = [1, 2].includes(strengthLevel) ? strengthLevel : 3;
  const [time, increment] = (
    request.youAreColor === 2
      ? [request.btime, request.binc]
      : [request.wtime, request.winc]
  ).map(duration);
  // Games with a clock come with a time per move as well, but it means nothing.
  if (time > 0 || increment > 0)
    return { time: Math.max(time - MARGIN, 0), increment, level };
  const moveTime = duration(engineTimeLimitPerMoveMillis) || DEFAULT_MOVE_TIME;
  return { moveTime, level };
}

/**
 * Answers the requests that arrive in the scope of a worker.
 *
 * @param {{ onmessage: any, postMessage: (message: any) => void }} scope `self`
 * @param {string | URL | Response | BufferSource} wasm the WebAssembly module
 */
export function serve(scope, wasm) {
  let module;
  /** @type {Limitless} */
  let engine;
  /** Start of the game the engine remembers something about, if any. */
  let known;

  /** Makes sure that there is an engine and that it has not crashed. */
  function prepare() {
    if (engine && !engine.crashed) return;
    engine = new Limitless(module, { hashMb: HASH_MB });
    known = undefined;
  }

  function bestMove(request) {
    const start = startIcn(request.lf);
    const game = `${start} ${movesIcn(request.lf)}`;
    const search = (limits) => {
      prepare();
      if (known !== undefined && known !== start) engine.newGame();
      known = start;
      engine.setPosition(game);
      const moves = engine.moves();
      // Without a choice there is nothing to think about.
      return moves.length > 1 ? engine.search(limits).move : (moves[0] ?? null);
    };
    const limits = chooseLimits(request);
    try {
      return search(limits);
    } catch (error) {
      if (!engine.crashed) throw error;
      // It takes a certain line to run into a bug of the search. A short look
      // with a new engine most likely avoids it, and beats resigning.
      console.error("Limitless starts again", error, game);
      return search({ moveTime: 100, depth: 4, level: limits.level });
    }
  }

  function generatedMoves(request) {
    prepare();
    engine.setPosition(`${startIcn(request.lf)} ${movesIcn(request.lf)}`);
    // The website highlights the squares, so what a pawn turns into is of no
    // interest.
    return [...new Set(engine.moves().map((move) => move.split("=")[0]))];
  }

  function answer(request) {
    const [type, find, nothing] = request?.requestGeneratedMoves
      ? ["generatedMoves", generatedMoves, []]
      : ["move", bestMove, null];
    let data = nothing;
    try {
      data = find(request);
    } catch (error) {
      console.error("Limitless cannot answer a request", error, request);
    }
    scope.postMessage({ type, data });
  }

  const ready = Limitless.compile(wasm).then((compiled) => {
    module = compiled;
    prepare();
    scope.postMessage("readyok");
  });
  // Without an answer the website would wait forever. It notices exceptions but
  // not rejected promises.
  ready.catch((error) =>
    setTimeout(() => {
      throw error;
    }),
  );
  scope.onmessage = ({ data }) =>
    ready.then(
      () => answer(data),
      () => {},
    );
}
