# Oxc React Compiler

oxc integration for the Rust port of the [React Compiler](https://github.com/react/react/tree/main/compiler).

## Overview

This crate reads OXC nodes and semantic tables directly. It selects functions,
lowers them using the shared builders in [react_compiler_core](../react_compiler_core/),
and runs the core pipeline with an OXC emitter. Program rewrites, imports and
scope resolution stay in this crate. The OXC path has no SWC dependency.

Ambient TypeScript variable declarations are erased from compiled functions. Their references
remain external values rather than runtime locals, hoisted bindings, or captured context.

## API

- `compile` — run the compiler and return a `CompileResult` with the rewrite to apply
  (via `CompileOutput::transform`) plus diagnostics.
- `compile_with_outcomes` — also collect function decisions, spans, reasons and memo slot counts.
- `lint` — report diagnostics only, without emitting code; each finding is tagged with its
  `ErrorCategory`.
- `PluginOptions` — configure which functions are compiled and how.
