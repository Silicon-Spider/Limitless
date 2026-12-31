/**
 * Runs web/worker.js in a thread that looks like a web worker from the inside.
 *
 * The module is the real one, and messages really are copied by the algorithm
 * that browsers use. Only the names of things differ in Node, and there is no
 * web server to load the module from. What the worker prints as an error and
 * which functions of the module it calls is reported to the test, along with how
 * long it took to answer. The clock can be broken to make searches crash, or be
 * replaced by one that does not depend on how busy the machine is.
 */

import { readFileSync } from "node:fs";
import { parentPort, workerData } from "node:worker_threads";

const { wasm, crashes, tick } = workerData;
const script = new URL("../worker.js", import.meta.url);

/** What the replacement shows. */
let hands = 0;
const now = tick ? () => hands : performance.now.bind(performance);

/** When the latest request has arrived. */
let begin = 0;

globalThis.self = globalThis;
globalThis.postMessage = (message) =>
  parentPort.postMessage({ message, time: now() - begin });
console.error = (...values) =>
  parentPort.postMessage({ error: values.map(String).join(" ") });

globalThis.fetch = async (url) =>
  wasm && `${url}` === new URL("limitless.wasm", script).href
    ? new Response(readFileSync(new URL(wasm)))
    : new Response("not here", { status: 404 });

// The engine looks at the clock when a search begins, and nowhere else but in
// searches.
let left = crashes;
performance.now = () => {
  if (left-- > 0) throw new Error("no time");
  if (tick) hands += tick;
  return now();
};

const { Instance } = WebAssembly;
WebAssembly.Instance = function (...args) {
  const exports = { ...new Instance(...args).exports };
  for (const [name, member] of Object.entries(exports)) {
    if (typeof member !== "function") continue;
    exports[name] = (...values) => {
      parentPort.postMessage({ call: name });
      return member(...values);
    };
  }
  return { exports };
};

await import(script);
parentPort.on("message", (data) => {
  begin = now();
  self.onmessage({ data });
});
