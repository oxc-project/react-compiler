import assert from "node:assert/strict";

const code = process.argv[1];
const url = (text) => "data:text/javascript," + encodeURIComponent(text);
const cache = [];
const calls = [];
globalThis.DEV = true;
globalThis.host = {
  c(size) {
    if (!cache.length) cache.push(...Array(size).fill(Symbol.for("react.memo_cache_sentinel")));
    return cache;
  },
  shouldInstrument: true,
  useRenderCounter: (name) => calls.push(name),
  jsx: (type, props) => ({ type, props }),
  format: (value) => value.toUpperCase(),
};
const runtime = url(
  "export const { c, shouldInstrument, useRenderCounter, jsx, format } = globalThis.host;",
);
assert.doesNotMatch(code, /type-only/);
const linked = code.replace(
  /from "(react\/compiler-runtime|react-compiler-runtime|react\/jsx-runtime|helpers)"/g,
  `from "${runtime}"`,
);
const { Card, localFlag, Palette } = await import(url(linked));
assert.equal(localFlag, false);
assert.equal(Palette.tone, 0);
const first = Card({ value: "hello" });
assert.deepEqual(first, { type: "div", props: { "data-tone": 0, children: "HELLO" } });
assert.deepEqual(calls, ["Card"]);
globalThis.DEV = false;
assert.equal(Card({ value: "hello" }), first);
assert.deepEqual(calls, ["Card"]);
assert.equal(Card({ value: "again" }).props.children, "AGAIN");
