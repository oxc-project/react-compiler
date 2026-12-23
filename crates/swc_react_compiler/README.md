# SWC React Compiler frontend

`lower_program` accepts a borrowed `swc_ecma_ast::Program` after SWC resolution,
its source file's `start_pos`, and the original source text. Apply SWC's resolver
once before calling it. The frontend uses syntax contexts to distinguish bindings
and normalizes byte positions to file-relative offsets.

```rust,ignore
swc_react_compiler::lower_program(&program, file.start_pos, source, |start, ctx, result| {
    // Inspect the HIR and ctx.env (including nested functions) here.
    // Copy any information needed after the per-root arena is released.
})?;
```

The callback runs once per outer function root, including callbacks and IIFEs.
Class bodies, standalone object methods and TypeScript namespaces are excluded
from root discovery. Roots use a default component environment. Function-level
bailouts are reported to the callback. Module indexing failures stop traversal.

## Experimental JavaScript and JSX output

`compile_components` runs the shared compiler and builds SWC nodes directly.
Use this on a freshly parsed, resolved ES module before other transforms.
The caller supplies the file-relative start offsets of known components.
Selection is explicit because adding a memo cache hook to a callback or an
ordinary utility function would be unsafe.

```rust,ignore
let unresolved_mark = Mark::new();
let top_level_mark = Mark::new();
program = program.apply(resolver(unresolved_mark, top_level_mark, false));
let report = swc_react_compiler::compile_components(
    &mut program, file.start_pos, source, unresolved_mark, top_level_mark,
    |start| components.contains(&start),
)?;
program = program.apply(fixer(None));
```

The input must have valid, unique source spans. Pass the original resolver
marks and stay in the same SWC `GLOBALS` context. The emitter preserves existing
bindings outside rewritten bodies and assigns syntax contexts to generated
bindings. Continue with downstream transforms directly and apply SWC's usual
fixer before printing. The output owns its nodes. It does not need
the lowering arena or an OXC parser. The adapter inserts a collision-free
import from `react/compiler-runtime` only when a compiled root uses memo slots.
It merges compatible runtime imports and skips modules that already import
the cache function. It respects opt-outs and skips async and generator roots.
Unsupported roots keep their syntax and their pending helpers are discarded.
Check `report.skipped` and `report.diagnostics` for bailouts.

### All-functions mode

For parity testing or projects explicitly using OXC's `CompilationMode::All`,
call `compile_all` with the same arguments except the selection predicate.

```rust,ignore
let report = swc_react_compiler::compile_all(
    &mut program, file.start_pos, source, unresolved_mark, top_level_mark,
)?;
```

This mode considers functions at program scope, including async functions.
It distinguishes components, hooks and other functions during lowering.
For example, an ordinary function's second parameter must not acquire the
semantics of a forwarded ref. Function-level opt-outs still run validation
and discard the rewrite. Use this mode only where compiling all eligible
functions is appropriate. It can introduce a cache hook in a utility function.

Both entry points use the shared closure outlining analysis. Helpers for
declarations stay in the original statement list, while expression roots
append helpers at module scope. The emitter supports object methods, JSX
including FBT, and JavaScript strings containing lone surrogates.

These experimental APIs use default compiler settings. Automatic selection
in inference mode, plugin configuration, suppression comments, source maps
and comment preservation are outside their scope. Use `lower_program` for
TypeScript analysis. The output path does not preserve type annotations.

The [differential runners](../../tasks/frontend-poc/) compare HIR and native
output against OXC.
