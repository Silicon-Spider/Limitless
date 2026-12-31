/**
 * Limitless in JavaScript: a class around the functions of the WebAssembly
 * module, which are documented in crates/wasm/src/lib.rs.
 *
 *     const engine = new Limitless(await Limitless.compile('limitless.wasm'));
 *     engine.setPosition('w (8|1) K5,1+|R8,1+|P2,7|k5,8 5,1>7,1|5,8>4,8');
 *     const { move, score, pv } = engine.search({ moveTime: 1000 });
 *
 * Positions and moves are written in ICN, the notation of infinitechess.org.
 * A search blocks the thread until it is done, so this belongs in a worker.
 * Every engine has a module instance to itself, which the garbage collector
 * removes together with the object.
 */

const encoder = new TextEncoder();
const decoder = new TextDecoder();

/** What the module answers to a search. */
const ANSWER =
  /^info depth (\d+) seldepth (\d+) score (cp|mate) (-?\d+) nodes (\d+) nps (\d+) hashfull (\d+) time (\d+) pv ?(.*)\nbestmove (.+)$/;

/**
 * @typedef {object} Limits At least one limit is required. If that is only the
 *     depth, a search can take minutes in positions with a lot of captures.
 * @property {number} [moveTime] milliseconds for this move
 * @property {number} [time] milliseconds left on the clock of the side to move
 * @property {number} [increment] milliseconds added to that clock per move
 * @property {number} [depth] plies
 * @property {number} [nodes] positions
 * @property {1 | 2 | 3} [level] strength; 3, the default, is full strength
 */

/**
 * @typedef {object} Result
 * @property {string | null} move the move to play, null if there is none
 * @property {number | null} score in centipawns for the side to move, null if
 *     the search has found a forced mate
 * @property {number | null} mate moves until mate, negative when being mated
 * @property {number} depth
 * @property {number} seldepth
 * @property {number} nodes
 * @property {number} nps nodes per second
 * @property {number} hashfull permille of the hash table filled by this search
 * @property {number} time milliseconds
 * @property {string[]} pv the line the engine expects
 */

export class Limitless {
  #wasm;
  #engine = 0;
  /** Message of a panic, which arrives just before the trap. */
  #panic = "";
  /** @type {Error | null} */
  #crash = null;

  /**
   * Compiles the module, given its location or its content.
   *
   * @param {string | URL | Response | BufferSource} source
   * @returns {Promise<WebAssembly.Module>}
   */
  static async compile(source) {
    if (typeof source === "string" || source instanceof URL)
      source = await fetch(source);
    if (source instanceof Response) {
      if (!source.ok)
        throw new Error(`cannot load ${source.url}: status ${source.status}`);
      source = await source.arrayBuffer();
    }
    return WebAssembly.compile(source);
  }

  /**
   * @param {WebAssembly.Module} module
   * @param {object} [options]
   * @param {number} [options.hashMb] size of the hash table in MiB
   * @param {number} [options.seed] decides how the lower levels draw lots
   */
  constructor(module, { hashMb = 64, seed = Math.random() * 2 ** 32 } = {}) {
    this.#wasm = new WebAssembly.Instance(module, {
      limitless: {
        now: () => performance.now(),
        panicked: (address, length) => {
          this.#panic = this.#read(address, length);
        },
      },
    }).exports;
    this.#engine = this.#run((wasm) => wasm.limitless_new(hashMb, seed));
    if (this.#engine === 0)
      throw new Error(`not enough memory for ${hashMb} MiB of hash table`);
  }

  /**
   * Whether the engine has hit a bug and is beyond repair. All other errors
   * leave it usable.
   */
  get crashed() {
    return this.#crash !== null;
  }

  /** Forgets everything learned in earlier games. */
  newGame() {
    this.#run((wasm) => wasm.limitless_new_game(this.#engine));
  }

  /**
   * Sets the position. Throws if the text makes no sense or contains an illegal
   * move, and leaves the position as it was.
   *
   * @param {string} icn a starting position, followed by any number of moves
   * @returns {{ result: string, reason: string } | null} how the game ended,
   *     for example `1-0` by `Checkmate`, or null if it goes on
   */
  setPosition(icn) {
    const [, result, reason] =
      /^(\S+) (.+)$/.exec(this.#ask("limitless_position", icn)) ?? [];
    return result === undefined ? null : { result, reason };
  }

  /**
   * The legal moves the engine takes into consideration, which is a selection if
   * the board has no edge. Empty only if there is no legal move at all.
   *
   * @returns {string[]}
   */
  moves() {
    this.#run((wasm) => wasm.limitless_moves(this.#engine));
    return this.#answer().split(" ").filter(Boolean);
  }

  /**
   * Searches the position. Throws if the limits make no sense.
   *
   * @param {Limits} limits
   * @returns {Result}
   */
  search({ moveTime, time, increment, depth, nodes, level }) {
    // The module picks the clock of the side to move, so give it both.
    const words = Object.entries({
      movetime: moveTime,
      wtime: time,
      btime: time,
      winc: increment,
      binc: increment,
      depth,
      nodes,
      level,
    })
      .filter(([, value]) => value !== undefined)
      .map(([word, value]) => `${word} ${Math.floor(value)}`);
    const match = ANSWER.exec(this.#ask("limitless_search", words.join(" ")));
    const [seen, seldepth, , value, count, nps, hashfull, ms] = match
      .slice(1, 9)
      .map(Number);
    const isMate = match[3] === "mate";
    return {
      move: match[10] === "(none)" ? null : match[10],
      score: isMate ? null : value,
      mate: isMate ? value : null,
      depth: seen,
      seldepth,
      nodes: count,
      nps,
      hashfull,
      time: ms,
      pv: match[9].split(" ").filter(Boolean),
    };
  }

  /**
   * Runs the benchmark. The node counts must be those of `limitless bench` on the
   * command line, or the module does not play like the native engine.
   *
   * @param {number} depth
   * @returns {string} nodes per variant, and in the last line total and speed
   */
  bench(depth) {
    this.#run((wasm) => wasm.limitless_bench(this.#engine, depth));
    return this.#answer();
  }

  /**
   * Runs functions of the module. An exception means that the module has been
   * interrupted in the middle of its work and cannot be trusted any more.
   */
  #run(action) {
    if (this.#crash) throw this.#crash;
    try {
      return action(this.#wasm);
    } catch (error) {
      this.#crash = new Error(
        `the engine crashed: ${this.#panic || error.message}`,
        {
          cause: error,
        },
      );
      throw this.#crash;
    }
  }

  /** Passes a text to a function of the module and returns its answer. */
  #ask(name, text) {
    const bytes = encoder.encode(text);
    const failed = this.#run((wasm) => {
      const address = wasm.limitless_alloc(bytes.length);
      if (address === 0) throw new Error("out of memory");
      new Uint8Array(wasm.memory.buffer, address >>> 0, bytes.length).set(
        bytes,
      );
      const status = wasm[name](this.#engine, address, bytes.length);
      wasm.limitless_free(address, bytes.length);
      return status !== 0;
    });
    const answer = this.#answer();
    if (failed) throw new Error(answer);
    return answer;
  }

  /** The answer to the last call. */
  #answer() {
    return this.#run((wasm) =>
      this.#read(
        wasm.limitless_text(this.#engine),
        wasm.limitless_text_length(this.#engine),
      ),
    );
  }

  #read(address, length) {
    return decoder.decode(
      new Uint8Array(this.#wasm.memory.buffer, address >>> 0, length >>> 0),
    );
  }
}
