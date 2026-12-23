// Run alongside the emitted Demo component in a fresh Node module.
import assert from "node:assert/strict";

let calls = 0;
function calculate(value) {
  calls++;
  return value * 2;
}

assert.equal(Demo({ active: false, value: 1 }), null);
assert.equal(calls, 0);
const first = Demo({ active: true, value: 1 });
assert.equal(first.read(), 2);
assert.equal(Demo({ active: true, value: 1 }), first);
assert.equal(calls, 1);
const second = Demo({ active: true, value: 3 });
assert.notEqual(first, second);
assert.equal(second.read(), 6);
assert.equal(first.read(), 2);
assert.equal(calls, 2);
assert.equal(Demo({ active: false, value: 3 }), null);
