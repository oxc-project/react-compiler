import assert from "node:assert/strict";
import { createHmac } from "node:crypto";

const [source, first, edited] = process.argv.slice(1);
const url = (code) => "data:text/javascript," + encodeURIComponent(code);
const sentinel = Symbol.for("react.memo_cache_sentinel");
const cache = [];
const events = [];
let enabled = true;
globalThis.DEV = true;
globalThis.helpers = {
  c(size) {
    events.push("cache");
    if (!cache.length) cache.push(...Array(size).fill(sentinel));
    assert.equal(size, cache.length);
    return cache;
  },
  isForgetEnabled_Fixtures() {
    events.push("static");
    return enabled;
  },
  showBadge() {
    events.push("dynamic");
    return !enabled;
  },
  $dispatcherGuard: (kind) => events.push(kind),
  useRenderCounter: (...args) => events.push(args),
  useState(value) {
    if (value === null) throw new Error("hook failed");
    return [value];
  },
};
async function load(code, flag = true) {
  const runtime = url(`
    export const {c, isForgetEnabled_Fixtures, showBadge, $dispatcherGuard, useRenderCounter, useState} = globalThis.helpers;
    export const shouldInstrument = ${flag};
  `);
  const mod = await import(url(code.replace(/from "[^"]+"/g, `from "${runtime}"`)));
  assert.deepEqual(events.splice(0), ["static", "dynamic"]);
  assert.equal(mod.earlier, mod.Badge);
  return mod;
}

const props = { value: 7 };
const { Card, Badge } = await load(first);
const rendered = Card(props);
assert.deepEqual(rendered, { n: 7 });
assert.equal(cache[0], createHmac("sha256", source).digest("hex"));
const hash = cache[0];
const guards = ["cache", 0, 2, 3, 1];
assert.deepEqual(events.splice(0), [["Card", "features.js"], ...guards]);
assert.notEqual(Badge(props), Badge(props));
globalThis.DEV = false;
assert.equal(Card(props), rendered);
assert.deepEqual(events.splice(0), guards);
assert.throws(() => Card({ value: null }), /hook failed/);
assert.deepEqual(events.splice(0), guards);

globalThis.DEV = true;
const refreshed = await load(edited, false);
const updated = refreshed.Card(props);
assert.notEqual(cache[0], hash);
assert.notEqual(updated, rendered);
assert.deepEqual(updated, rendered);
assert.deepEqual(events.splice(0), guards);

enabled = false;
cache.length = 0;
const fallback = await load(first, false);
assert.notEqual(fallback.Card(props), fallback.Card(props));
assert.deepEqual(events, []);
assert.equal(fallback.earlier(props), fallback.Badge(props));
assert.deepEqual(events, ["cache", 0, 1, "cache", 0, 1]);
