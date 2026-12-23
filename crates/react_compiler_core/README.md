# React Compiler core

Both adapters use [program policy](src/program.rs) for root selection,
directive precedence, gating, outcomes and bailout handling. Each adapter
visits its native AST and applies successful edits after file-wide checks.
The core also owns HIR, the shared lowering algorithms, compiler options,
diagnostics, and the [pass pipeline](src/pipeline.rs). The pipeline starts with
a lowered function and runs SSA construction, inference, validation, optimization,
and reactive scope analysis. The frontend supplies file state through
`PipelineContext` and an emitter callback. Lint builds specialize away the emitter.

## API boundary

Bundlers should depend on a frontend. Both frontends re-export the same
[`config`](src/lib.rs) types. The HIR, lowering, emitter and program interfaces
are for adapters built alongside this core. Inference, optimization, validation
and SSA passes are private to the pipeline. The `internal_testing` feature
exposes only the extra operations needed by the differential HIR tests.

## Adding a frontend

1. Implement [Scopes](src/scope.rs) using the host resolver and file-local IDs.
2. Implement [Syntax and Member](src/react_compiler_lowering/build_hir/syntax.rs)
   with small, copyable handles to borrowed nodes. Supply statement, pattern and
   JSX views as needed. The generic builders specialize for each adapter.
3. Pass the lowered function and its environment to `pipeline::run` when the
   integration has a file context and an emitter. See the [OXC pipeline entry point](../oxc_react_compiler/src/react_compiler/entrypoint/pipeline.rs).
4. Implement [Emitter](src/codegen.rs) with the host's expression, statement,
   statement list and temporary handle types. Call `codegen::block` for the
   reactive function body. The generic code walks scopes and handles declarations,
   temporaries, ordered dependencies, cache slots, invalidation and early returns.
   The backend builds AST nodes, handles host-specific syntax and applies edits
   to the module. OXC stores arena references and SWC stores reference-counted
   temporary expressions. Block snapshots copy handles in either case.

The core still uses OXC libraries for arena allocation, strings, spans, operators,
and diagnostics. The core dependency tree excludes both host ASTs, parsers,
resolvers and printers. HIR carries source ranges and small
indices for opaque TypeScript syntax. Each frontend chooses the per-root
storage via `Scopes::Preserved`. OXC uses an indexed table of arena references
shared with nested and outlined functions. SWC looks up nodes by source range
and uses `()` for that table. Neither frontend constructs another AST.
