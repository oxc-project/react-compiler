## Input

```javascript
// When skip is false, the selected callback calls increment after await.
// The compiler should report an async reassignment at count++. If the radix
// node for callbacks.run reuses the address of a freed node from the noop
// branch, a traversal that remembers visited addresses skips it and misses
// the fact that select can return callbacks.run.
function Component({skip}) {
  let count = 0;
  const increment = () => count++;
  const select = callbacks => {
    if (skip) return callbacks.noop;
    return callbacks.run;
  };
  select({
    noop: () => {},
    run: async () => { await 0; increment(); },
  })();
  return null;
}

```

## Error

```text
OxcDiagnostic { inner: OxcDiagnosticInner { message: "Cannot reassign variable in async function", labels: [LabeledSpan { label: Some("Cannot reassign `count`"), span: Span { start: 424, end: 429 }, primary: true }, LabeledSpan { label: Some("`count` is declared here"), span: Span { start: 387, end: 392 }, primary: false }], help: Some("Reassigning a variable in an async function can cause inconsistent behavior on subsequent renders. Consider using state instead"), note: Some("React Compiler skipped optimizing this component or hook"), severity: Error, code: OxcCode { scope: Some("react-compiler"), number: Some("Immutability") }, url: Some("https://react.dev/reference/eslint-plugin-react-hooks/lints/immutability") } }

```
