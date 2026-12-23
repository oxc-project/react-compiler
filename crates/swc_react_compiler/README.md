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

This library currently ends at HIR. The [differential runner](../../tasks/frontend-poc/)
compares diagnostics, HIR, SSA and type inference against OXC.
