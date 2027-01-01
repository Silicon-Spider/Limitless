/**
 * Limitless as an engine of infinitechess.org: the script of a module worker.
 * It expects `limitless.wasm` in the same place. If that is somewhere else, write
 * a worker that calls `serve` with the right address.
 */

import { serve } from "./adapter.js";

serve(self, new URL("limitless.wasm", import.meta.url));
