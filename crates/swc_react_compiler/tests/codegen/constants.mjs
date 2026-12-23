import assert from "node:assert/strict";

const runtime = "data:text/javascript,export const c = n => Array(n).fill(Symbol.for('react.memo_cache_sentinel'))";
const output = process.argv[1].replace("react/compiler-runtime", runtime);
const {Fixed, Write, Zero, Strict} = await import("data:text/javascript," + encodeURIComponent(output));
assert.equal(Fixed(2), "-1.00");
assert.throws(() => Write(1), TypeError);
assert.equal(Zero(), -Infinity);
assert.equal(Strict({x: 3}), 3);
assert.ok(!Strict.toString().includes('"use strict"'));
