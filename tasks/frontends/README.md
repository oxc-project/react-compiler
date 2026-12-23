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

### Local arm64 macOS measurements

The release harness at `243f6e1` used 1,853 JS and JSX modules and excluded
zero after preflight. Inference rewrote 651 files. All-functions mode rewrote
1,390. Each row shows the median milliseconds per corpus over four processes
and 16 paired samples per process. The last column is the median paired time
saved by native SWC against the resolved bridge, with the middle 50% in brackets.

| Mode and timing   |    OXC |    SWC | Resolved bridge | Deferred bridge |        SWC time saved |
| ----------------- | -----: | -----: | --------------: | --------------: | --------------------: |
| Infer, end to end |  96.71 | 107.19 |          128.04 |          126.64 | 16.24% [16.02, 16.60] |
| Infer, host AST   |  85.75 |  91.76 |          113.45 |          113.69 | 19.13% [18.92, 19.45] |
| All, end to end   | 164.45 | 179.38 |          199.30 |          198.60 | 10.38% [10.06, 10.60] |
| All, host AST     | 151.48 | 161.50 |          183.12 |          184.10 | 12.25% [11.96, 12.45] |

These measurements exclude disk I/O, source maps and downstream bundler
passes. The larger inference saving reflects the cost of the round trip even
when a file has no eligible component. Neither the fixture mix nor the
timing results predict a particular bundler's total build time.

The separate OXC-only comparison used local `main` at `74c7405` and the
same 2,195 files, including TypeScript and fixture-specific options. Over
32 pairs, end-to-end compilation went from 192.44 to 182.58 ms (5.18%
paired reduction), and lint from 166.12 to 161.42 ms (3.01%). Both builds
rewrote 1,603 files and reported the same diagnostic counts. The release
benchmark executable grew from 4,091,968 to 4,125,120 bytes (+0.81%).
Two runs per executable with `/usr/bin/time -l` showed peak process memory
footprints of 85.49–85.51 MB on main and 85.16–85.28 MB on the branch.
