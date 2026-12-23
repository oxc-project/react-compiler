import assert from "node:assert/strict";

const initial = Methods({ a: 1, b: 2 });
const next = Methods({ a: 3, b: 2 });
const last = Methods({ a: 3, b: 4 });
assert.equal(initial.second, next.second);
assert.equal(next.first, last.first);
assert.deepEqual(initial.both(), [1, 2]);
assert.deepEqual(next.both(), [3, 2]);
assert.deepEqual(last.both(), [3, 4]);
assert.equal(initial.first.read.name, "read");
assert.equal(initial.first.read.prototype, undefined);
assert.throws(() => new initial.first.read(), TypeError);
