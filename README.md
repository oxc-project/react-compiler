# React Compiler for OXC and SWC

A Rust port of the [React Compiler](https://github.com/react/react/tree/main/compiler) with native OXC and SWC frontends.

| Path                                               | What                                                                             |
| -------------------------------------------------- | -------------------------------------------------------------------------------- |
| [react_compiler_core](crates/react_compiler_core/) | Syntax and scope interfaces, HIR, passes, and shared reactive code generation.   |
| [oxc_react_compiler](crates/oxc_react_compiler/)   | OXC lowering, compilation, linting, code generation, and the fixture corpus.     |
| [swc_react_compiler](crates/swc_react_compiler/)   | SWC lowering, linting and native code generation for resolved programs.          |
| [compiler-frontends](tasks/frontends/)             | Differential HIR and output checks, runtime smoke test, and frontend benchmarks. |
| `tasks/sprout/`                                    | Runtime conformance: runs fixtures before and after compilation.                 |
| `napi/transform-react/`                            | The `oxc-transform-react` npm package.                                           |

## Development

```sh
just init     # install tools and JS deps
just test     # snapshots, both transforms, lint, allocation budgets and SWC host
just sprout   # runtime conformance on OXC and SWC
just sprout --backend swc --filter gating  # focus on a single backend or fixture
just napi     # build and test oxc-transform-react
just ready    # fmt, check, test, lint
cargo run --locked -p compiler-frontends --bin hir      # compare OXC and SWC lowering
cargo run --locked -p compiler-frontends --bin codegen  # compare emitted programs
```

## Relationship with oxc

Oxlint's React rules use the OXC frontend. The oxc workspace mirrors
`crates/react_compiler_core/` and `crates/oxc_react_compiler/` at the same paths.
The SWC adapter and parity runner stay here. Use `cargo build -p swc_react_compiler`
to build the SWC frontend on its own. Default builds keep the OXC dependency set.
The SWC frontend is experimental and unpublished. Its [host integration guide](crates/swc_react_compiler/README.md)
describes marks, comments and downstream passes. The [test guide](tasks/frontends/README.md)
explains how cross-frontend comparisons and performance measurements work.

- **This repo is the source of truth.** Make compiler changes here.
- It builds against oxc as a git dependency pinned to the commit in [`oxc-version`](./oxc-version).
- When an oxc AST or API change breaks the compiler, oxc fixes its copy in the same PR. Those fixes
  are brought back here with `just sync-from-oxc`.

Syncing uses a dedicated oxc git worktree at `../oxc-sync`, which is created on first use from
`../oxc` (override with `OXC_DIR` / `OXC_SYNC_DIR`). Your main oxc checkout is never touched.

### oxc → here

```sh
just sync-from-oxc            # up to oxc main
just sync-from-oxc <oxc-sha>  # up to a specific commit
```

This replays each oxc commit that touched either mirrored crate since `oxc-version`, with
the original author and message plus an `Oxc-Commit:` trailer. It skips oxc commits that were
syncs from this repo, then bumps `oxc-version` and the git dependency rev.

### here → oxc

```sh
just sync-to-oxc
```

This replays this repo's commits to both mirrored crates since the last sync (found from
the newest oxc commit titled `... sync from react-compiler@<sha>`) onto a new branch in
`../oxc-sync`. Commits that came from oxc are skipped. Build and test there, then open an oxc PR
titled `chore(react_compiler): sync from react-compiler@<sha>` as printed by the script.

### Building against a local oxc

```sh
git -C ../oxc worktree add ../oxc-sync <rev>
just check-local-oxc   # uses the [patch] table in .cargo/config.toml.example
```
