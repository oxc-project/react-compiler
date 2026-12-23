# Compiler frontend conformance

The OXC and SWC frontends lower and emit their own syntax. The tests in this
package depend on both adapters. Production builds of either adapter exclude
the other. The [SWC host example](examples/host.rs) runs a resolved TSX program
through the compiler, SWC TypeScript and React transforms, hygiene and the
fixer. It prints once and runs the result in Node.

## Running the suite

From the repository root, run `just test` for the shared compiler checks and
`just sprout` for runtime equivalence. CI also runs the benchmark preflight
without collecting timings. Use `just sprout --backend swc --filter gating` to
narrow a runtime failure to one backend and a path substring.

| Check                                                                 | Coverage                                                                                                                                                                           |
| --------------------------------------------------------------------- | ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `cargo test --workspace --all-features`                               | OXC snapshots, shared compiler tests, the same 27 transform cases and allocation budgets on both adapters. `just test` also runs the ignored 1,500-block case.                     |
| `cargo run --locked -p compiler-frontends --bin configured`           | Every snapshot input with its first-line options, using both compile and read-only lint. Also exercises inference, all-functions mode, runtime features, comments and source maps. |
| `cargo run --locked -p compiler-frontends --bin hir`                  | HIR, diagnostics and bailouts for both adapters, plus focused and generated inputs. Pass `-- --dump file.tsx` to inspect an individual clean input.                                |
| `cargo run --locked -p compiler-frontends --bin codegen`              | Native emission, binding identities and focused runtime behavior.                                                                                                                  |
| `cargo run --locked -p compiler-frontends --example host`             | Downstream SWC transforms and execution, including shadowed instrumentation flags.                                                                                                 |
| `cargo run --locked -p compiler-frontends --bin numbers`              | Constant folding conversions compared with the pinned OXC implementation.                                                                                                          |
| `cargo run --locked -p compiler-frontends --bin bench_frontends -- 0` | Four compilation paths on the same JS and JSX inputs, failing on any unmatched result.                                                                                             |

## Interpreting differences

The [snapshot suite](../../crates/oxc_react_compiler/tests/snapshot.rs) owns
the golden files. The configured runner uses the same pragma parser and
compares per-function decisions, source spans, reasons, slot counts, fatal
status, full diagnostics and lint categories. It checks normalized code,
including narrow allowances for fixer-inserted parentheses. A second SWC
resolver run on a copy is a test oracle for binding identities. Neither
production compilation nor the host example uses this oracle.

The [corpus reader](src/corpus.rs) discovers new fixtures recursively and
lists the known parser failures. Eleven are rejected by both TSX parsers
and two Flow nullable types are accepted by OXC alone. A new failure or
stale exception fails the configured check. The HIR runner also checks
[inputs without function roots](no-roots.txt), [recoverable diagnostics](diagnostic-fixtures.txt)
and [early bailouts](bailout-fixtures.txt). Runtime exclusions are shared in
[Sprout](../sprout/src/exclusions.ts). Both backends run the same selection.
Comment placement is tested separately because OXC prunes removed statement
comments and SWC moves them to surviving anchors.

## Measuring performance

```sh
cargo build --release --locked -p compiler-frontends --bin bench_frontends
python3 tasks/frontends/bench_frontends.py --infer --runs 4 --samples 16
python3 tasks/frontends/bench_frontends.py --runs 4 --samples 16
```

The benchmark selects JS and JSX files accepted by SWC as ECMAScript modules.
This selection differs from the TSX snapshot corpus. It reports total time
from source through printing, and time inside the compiler integration with
the input AST already available. The resolved bridge prints the SWC tree,
parses and compiles with OXC, prints again, then parses and resolves in SWC.
The deferred bridge omits initial SWC resolution. Both bridges pay the round
trip even for files that produce no edits. The harness checks output hashes
and work counts outside the timed region. Compare the `corpus` row to include
unchanged inputs. Each mode uses the same inputs for all four paths.

For OXC-only changes, use the same harness and corpus in each checkout.
Build with `cargo build --release --locked -p oxc_sprout --example bench_frontend`.
Run `python3 tasks/frontends/compare.py BASELINE CANDIDATE --runs 4 --pairs 8`
with the two executables. The harness checks fixture, rewrite and diagnostic
counts. The [experiment log](HISTORY.md) records earlier measurements and
intermediate designs.
