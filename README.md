# React Compiler for OXC and SWC

A Rust port of the [React Compiler](https://github.com/react/react/tree/main/compiler) with native OXC and SWC frontends.

| Path                                                               | What                                                                           |
| ------------------------------------------------------------------ | ------------------------------------------------------------------------------ |
| [react_compiler_core](crates/react_compiler_core/)                 | Syntax and scope interfaces, HIR, passes, and shared reactive code generation. |
| [oxc_react_compiler](crates/oxc_react_compiler/)                   | OXC lowering, compilation, linting, code generation, and the fixture corpus.   |
| [swc_react_compiler](crates/swc_react_compiler/)                   | SWC lowering, linting and native code generation for resolved programs.        |
| [react_compiler_test_support](crates/react_compiler_test_support/) | Shared fixtures, compiler assertions, and allocation budgets.                  |
| `tasks/sprout/`                                                    | Runtime conformance: runs fixtures before and after compilation.               |
| `napi/transform-react/`                                            | The `oxc-transform-react` npm package.                                         |

## Development

```sh
just init     # install tools and JS deps
just test     # snapshots, both transforms, lint, allocation budgets and SWC host
just sprout   # runtime conformance on OXC and SWC
just sprout --backend swc --filter gating  # focus on a single backend or fixture
just napi     # build and test oxc-transform-react
just ready    # fmt, check, test, lint
cargo test                                  # both frontends
cargo test -p oxc_react_compiler             # OXC only
cargo test -p swc_react_compiler             # SWC and comparisons with OXC
```

Both frontend suites run the same transform cases, allocation checks, and compiler fixtures.
The corpus and reviewed snapshots stay under `crates/oxc_react_compiler/` so their paths
remain stable in the oxc mirror. Only the OXC suite writes snapshots.
The SWC suite checks the OXC reference against those snapshots, then compares both
frontends' diagnostics, lint results, per-function outcomes and normalized output.
The SWC library test target checks HIR and resolved bindings using private
helpers. Run `cargo test -p swc_react_compiler` to include both targets. [Known parser differences](crates/swc_react_compiler/tests/parity/parser.rs)
are checked explicitly. Run [Sprout](tasks/sprout/) with `just sprout` to compare runtime
behavior using both the fixture settings and default inference. The SWC run includes
hygiene and the fixer before printing.

## Relationship with oxc

Oxlint's React rules use the OXC frontend. The oxc workspace mirrors
the core, OXC frontend, and shared test support crates at the same paths.
The SWC adapter and parity runner stay here. Use `cargo build -p swc_react_compiler`
to build the SWC frontend on its own. Use `cargo build -p oxc_react_compiler` for an OXC-only build.
The SWC frontend is experimental and unpublished. Its [host integration guide](crates/swc_react_compiler/README.md)
describes marks, comments and downstream passes.

- **This repo is the source of truth.** Make compiler changes here.
- It builds against oxc as a git dependency pinned to the commit in [`oxc-version`](./oxc-version).
- When an oxc AST or API change breaks the compiler, oxc fixes its copy in the same PR. Those fixes
  are brought back here with `just sync-from-oxc`.

Syncing uses a dedicated oxc git worktree at `../oxc-sync`, which is created on first use from
`../oxc` (override with `OXC_DIR` / `OXC_SYNC_DIR`). Your main oxc checkout is never touched.
Both directions use the version of `oxc_react_compiler` in the destination after replay
for the core package and its workspace dependency. Imports also align the SWC package.
Each workspace keeps its own compiler `AGENTS.md` instructions.

### oxc → here

```sh
just sync-from-oxc            # up to oxc main
just sync-from-oxc <oxc-sha>  # up to a specific commit
```

This replays each oxc commit that touched any mirrored crate since `oxc-version`, with
the original author and message plus an `Oxc-Commit:` trailer. It skips oxc commits that were
syncs from this repo, then bumps `oxc-version` and the git dependency rev.

### here → oxc

```sh
just sync-to-oxc
```

This replays this repo's commits to the mirrored crates since the last sync (found from
the newest oxc commit titled `... sync from react-compiler@<sha>`) onto a new branch in
`../oxc-sync`. Commits that came from oxc are skipped. Build and test there, then open an oxc PR
titled `chore(react_compiler): sync from react-compiler@<sha>` as printed by the script.

On older oxc checkouts where Sprout includes `tests/common/mod.rs` directly, the first
export switches it to `react_compiler_test_support` and updates its runtime instrumentation
flags. Check the migrated bridge with `cargo build --locked -p oxc_sprout` and
`node tasks/sprout/src/runner.ts` in the oxc worktree.

### Building against a local oxc

```sh
git -C ../oxc worktree add ../oxc-sync <rev>
just check-local-oxc   # uses the [patch] table in .cargo/config.toml.example
```
