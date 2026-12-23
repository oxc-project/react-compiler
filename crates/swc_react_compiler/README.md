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

## Compiling a resolved program

Use `compile` for JavaScript, JSX, TypeScript and TSX. Programs parsed as
scripts receive CommonJS `require` declarations after the directive prologue.
ES modules receive imports. Parse with SWC,
passing the same `SingleThreadedComments` store to the parser, compiler,
fixer and printer. Use SWC's TypeScript resolver mode for TS and TSX.

```rust,ignore
use swc_react_compiler::{compile, options::{CompilerTarget, PluginOptions}};

let unresolved = Mark::new();
let top = Mark::new();
program = program.apply(resolver(unresolved, top, is_typescript));
let options = PluginOptions {
    target: CompilerTarget::Version("19".into()),
    ..Default::default()
};
let report = compile(&mut program, &file, unresolved, top, options, Some(&comments))?;
if report.fatal {
    // Report the diagnostics to the host. The module is unchanged.
    return Err(report.diagnostics);
}
// Apply downstream TypeScript and JSX passes here, before hygiene.
program = program.apply(hygiene()).apply(fixer(Some(&comments)));
```

Use the original SWC `SourceFile` and stay in the same `GLOBALS` context
throughout. The adapter writes native, resolved nodes. No additional
resolver pass is required. The caller owns printing and source maps.
Run the host's normal hygiene or renaming pass before printing. A local
binding can share a spelling with a generated global such as `DEV`.
Syntax contexts distinguish them in the AST, and hygiene preserves that
distinction in text. See the [TSX host example](examples/host.rs).

Run JSX macros such as FBT before hygiene. The resolver treats lowercase
JSX tags as intrinsic elements, so hygiene can rename a same-named import
independently of its tag. [Sprout](../../tasks/sprout/src/swc.rs) shows how
to preserve the association when a Babel macro runs after printing.

### Selection and options

The default mode infers components and hooks, including direct callbacks to
`memo` and `forwardRef` and components inside uncompiled functions. It checks
parameter types, function names, calls, JSX and return values. Other modes
include all-functions, annotation and syntax. Explicit `"use memo"` and
`"use forget"` directives can opt functions in. SWC has no Flow component
or hook declaration syntax.

The adapter accepts the shared Rust `PluginOptions`. It passes the environment
to the lowering and optimization passes once per file. Supported settings
include React 17/18/19 or a custom runtime, opt-out directives, suppression
rules, panic thresholds, client, SSR and lint modes, and `no_emit`. Lint
mode leaves the program untouched.

Use `lint(&program, &file, unresolved, top, options, Some(&comments))` for
read-only analysis. Each diagnostic includes its React Compiler category.
`compile_with_outcomes` takes the arguments to `compile` plus a mutable vector.
It appends the source span, decision, reason and memo slot count for each
selected function. An aborted file reports discarded edits as skipped.
Both entry points use the same result types as the OXC frontend.

### Gates and development options

- Set `gating` to the module and export of a zero-argument feature gate.
  The gate runs once per compiled definition. A false result uses the
  original function. For earlier references such as `memo(Card)`, a hoisted
  wrapper preserves the binding. Calls before gate initialization use the
  original function. The gate still runs once at the declaration.
- Set `dynamic_gating.source` to allow `"use memo if(showCard)"`. This
  imports `showCard` from that module and overrides the static gate.
- On the client, `environment.enable_emit_hook_guards` wraps the body and
  recognized hook calls in dispatcher guards with `finally` cleanup.
  `environment.enable_emit_instrument_forget` calls the counter for named
  roots with the function name and SWC filename (empty for anonymous files).
  Supply an imported boolean flag, a global flag, or both. When both are
  configured, both must be true.
- `environment.enable_reset_cache_on_source_file_changes` reserves the first
  memo slot for a hash of the original source. Even a comment-only edit
  invalidates every slot on the next render. Leave this off in production.

### Types, comments and source maps

Like OXC, SWC keeps the signature of an uncached root, including generics,
optional parameters, rest types and return types. Memoized roots lose that
signature. The emitter carries native type assertions, `satisfies`, const
assertions and supported enums through the shared IR by source location.
The output is intended for bundlers that strip types after compilation.
Erasing a signature can leave type references in a cast without a declaration.
Type-check the original input.

Supply comments to enable ESLint, Oxlint and Flow suppressions. Comments
inside replaced bodies can move to a nearby statement when their original
anchor disappears. Exact placement and the meaning of location-sensitive
printer directives are not guaranteed. Passing `None` avoids comment work.

Original and rewritten nodes with source locations use absolute SWC spans.
Synthetic cache bookkeeping may have no location. To emit a source map,
supply a mappings buffer to `JsWriter` and use `SourceMap::build_source_map`
on the host's original map. See the [working example](tests/parity/main.rs)
for the printer and lookup checks.

## Explicit selection and all-functions shortcuts

`compile_components` runs the shared compiler and builds SWC nodes directly.
Use this on a freshly parsed, resolved program before other transforms.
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

All entry points use the shared closure outlining analysis. Helpers for
declarations stay in the original statement list, while expression roots
append helpers at module scope. The emitter supports object methods, JSX
including FBT, and JavaScript strings containing lone surrogates.

Run `cargo test -p swc_react_compiler` to compare HIR and emitted programs
against OXC and exercise the host example. The runtime checks require Node.js.
