# React Compiler core

This crate owns HIR, the shared lowering algorithms, compiler options,
diagnostics, and the [pass pipeline](src/pipeline.rs). The pipeline starts with
a lowered function and runs SSA construction, inference, validation, optimization,
and reactive scope analysis. The frontend supplies file state through
`PipelineContext` and an emitter callback. Lint builds specialize away the emitter.

## Adding a frontend

1. Implement [Scopes](src/scope.rs) using the host resolver and file-local IDs.
2. Implement [Syntax and Member](src/react_compiler_lowering/build_hir/syntax.rs)
   with small, copyable handles to borrowed nodes. Supply statement, pattern and
   JSX views as needed. The generic builders specialize for each adapter.
3. Pass the lowered function and its environment to `pipeline::run` when the
   integration has a file context and an emitter. The OXC frontend demonstrates
   this in [its pipeline entry point](../oxc_react_compiler/src/react_compiler/entrypoint/pipeline.rs).

The core still uses OXC libraries for arena allocation, strings, spans, operators,
diagnostics and ECMAScript conversions. HIR retains native OXC TypeScript nodes
for existing code generation. The `external_syntax` feature adds adapter helpers
and source-range representations of preserved type annotations and enums.
Cargo unifies these variants when building both frontends together. An OXC-only
build keeps the native representation. Neither frontend constructs another AST.
