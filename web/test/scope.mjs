/**
 * Runs web/worker.js in a thread that looks like a web worker from the inside.
 *
 * The module is the real one, and messages really are copied by the algorithm
 * that browsers use. Only the names of things differ in Node, and there is no
 * web server to load the module from. What the worker prints as an error and
 * which functions of the module it calls is reported to the test, and the clock
 * can be broken to make searches crash.
 */

import { readFileSync } from "node:fs";
import { parentPort, workerData } from "node:worker_threads";

const { wasm, crashes } = workerData;
const script = new URL("../worker.js", import.meta.url);

globalThis.self = globalThis;
globalThis.postMessage = (message) => parentPort.postMessage({ message });
console.error = (...values) =>
  parentPort.postMessage({ error: values.map(String).join(" ") });

globalThis.fetch = async (url) =>
  wasm && `${url}` === new URL("limitless.wasm", script).href
    ? new Response(readFileSync(new URL(wasm)))
    : new Response("not here", { status: 404 });

// The engine looks at the clock when a search begins, and nowhere else but in
// searches.
let left = crashes;
const now = performance.now.bind(performance);
performance.now = () => {
  if (left-- > 0) throw new Error("no time");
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
parentPort.on("message", (data) => self.onmessage({ data }));
