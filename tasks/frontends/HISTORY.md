# Frontend experiment log

These measurements and limitations describe earlier stages of the branch.
See the [current test and benchmark guide](README.md) for the supported commands.

# Borrowed AST views for React Compiler lowering

This workspace member exercises both frontend libraries. The default workspace build excludes this harness and SWC. Run the following commands from the repository root.

## Native output from both frontends

```sh
cargo run -p compiler-frontends --locked --bin codegen
```

The [output runner](src/bin/codegen.rs) compiles 34 [focused fixtures](codegen/fixtures/)
plus [a methods fixture](codegen/methods.jsx) and 12 existing compiler fixtures
with OXC and SWC independently. It uses all-functions mode except for the
explicit selection case and ignores comments. It applies the SWC fixer and
printer, reparses the result with OXC, and checks syntax and bindings before
comparing both programs under one printer. This normalization is confined to
the test. The comparison covers
cache checks and writes, JSX, callbacks, outlined helpers, control flow, module
imports, explicit root selection and bailouts. The runner also executes the
SWC output for `runtime.jsx` and `methods.jsx` in Node with a small memo
cache stub. These exercises cover cache hits, invalidation, early returns,
captured values, method names and non-constructible methods.

For each focused fixture and each rewritten JS module in the compiler corpus,
the runner also checks binding identities. The corpus runs both SWC APIs. It clears syntax contexts on a test
copy, resolves it with SWC and compares the two trees' scope and reference
contexts up to a one-to-one renaming of local marks. Empty, unresolved and
module contexts must match exactly. The selection fixture also checks that
the skipped function is unchanged, including its original marks.

The shared [emitter](../../crates/react_compiler_core/src/codegen.rs) uses
static dispatch. Each adapter builds its own AST directly. See the
[SWC API and limitations](../../crates/swc_react_compiler/README.md).

## Inference, TypeScript and configuration

```sh
cargo run --locked -p compiler-frontends --bin configured
```

The [configured runner](src/bin/configured.rs) compares 1,852 JS/JSX modules
in inference mode and 312 TS/TSX modules in both inference and all-functions
modes. Inputs must parse as ES modules. Both compilers receive the same
options, including real comments for suppression handling. Test pragmas
are ordinary comments. Checks cover compiled roots, slots, diagnostic messages,
fatal status, output syntax and resolved SWC binding identities.

| Language | Mode  | Modules | Compiled roots | Memo slots |
| -------- | ----- | ------: | -------------: | ---------: |
| JS/JSX   | Infer |   1,852 |            787 |      4,545 |
| TS/TSX   | Infer |     312 |            163 |        591 |
| TS/TSX   | All   |     312 |            270 |        955 |

The comparison prints both results with OXC after parsing and checking the
output. If the SWC fixer changes untouched code, the runner also tries the
same SWC fixer and printer on the reference output. This catches changes such
as redundant IIFE parentheses or unused literals in a sequence. The default all-functions
benchmark retains its stricter comparison.

The [configuration fixture](codegen/configured.tsx) exercises React versions,
a custom runtime, opt-ins, opt-outs, annotation, syntax, SSR, lint, environment
settings and fatal suppression errors. The runner checks six comments and
looks up original positions in an SWC source map for a generated call, JSX
tag and untouched return. The [type fixture](codegen/types.ts) covers
signatures and assertions. The checks do not type-check generated code.

The configured runner applies the original pragmas from 34 gating, guard,
instrumentation and refresh fixtures. It then enables all five options in
inference mode on the 1,852 JS/JSX and 312 TS/TSX modules and checks the
output and SWC bindings again. It also compares the combined
[feature fixture](codegen/features.js) in client, SSR and lint modes.
The OXC entry point has no filename argument, so comparisons use an anonymous
SWC file. A [Node test](codegen/features.mjs) runs the generated SWC modules
with a named file. It checks dynamic gate precedence, the hoisted binding,
guard cleanup on exceptions, render counter arguments, and cache invalidation
after a source edit against Node's HMAC-SHA256 result.

## Native OXC, native SWC and the text round trip

```sh
cargo build --locked --release -p compiler-frontends --bin bench_frontends
python3 tasks/frontends/bench_frontends.py --runs 4 --samples 16
python3 tasks/frontends/bench_frontends.py --infer --runs 4 --samples 16
```

[The Rust driver](src/bin/bench_frontends.rs) times the same source strings
in one release executable. End-to-end time starts with source in memory and
ends with a printed string. The inner timer measures the compiler integration
once the host has its input AST.

| Path       | Before the inner timer          | Inside the inner timer                                                                            | After the inner timer |
| ---------- | ------------------------------- | ------------------------------------------------------------------------------------------------- | --------------------- |
| Native OXC | OXC parse and semantic analysis | Compile and transform the OXC program                                                             | OXC print             |
| Native SWC | SWC parse and resolve           | Compile directly into the resolved SWC program                                                    | SWC fixer and print   |
| Bridge     | SWC parse and resolve           | SWC print, OXC parse, semantic analysis, compile, transform and print, then SWC parse and resolve | SWC fixer and print   |
| Deferred   | SWC parse                       | Same round trip as Bridge                                                                         | SWC fixer and print   |

The bridge models a bundler that already resolved its SWC AST. Deferred
allows a host to skip the first resolution. Both return a resolved SWC AST
for downstream transforms. The initial SWC print uses the pristine parser
tree. Neither bridge runs a fixer on that input. Both always make the round
trip, including on modules that ultimately have no rewrites. A bundler able
to skip such modules entirely would avoid that cost.

### Matching the work

To run the same checks as CI without timing the compiler, use

```sh
cargo run --locked -p compiler-frontends --bin bench_frontends -- 0
```

The driver checks each input on all four paths before timing. It uses
OXC's `compile_with_outcomes` for the compiled root and memo slot counts.
It also compares the ordered diagnostic messages. Each printed result is
parsed, semantically checked and printed again with OXC. The driver lists
any mismatches by filename and fails on exclusions. Timed OXC calls use
`compile`. Every timed output is hashed outside the timers and checked
against its own preflight result.

### Investigating the original 400 exclusions

At `90784c6`, 1,452 of the 1,852 compiler fixtures accepted by SWC as
JS/JSX modules passed. The first difference was output in 241 cases, root
count in 135, diagnostics count in 20 and memo slots in four. These were
overlapping problems. The following counts show the remaining exclusions
after each group of changes, in test order.

| Changes                                                                                                      | Remaining |
| ------------------------------------------------------------------------------------------------------------ | --------: |
| Original comparison                                                                                          |       400 |
| Place helpers beside declarations, emit object methods and use shorthand bindings                            |       220 |
| Match all-functions discovery, parameter semantics, async roots and helper order                             |       102 |
| Handle FBT, string and numeric literals, hoisted declarations and opt-out diagnostics                        |        50 |
| Apply shared captured-closure outlining, including method factories                                          |        18 |
| Match labeled control flow, loop initializers, JSX strings and assignment expressions                        |         6 |
| Merge runtime imports, preserve existing cache imports, and align remaining loop diagnostics and JSX quoting |         1 |

The original output comparison passes for **1,851 modules**. In
[`multi-arrow-expr-export-default-gating-test.js`](../../crates/oxc_react_compiler/fixtures/gating/multi-arrow-expr-export-default-gating-test.js),
SWC's fixer wraps a default-exported arrow in parentheses. When normal
comparison fails, the runner uses the parsed AST to identify that exact
expression and checks that dropping just its two delimiters yields the
expected bytes. It reports this case separately. Four diagnostics with
matching counts but different messages also now use the shared diagnostics.

All **1,852 modules** qualify for timing with this check. The 1,389 rewritten
modules contain 1,705 compiled roots and 6,613 memo slots. The other 463
have no successful rewrites. All 34 focused fixtures and all five generated
workloads also qualify. Matching here does not establish identical source
locations or runtime behavior on every input.

By default the corpus uses all-functions mode on both frontends.
Pass `--infer` to measure automatic selection on the corpus. The inference
run verifies 650 rewritten and 1,202 unchanged modules. Both parsers skip
comments during timing, so two roots with Flow suppressions also compile
(789 roots and 4,547 slots). In addition to the default export case, three
inference inputs match after applying SWC's fixer to the reference. The
runner lists each affected filename before timing.

Generated modules and the focused selection fixture use inference on both
frontends.
In the sparse module only the final 20 of 200 functions have uppercase names.
The timings exclude disk I/O, comment preservation, source maps and preflight
checks. They cover JS and JSX with default compiler options.

[The measurement script](bench_frontends.py) checks input and output
fingerprints across fresh processes. Each process discards four warmups,
then balances execution order across groups of four samples. Corpus totals
sum the rewritten and unchanged batches within each sample before computing
medians. Time saved is the median of `100 × (1 − native SWC / bridge)` for
paired samples. Positive values favor native SWC.

### Configured SWC frontend on arm64 macOS

Rust 1.100.1, workspace release profile, 64 paired measurements in four
processes for each mode. Times are median milliseconds for the same 1,852
modules. Savings are paired medians relative to each text round trip.

| Mode  | Measurement   |     OXC |     SWC |  Bridge | Deferred | Saved vs Bridge | Saved vs Deferred |
| ----- | ------------- | ------: | ------: | ------: | -------: | --------------: | ----------------: |
| Infer | End to end    |  95.175 | 105.428 | 126.301 |  124.969 |          16.53% |            15.55% |
| Infer | From host AST |  84.152 |  89.950 | 111.791 |  111.965 |          19.52% |            19.60% |
| All   | End to end    | 160.806 | 175.617 | 196.275 |  194.989 |          10.60% |             9.98% |
| All   | From host AST | 147.666 | 157.616 | 180.191 |  180.450 |          12.57% |            12.66% |

In inference mode the middle 50% of paired savings against Bridge was
16.28–16.83% end to end and 19.27–19.78% from the host AST. Native SWC
saved 11.39% end to end for rewritten modules and 32.28% for unchanged
modules, where the text round trip accounts for more of the work.

Before the gating and development options were implemented, the run at
`3c8444c` measured 95.021 ms for OXC and 105.323 ms for SWC in inference
mode, and 160.872 ms and 175.701 ms respectively in all-functions mode.
These runs measure default performance with the new options off. Small
differences between separate runs can reflect machine load.

### Full JS/JSX corpus at `974a837` on arm64 macOS

This revision used explicit SWC offsets for the generated inputs and the
focused selection fixture.

Rust 1.100.1, workspace release profile, 64 measured samples per path in
four processes. Times are median milliseconds per batch. The middle 50%
of end-to-end savings against Bridge was 10.53–11.10%. For integration
from a resolved AST it was 12.37–12.89%. The original run below covered
400 fewer compiler fixtures and two fewer focused fixtures, so the totals
cannot measure a regression between revisions.

#### Source to printed output

| Workload                    |     OXC |     SWC |  Bridge | Deferred | Saved vs Bridge | Saved vs Deferred |
| --------------------------- | ------: | ------: | ------: | -------: | --------------: | ----------------: |
| All 1,852 compiler fixtures | 163.911 | 177.759 | 198.979 |  197.971 |          10.76% |            10.10% |
| With rewrites               | 134.829 | 146.993 | 165.119 |  164.287 |          11.10% |            10.45% |
| Without rewrites            |  28.895 |  30.795 |  33.983 |   33.519 |           9.29% |             8.21% |
| Focused fixtures            |   1.345 |   1.472 |   1.681 |    1.681 |          13.00% |            12.10% |
| JSX                         |   3.016 |   3.726 |   4.058 |    4.000 |           7.35% |             6.71% |
| Callbacks                   |   7.556 |   8.750 |   9.721 |    9.690 |          10.47% |             9.94% |
| Control flow                |  18.868 |  19.887 |  20.962 |   20.774 |           4.44% |             4.39% |
| Destructuring and literals  |   6.438 |   7.567 |   8.268 |    8.214 |           8.67% |             7.79% |
| 20 of 200 selected          |   0.429 |   0.610 |   0.887 |    0.862 |          30.77% |            29.23% |

#### Compiler integration from the host AST

| Workload                    |     OXC |     SWC |  Bridge | Deferred | Saved vs Bridge | Saved vs Deferred |
| --------------------------- | ------: | ------: | ------: | -------: | --------------: | ----------------: |
| All 1,852 compiler fixtures | 150.675 | 160.116 | 182.818 |  183.542 |          12.68% |            12.70% |
| With rewrites               | 124.278 | 132.011 | 151.378 |  151.772 |          12.99% |            13.04% |
| Without rewrites            |  26.279 |  28.106 |  31.565 |   31.484 |          10.97% |            10.87% |
| Focused fixtures            |   1.195 |   1.298 |   1.526 |    1.542 |          15.31% |            15.48% |
| JSX                         |   2.821 |   3.274 |   3.585 |    3.572 |           8.80% |             8.65% |
| Callbacks                   |   7.130 |   7.746 |   8.727 |    8.741 |          11.86% |            12.00% |
| Control flow                |  18.318 |  18.961 |  20.013 |   19.918 |           4.59% |             4.93% |
| Destructuring and literals  |   6.077 |   6.699 |   7.439 |    7.469 |          10.27% |            10.00% |
| 20 of 200 selected          |   0.313 |   0.376 |   0.658 |    0.666 |          42.65% |            43.40% |

### Original matched subset at `90784c6` on arm64 macOS

Rust 1.100.1, workspace release profile, 64 measured samples per path in
four processes. All times are median milliseconds per batch. Savings compare
native SWC against each bridge. The last two columns use paired percentages,
which can differ from ratios of the displayed medians.

#### Source to printed output

| Workload                      |     OXC |     SWC |  Bridge | Deferred | Saved vs Bridge | Saved vs Deferred |
| ----------------------------- | ------: | ------: | ------: | -------: | --------------: | ----------------: |
| All matched compiler fixtures | 120.204 | 126.080 | 146.802 |  145.912 |          13.99% |            13.33% |
| With rewrites                 |  92.997 |  97.792 | 114.813 |  114.231 |          14.72% |            14.15% |
| Without rewrites              |  27.146 |  28.276 |  31.919 |   31.610 |          11.35% |            10.48% |
| Focused fixtures              |   1.215 |   1.296 |   1.571 |    1.548 |          16.23% |            15.83% |
| JSX                           |   2.911 |   3.540 |   3.871 |    3.839 |           9.13% |             7.98% |
| Callbacks                     |   7.339 |   8.374 |   9.526 |    9.449 |          12.00% |            11.31% |
| Control flow                  |  18.785 |  19.356 |  20.690 |   20.581 |           6.08% |             6.26% |
| Destructuring and literals    |   6.275 |   7.278 |   8.046 |    8.023 |           9.93% |             9.38% |
| 20 of 200 selected            |   0.406 |   0.574 |   0.861 |    0.832 |          33.42% |            31.15% |

#### Compiler integration from the host AST

| Workload                      |     OXC |     SWC |  Bridge | Deferred | Saved vs Bridge | Saved vs Deferred |
| ----------------------------- | ------: | ------: | ------: | -------: | --------------: | ----------------: |
| All matched compiler fixtures | 109.979 | 112.811 | 134.625 |  135.000 |          16.11% |            16.21% |
| With rewrites                 |  85.244 |  87.109 | 104.936 |  105.241 |          16.93% |            17.11% |
| Without rewrites              |  24.677 |  25.700 |  29.592 |   29.653 |          13.14% |            13.26% |
| Focused fixtures              |   1.076 |   1.138 |   1.428 |    1.423 |          18.90% |            19.36% |
| JSX                           |   2.711 |   3.085 |   3.432 |    3.425 |          10.72% |            10.16% |
| Callbacks                     |   6.926 |   7.372 |   8.561 |    8.541 |          13.90% |            13.65% |
| Control flow                  |  18.243 |  18.416 |  19.769 |   19.739 |           6.50% |             6.96% |
| Destructuring and literals    |   5.908 |   6.396 |   7.223 |    7.265 |          11.75% |            11.81% |
| 20 of 200 selected            |   0.289 |   0.346 |   0.642 |    0.635 |          45.03% |            44.96% |

For the matched corpus the middle 50% of paired end-to-end savings was
13.62–14.54% against Bridge and 12.89–13.84% against Deferred. Starting
from a resolved SWC AST, the middle 50% of integration savings was
15.79–16.49%. Sparse selection benefits most because the bridge prints
and reparses the entire module even when most functions stay untouched.
The native OXC path had the lowest source-to-source median on these inputs.

## End-to-end SWC benchmark

Build [bench_swc](src/bin/bench_swc.rs) with each compiler revision and save
the release binaries separately. Run from the repository root.

```sh
cargo build -p compiler-frontends --release --locked --bin bench_swc
python3 tasks/frontends/compare.py /path/to/baseline target/release/bench_swc --swc --runs 8 --pairs 10
```

To reproduce the two-pass baseline, copy `src/bin/bench_swc.rs`,
`src/bin/bench_inputs/` and `src/corpus.rs` into the same paths under `tasks/frontends` in a separate
checkout of `4394c4d`. Omit the two marks from the call to `compile_components`
there and insert the following before reading `compile_start.elapsed()`.
Build that checkout with its own target directory.

```rust
if report.compiled > 0 {
    program = program.apply(resolver(Mark::new(), Mark::new(), false));
}
```

The total includes a fresh SWC globals context and source file per module,
parsing, resolution, compilation, the fixer and printing. The pass timer
covers compilation through a resolved output AST. File reads, initial syntax
filtering and hashing printed strings are outside both timers. Each pair must
match on module count, compiled roots, memo slots, diagnostic count and
output hash. Each run starts two fresh processes, warms them up twice and
alternates measurement order.

The workload includes the focused fixtures, 200-component modules, a module
selecting only the last 20 of 200 components, and compiler JS/JSX fixtures
that SWC parses as modules. The corpus selects all roots to exercise the
compiler independently of inference and fixture pragmas. This includes
bailouts and is not representative of any particular bundler's selection policy.

### Preserving SWC syntax contexts

Compared with `4394c4d`, the emitter assigns syntax contexts as it builds
nodes and keeps the original resolver marks for module bindings. The OXC
specialization still uses just an identifier. Both release binaries used
the same benchmark with the baseline adjustment above. All counts and
printed output hashes matched over 8 runs of 10 pairs each.

Times are median milliseconds per batch. Changes are medians of per-pair
percentages, so they can differ from the ratio of the two medians. Negative
values mean less time. The range describes the middle half of paired changes.

| Workload                   | Two passes (ms) | One pass (ms) | End-to-end change |         Middle 50% | Compiler pass change |
| -------------------------- | --------------: | ------------: | ----------------: | -----------------: | -------------------: |
| 1,852 JS/JSX modules       |          169.29 |        169.43 |            +0.24% |   -0.73% to +1.28% |               +0.10% |
| 34 focused fixtures        |            1.64 |          1.63 |            +0.19% | -20.25% to +21.60% |               -0.65% |
| JSX                        |            3.65 |          3.59 |            -1.37% |   -4.83% to +1.33% |               -1.83% |
| Callbacks                  |            8.71 |          8.52 |            -1.84% |   -4.21% to +0.25% |               -2.26% |
| Control flow               |           20.18 |         20.18 |            +0.14% |   -2.17% to +2.07% |               +0.04% |
| Destructuring and literals |            7.57 |          7.47 |            -1.95% |   -3.77% to +0.01% |               -2.34% |
| 20 of 200 JSX roots        |            0.66 |          0.62 |            -6.49% |   -9.63% to -4.11% |              -10.83% |

The corpus produced 1,578 compiled roots across 1,274 rewritten modules,
6,124 memo slots and 678 diagnostics. The overall change was within the
observed variation. When few roots change in a large module, resolving only
once avoids revisiting many untouched functions. The short fixture batch
was particularly noisy.

Separately, 64 paired OXC measurements against the same checkpoint showed
-0.60% for the full fixture compile (-2.08% to +0.54% middle half) and
+0.83% for callbacks (-0.45% to +2.23%). Initial Criterion increases on
`App.tsx` and `binder.ts` did not reproduce over eight alternating pairs
of the OXC benchmark executables (+0.03% and -0.01% by sample median).
The OXC and SWC harnesses have different inputs and timing boundaries.

## Real HIR from SWC

```sh
cargo run -p compiler-frontends --locked --bin hir
```

The [differential runner](src/bin/hir/main.rs) parses each input independently with SWC and OXC. SWC runs its resolver, then [indexes declarations](../../crates/swc_react_compiler/src/scopes.rs) by interned name and syntax context. The index supplies dense symbol IDs and import metadata. [Expression views](../../crates/swc_react_compiler/src/syntax.rs) borrow native SWC children and argument slices. Positions are normalized by subtracting the source file's starting byte.

The compiler specializes [HIR lowering](../../crates/react_compiler_core/src/react_compiler_lowering/build_hir.rs) for each implementation of [Scopes](../../crates/react_compiler_core/src/scope.rs) and [Syntax](../../crates/react_compiler_core/src/react_compiler_lowering/build_hir/syntax.rs). OXC keeps its semantic reference IDs and existing scope tables. SWC pays for its resolver, declaration index and copies of import strings into the compiler arena. Neither path constructs a second AST. The runner parses twice solely to compare the two results.

The [shared function adapter](../../crates/react_compiler_core/src/react_compiler_lowering/build_hir/adapter.rs) takes borrowed function declarations, expressions and arrows. The [SWC adapter](../../crates/swc_react_compiler/src/functions.rs) handles generators, async functions and await, expression and block bodies, directives, named recursion, nested declarations, and plain, destructured, defaulted or rest parameters. Each root gets an independent compiler environment.

- The runner independently selects outermost function declarations, expressions and arrows in source order. This includes callbacks, immediately invoked functions, exports and roots in top-level conditions, loop heads and blocks. OXC uses the semantic node table. SWC indexes module bindings before walking the module for roots. Each parent’s HIR includes its nested functions. Classes, standalone object methods and TypeScript namespaces are excluded from root discovery.
- [Member writes](../../crates/react_compiler_core/src/react_compiler_lowering/build_hir/writes.rs) share receiver and key evaluation, static and computed stores, compound assignments, prefix and postfix updates, logical assignments and deletes. Logical assignments snapshot identifier operands before the property load so a getter cannot redirect the store. Calls, constructor arguments, spreads and optional chains borrow the native nodes.
- [SWC statement views](../../crates/swc_react_compiler/src/statements.rs) iterate native statements and borrow their children. Both adapters call the [same control-flow builder](../../crates/react_compiler_core/src/react_compiler_lowering/build_hir/control_flow.rs) for branches, logical and ternary expressions, loops, labeled exits, switch fallthrough, returns, throws and try/catch. The builder determines block order, jump targets and exception edges. Each adapter handles its own declaration syntax, scope lookup and diagnostics.
- The SWC index distinguishes lexical scopes from functions. Block, loop, switch and catch bindings can shadow outer names. References through a lexical block alone do not create captures. The SWC adapter also indexes function-scoped `var` declarations before visiting nested blocks, tracks captures in getters and setters, and handles repeated declarations. Simple `let` bindings can be initialized on different paths. Block bodies can end implicitly.
- [Shared pattern lowering](../../crates/react_compiler_core/src/react_compiler_lowering/build_hir/patterns.rs) emits one destructure per level. Simple bindings go into the HIR pattern directly. Nested targets, defaults and captured stores use promoted temporaries followed by stores in source order. Both frontends use the compiler's undefined check and default branch. [SWC patterns](../../crates/swc_react_compiler/src/patterns.rs) cover parameters, arrow and method parameters, declarations, iteration declarations and destructuring assignments to identifiers or members. The SWC scope visitor tracks binding positions separately from expressions in keys and initializers. OXC keeps its native dispatch for typed targets.
- [TypeScript lowering](../../crates/swc_react_compiler/src/typescript.rs) borrows runtime expressions inside assertions, non-null assertions and instantiations. Both frontends share the cast instruction and type allocation. OXC preserves its native type subtree and semantic IDs for emission. The SWC path identifies the annotation by its byte range in the same input and supplies its HIR category. The comparison checks the range, category and assertion form. It also compares source ranges for opaque enum declarations. Neither check proves that a future SWC emitter will rename identifiers correctly.
- [Literal lowering](../../crates/react_compiler_core/src/react_compiler_lowering/build_hir/aggregates.rs) reads native iterators in evaluation order and reserves the HIR array or object once. Templates, tagged templates, constructors and sequences use the same evaluation order in both adapters. The [SWC adapter](../../crates/swc_react_compiler/src/aggregates.rs) handles holes, spreads, shorthand properties, computed keys and methods with static names. Computed `["__proto__"]` retains its distinct semantics.
- [Shared JSX lowering](../../crates/react_compiler_core/src/react_compiler_lowering/build_hir/jsx.rs) handles elements, fragments, dotted tags, namespaces, attributes, expression children, whitespace and entity decoding. The [SWC adapter](../../crates/swc_react_compiler/src/jsx.rs) reads raw strings and recovers spread braces from the original source. It expects parsed input with valid byte offsets. The shared fbt/fbs prepass resolves lowercase tag bindings through the frontend and visits nested tags in source order using an explicit worklist. It preserves whitespace and reports duplicate enum, plural and pronoun labels. Both adapters skip spread children in this prepass only.
- SWC indexes each function scope and the first use of each outer binding in every intervening closure. JSX tag references use the opening element span. Captured writes use shared context storage, while ordinary captures retain local loads. Forward captures in initializers issue a hoisted declaration before the enclosing statement. Both paths share HIR creation for hoisting, nested functions, identifier assignments, context places and function finalization.

The [snapshot checker](src/bin/hir/snapshot.rs) checks identifier consistency and predecessor and successor links. It compares HIR and identifier debug dumps for the root and every nested function, including terminal operands, evaluation order, branch spans, jump variants, case lists and handler bindings. It checks the compiler’s skip reason and recorded diagnostics, including label spans. It compares HIR immediately after lowering and again after SSA construction, redundant phi elimination and type inference. Append `-- --dump` to inspect the focused cases.

The [focused suite](fixtures) includes 83 roots in 75 clean modules, 19 diagnostic examples and a destructured catch that stops lowering. All 984 corpus expressions run in eight contexts for 7,872 additional checks. Each expression appears in a plain return, inside TypeScript assertions, in a JSX callback, before a branch join, in a destructured array of objects, in a conditional member assignment, in an fbt parameter and in a loop with a destructuring assignment.

The recursive scan covers 2,194 compiler fixtures. The former clean manifest has 2,862 roots in 2,110 modules. The [diagnostic manifest](diagnostic-fixtures.txt) requires completed HIR plus matching diagnostics. The [bailout manifest](bailout-fixtures.txt) checks early failures separately, including any HIR available before an SSA failure. The runner compares every selected root and fails on changes between these categories. Pass file paths after `--` to check inputs individually. Individual runs expect clean HIR and report other outcomes separately.

| Source          | Files | Matched without diagnostics | Matched with diagnostics | Matching early bailout | Outside comparison |
| --------------- | ----: | --------------------------: | -----------------------: | ---------------------: | -----------------: |
| TS              |   173 |                         170 |                        3 |                      0 |                  0 |
| TSX             |   139 |                         136 |                        3 |                      0 |                  0 |
| JS, JSX and MJS | 1,882 |                       1,804 |                       46 |                      7 |                 25 |
| Total           | 2,194 |                       2,110 |                       52 |                      7 |                 25 |

All 42 modules in the fbt fixture directory completed HIR comparison, including eight with matching diagnostics. Of the 25 excluded files, 13 could not be parsed and 12 had no eligible root. No completed HIR comparison differed. The runner uses TSX for `.js` fixtures to handle embedded types, TS for `.ts`, and JSX for plain scripts with a first-line `@script` pragma. The latter lets SWC parse `with` statements for diagnostic comparison. Other compiler options use the default HIR environment.

The HIR runner uses the SWC lowering API and continues through type inference. SWC assumes unmodified parser output with valid byte ranges and the SWC resolver applied once. Assignment targets in loop heads use the same HIR stores as ordinary assignments. The adapter follows OXC’s diagnostic paths for `var`, `with`, inline classes, accessors, computed destructuring keys, expression initializers in classic `for` loops and `finally`. For example, both frontends analyze the blocks of a `try`/`finally` for linting while declining to optimize it. A matching bailout does not imply successful lowering. Production component selection, SWC emission, type checking and runtime equivalence of SWC output are outside this comparison.

## Expression microbenchmark

The default binary compares two ways of lowering the same expression from each of the native OXC and SWC trees.

```sh
cargo run -p compiler-frontends --release --locked --bin expressions
```

Append `-- --dump` to see the instructions for each focused example. A run fails on an instruction mismatch, an unexpected optional-chain trace, or a heap allocation in a warmed lowering batch.

## Design

- [lower.rs](src/lower.rs) defines a borrowed `Syntax` interface. `view()` returns one enum containing scalars, native child references, and native argument slices. A generic `Lower` implementation matches this view. Rust specializes it per frontend.
- [oxc.rs](src/oxc.rs) and [swc.rs](src/swc.rs) also implement a `Direct` control. Each control matches native node variants and calls the same IR builder directly. This is a viable integration strategy in its own right, especially for hot syntax or cases where the two ASTs differ substantially.
- The small expression IR records evaluation order, argument positions, method receivers and nullish guard destinations. A guard skips computed keys and arguments through its result slot. Parentheses end a chain while preserving a method receiver. [expected.txt](expected.txt) checks these details independently of the four-way comparison.

This experiment measures dispatch and lowering into a small instruction buffer. It does not use the full React HIR, resolve bindings, run optimizations, build output ASTs or compare against the existing SWC Babel bridge. Its recursive traversal is for bounded benchmark inputs only.

## Measurement

[main.rs](src/main.rs) parses both trees once, compares the four outputs per expression, preallocates the output by running a batch, then counts global allocator calls for each path using that same buffer. Each timing sample processes about 150,000 expressions. The executable reports median nanoseconds per expression and the median and quartiles of 21 paired view/direct ratios, alternating which implementation runs first. Below 1 favors the view.

[expressions.txt](expressions.txt) contains 30 focused inputs. [corpus.rs](src/corpus.rs) samples single-line returns and const initializers from top-level JavaScript fixtures. It retains supported expressions up to 256 bytes, excluding bare names and numbers. Repeated expressions are counted. The mix is specific to this checkout.

### Local results

Rust 1.100.1 on arm64 macOS, matching the workspace release profile with fat LTO. Each cell is the median of five runs' paired ratios.

| Input           | Expressions | OXC view/direct | SWC view/direct |
| --------------- | ----------: | --------------: | --------------: |
| Fixture sample  |         984 |           0.991 |           1.004 |
| Arithmetic      |           7 |           1.124 |           0.995 |
| Member access   |           6 |           1.061 |           1.010 |
| Calls           |           7 |           0.958 |           0.991 |
| Optional chains |          10 |           0.980 |           1.039 |

All four paths agreed and allocated zero times with a warmed output buffer. The fixture sample was close to parity. The focused groups show that inlining and static dispatch alone do not guarantee identical throughput. Prefer direct native matches feeding shared lowering helpers where a regression persists in the full compiler.

The arm64 assembly contained no indirect calls in any of the four lowering functions. In optimized LLVM IR, both OXC paths had two switches and both SWC paths had three. The extra match on the borrowed view did not survive as a separate switch in this build.

To inspect the generated code, run the following from this directory and look for the four `Lower::lower` specializations in the emitted LLVM IR and assembly.

```sh
cargo rustc --release --locked --bin compiler-frontends -- --emit=asm,llvm-ir
find ../../target/release -name 'expressions.ll' -o -name 'expressions.s'
```

## Full OXC compiler comparison

The shared lowering code in [build_hir.rs](../../crates/react_compiler_core/src/react_compiler_lowering/build_hir.rs) uses [borrowed syntax views](../../crates/react_compiler_core/src/react_compiler_lowering/build_hir/syntax.rs) for identifier references, numbers, binary expressions, parentheses, non-null assertions, member reads, calls, and optional chain links. The OXC adapter keeps argument slices and member handles borrowed. Other expressions still dispatch to the native OXC lowerer. The real HIR, semantic resolver, compiler passes and emitter remain in use. The opt-in SWC bridge is disabled for these timings.

[bench_frontend.rs](../sprout/examples/bench_frontend.rs) uses the same input configuration as the snapshot runner. It measures a batch of all compiler fixtures and five generated files, plus the TS and TSX fixture subset on its own. The first contains 200 JSX components using computed properties, optional calls, arithmetic and method calls. The second contains 200 lists, each with a `map` callback and an event handler capturing the current item and outer bindings. The third contains 200 components with early returns, loop exits and conditional JSX. The fourth contains 200 components that destructure props and build object and array literals with spreads. The fifth contains 200 typed JSX components using non-null assertions, `as`, `satisfies` and templates. Total time includes parsing and semantic analysis, followed by either lint or compile, in-place transformation when applicable, and printing for compile. The inner timer measures lint or compile plus application of rewrites. Fixture loading, option preparation and arena resets are outside the timers.

To reproduce the experiment from the repository root, build the baseline in a temporary checkout with the same harness. Keep the temporary checkout in place while benchmarking because the baseline reads its own fixture directory.

```sh
base=$(mktemp -d)
git archive 74c7405 | tar -x -C "$base"
mkdir -p "$base/tasks/sprout/examples"
cp tasks/sprout/examples/bench_frontend.rs "$base/tasks/sprout/examples/"
(cd "$base" && cargo build --release --locked -p oxc_sprout --example bench_frontend)
cargo build --release --locked -p oxc_sprout --example bench_frontend
python3 tasks/frontends/compare.py "$base/target/release/examples/bench_frontend" target/release/examples/bench_frontend
```

[compare.py](compare.py) keeps both executables warm, discards two warm-up pairs and alternates execution order. It checks file, rewrite and diagnostic counts for each pair. The per-pair percentage changes are summarized separately from the median times. Use the snapshot suite to check exact output and diagnostic equivalence.

### First stage on arm64 macOS, borrowed views only

Compared against `74c7405` with Rust 1.100.1, fat LTO, and one codegen unit. The 2,194 fixtures produced 1,602 file rewrites, 674 compile diagnostics and 670 lint diagnostics in both builds. The generated file was rewritten without diagnostics.

| Total time              | Native median | View median | Paired change | Middle 50% of changes |
| ----------------------- | ------------: | ----------: | ------------: | --------------------: |
| Fixtures, compile       |     192.83 ms |   189.00 ms |        −1.98% |      −3.41% to −0.48% |
| Fixtures, lint          |     167.21 ms |   163.26 ms |        −2.37% |      −2.79% to −1.80% |
| 200 components, compile |      15.68 ms |    15.56 ms |        −0.66% |      −1.37% to +0.24% |
| 200 components, lint    |      14.05 ms |    13.86 ms |        −1.00% |      −2.11% to +0.11% |

The table uses the default 30 pairs. Two additional 20-pair runs, one with the binary arguments reversed, gave fixture compile changes of −1.01% and +0.15%, and lint changes of −1.30% and −0.13%, respectively, expressed relative to native. These measurements support near parity for this subset. The size and direction of small differences varied across processes.

### First stage in the OXC workspace

The compiler source at OXC `d5b3bf5471` matched the baseline here. In a temporary checkout, I ran the following command before copying the changed compiler source into the OXC mirror, then repeated it with `--baseline native` in place of `--save-baseline native`.

```sh
cargo bench -p oxc_benchmark --bench react_compiler --bench linter --features react_compiler --locked -- -n --warm-up-time=1 --measurement-time=3 --sample-size=40 --save-baseline native
```

The React Compiler benchmark starts after parsing and includes semantic analysis and applying rewrites. The linter benchmark measures the general OXC linter. Criterion reported the following relative mean changes.

| File                       | React Compiler | Linter |
| -------------------------- | -------------: | -----: |
| RadixUIAdoptionSection.jsx |         +0.68% | +0.51% |
| react.development.js       |         −3.90% | −0.04% |
| App.tsx                    |         +2.21% | +0.04% |
| binder.ts                  |         −0.01% | −0.84% |
| kitchen-sink.tsx           |         −0.22% | −0.24% |

I repeated the two largest changes with the same React Compiler binaries in native, view, view, native order (35 samples per run, 1 second warm-up, 2 seconds measurement). The App.tsx point estimates were 867, 894, 876 and 887 µs. The react.development.js estimates were 116.13, 115.50, 116.14 and 115.75 µs. The differences changed direction between pairs. App.tsx merits another check as more syntax moves into shared lowering.

## Second stage on arm64 macOS, shared scopes and SWC integration

These comparisons use the first-stage OXC borrowed-view build as the baseline, with identical release settings. Save a copy of each `bench_frontend` executable to compare two revisions. For repeat runs, `--runs` restarts both processes, alternating launch order. Each run also alternates measurement order and discards two warm-up pairs.

```sh
python3 tasks/frontends/compare.py /path/to/borrowed /path/to/shared --runs 10 --pairs 8
```

The first scope refactor was flat on fixtures but slower on the 200-component file (+2.56% compile, +2.44% lint over 20 pairs). Forcing inlining did not remove that difference. The final version checks the captured-symbol set before looking up the declaring scope. Ordinary local reads can now skip a duplicate lookup. Two 30-pair comparisons, reversing launch order, ranged from −1.01% to +0.67% on fixture compile and −2.73% to +0.01% on the generated file. A single process pair can overstate small effects.

The longer run used ten fresh process pairs with eight measurements each. The last column is a separate control running the same borrowed-view executable on both sides (six launches with six pairs each). Each percentage is the median of paired changes. The middle 50% shows sample variation and is not a confidence interval.

| End-to-end              | Borrowed median | Shared median | Paired change |       Middle 50% | Control change |
| ----------------------- | --------------: | ------------: | ------------: | ---------------: | -------------: |
| Fixtures, compile       |       189.42 ms |     191.14 ms |        +1.06% | −0.89% to +2.20% |         +0.41% |
| Fixtures, lint          |       163.58 ms |     164.17 ms |        +0.81% | −0.07% to +2.03% |         −0.22% |
| 200 components, compile |        14.93 ms |      14.87 ms |        −0.62% | −1.61% to +0.43% |         −0.02% |
| 200 components, lint    |        13.37 ms |      13.26 ms |        −0.91% | −2.16% to +0.37% |         +0.51% |

A six-launch run with eight pairs per launch also showed a small fixture cost (+1.27% compile and +0.74% lint) and a small improvement on the generated file (−1.13% and −1.31%). This leaves a possible roughly 1% fixture regression relative to the first stage. File, rewrite and diagnostic counts agreed throughout.

Against the original `74c7405` build before either abstraction, six fresh process pairs with eight measurements each gave −1.24% fixture compile (192.58 → 191.02 ms), −0.86% fixture lint (166.86 → 164.09 ms), −2.67% generated compile (15.33 → 14.94 ms) and −2.64% generated lint (13.75 → 13.35 ms). A separate 20-pair run gave −0.73%, −1.64%, −3.00% and −3.35% respectively. The scope and syntax abstractions are statically dispatched. Timings measure the net change including the capture optimization.

In the pinned OXC workspace, the same Criterion command as above with baseline `borrowed` gave these mean changes. No input showed a statistically significant slowdown.

| File                       | React Compiler | Linter |
| -------------------------- | -------------: | -----: |
| RadixUIAdoptionSection.jsx |         −1.15% | +0.05% |
| react.development.js       |         +0.15% | −0.46% |
| App.tsx                    |         −0.18% | +0.01% |
| binder.ts                  |         −0.97% | −1.60% |
| kitchen-sink.tsx           |         −0.15% | −0.58% |

These OXC numbers do not measure SWC resolution or a complete SWC pipeline.

## Third stage on arm64 macOS, JSX and captured variables

The baseline here is the second-stage scope abstraction, immediately before adding shared JSX lowering. I copied that source and the same extended benchmark into a temporary checkout and built both versions with the workspace release profile. The new file contains 200 list components with two nested callbacks per component. Both synthetic files were rewritten without diagnostics. Fixture counts stayed at 2,194 inputs, 1,602 rewrites, 674 compile diagnostics and 670 lint diagnostics.

I reran the original four measurements after each change. Paired end-to-end medians are relative to the second-stage baseline.

| Intermediate build                                      | Fixture compile | Fixture lint | Rows compile | Rows lint |
| ------------------------------------------------------- | --------------: | -----------: | -----------: | --------: |
| Shared JSX                                              |          −1.11% |       −0.67% |       +3.08% |    +3.22% |
| JSX with preallocated props and direct reference tokens |          −1.53% |       −1.56% |       +1.90% |    +2.22% |
| Shared context and assignment lowering                  |          −0.74% |       −1.08% |       +1.45% |    +2.12% |

The first two comparisons used four process pairs, the third used five, all with eight measurements per pair. I then added the callback workload, shared nested function registration, and handled built-in tags directly. Dotted tag names use an iterative walk with two inline slots for short chains. A six-launch run before adding forward-capture support gave −2.14% and −1.62% on fixtures, −0.13% and −0.89% on rows, and −4.37% and −4.73% on callbacks for compile and lint respectively. Each stage was rebuilt with fat LTO. The numbers reflect the whole binary and include process variation.

The pinned OXC workspace used the same Criterion settings as the earlier rounds, saving the second-stage baseline as `scopes`. Criterion classified the small positive changes as within its noise threshold or statistically unchanged. The general linter benchmark measures all enabled rules together.

| File                       | React Compiler | Linter |
| -------------------------- | -------------: | -----: |
| RadixUIAdoptionSection.jsx |         +0.11% | +0.80% |
| react.development.js       |         +0.08% | −1.49% |
| App.tsx                    |         −0.85% | −1.24% |
| binder.ts                  |         +0.42% | −0.85% |
| kitchen-sink.tsx           |         −0.58% | −1.11% |

### Final end-to-end OXC comparison

The final build includes forward capture hoisting. I ran eight fresh process pairs, eight measured iterations per pair after warm-up. To reverse the initial launch order I passed the new executable first. The table reports medians in chronological build order and inverts the printed paired ratios to express changes relative to the scope baseline. Small differences between ratios of medians and paired changes are expected.

```sh
python3 tasks/frontends/compare.py /path/to/jsx-captures /path/to/scopes --runs 8 --pairs 8
```

| Total time         | Scope baseline | JSX and captures | Paired change |
| ------------------ | -------------: | ---------------: | ------------: |
| Fixtures, compile  |      192.74 ms |        190.24 ms |        −1.23% |
| Fixtures, lint     |      165.97 ms |        164.43 ms |        −1.16% |
| Rows, compile      |       15.13 ms |         14.98 ms |        −0.66% |
| Rows, lint         |       13.57 ms |         13.45 ms |        −0.44% |
| Callbacks, compile |       11.70 ms |         11.44 ms |        −2.97% |
| Callbacks, lint    |        9.87 ms |          9.55 ms |        −3.31% |

The final run showed no consistent OXC regression. The middle half of paired changes for both row measurements and for fixture compilation included zero. Treat these as local measurements. They do not establish a universal speedup or measure SWC throughput.

## Fourth stage on arm64 macOS, statements and control flow

I rebuilt the JSX and captures baseline and each candidate with the same release harness. The fourth workload contains 200 components with an early return, a counted loop, continue and break edges, an accumulator and conditional JSX. The harness includes parsing and semantic analysis in both modes, plus AST rewriting and printing in compile mode. It compares input, rewrite and diagnostic counts for every pair.

### Intermediate end-to-end OXC comparisons

Each step used four fresh process pairs with six measured iterations each. Entries show paired percentage changes for compile and lint relative to the JSX and captures baseline. Negative changes mean lower elapsed time.

| Step                                   |        Fixtures |            Rows |       Callbacks |    Control flow |
| -------------------------------------- | --------------: | --------------: | --------------: | --------------: |
| Branches and short-circuit expressions | +0.46% / +0.08% | −0.16% / −0.27% | +0.99% / +0.79% | +0.14% / +0.05% |
| Loops, jumps and switch                | −0.78% / −0.30% | +1.20% / +1.49% | +0.23% / −0.04% | +0.15% / −0.24% |

### Final end-to-end OXC comparison including try/catch

```sh
python3 tasks/frontends/compare.py /path/to/jsx-captures /path/to/control-flow --runs 8 --pairs 8
```

The first 64-pair build with try/catch showed a callback slowdown (+1.90% compile and +2.24% lint). Fixtures measured +0.45% and +0.36%, rows −0.77% and −0.82%, and control flow −0.37% and −0.47%. I then changed OXC's block hoisting pass to iterate bindings directly, keep up to four candidates inline and defer name and declaration lookups. The following measurements include that optimization. A separate attempt to reduce allocation during capture merging slowed callbacks by 7.18% and 8.23%, and fixtures by 2.28% and 2.56%. I reverted the capture merging experiment.

Each build ran in eight fresh processes, with two warm-up iterations and eight measured iterations per process. The table shows median total times and paired changes relative to the JSX and captures build. Ratios of medians can differ from medians of individual ratios.

| Workload              | JSX and captures | Control flow | Paired change | Middle 50% of changes |
| --------------------- | ---------------: | -----------: | ------------: | --------------------: |
| Fixtures, compile     |        190.57 ms |    189.81 ms |        −0.23% |      −1.80% to +1.02% |
| Fixtures, lint        |        164.45 ms |    163.84 ms |        −0.18% |      −1.42% to +0.19% |
| Rows, compile         |         14.97 ms |     14.94 ms |        −0.26% |      −1.49% to +0.83% |
| Rows, lint            |         13.48 ms |     13.42 ms |        −0.57% |      −1.38% to +0.33% |
| Callbacks, compile    |         11.35 ms |     11.50 ms |        +1.51% |      −0.54% to +3.32% |
| Callbacks, lint       |          9.51 ms |      9.70 ms |        +0.93% |      −0.52% to +3.38% |
| Control flow, compile |         19.45 ms |     19.44 ms |        −0.17% |      −1.26% to +0.69% |
| Control flow, lint    |         18.65 ms |     18.61 ms |        −0.16% |      −0.83% to +0.51% |

I rebuilt after reverting the capture experiment and verified that the benchmark executable was byte-identical. I repeated the 64 pairs with the arguments reversed. The following changes invert the printed ratios to keep the JSX and captures build as the baseline.

| Workload     | Compile |   Lint |
| ------------ | ------: | -----: |
| Fixtures     |  −0.30% | −0.57% |
| Rows         |  −0.01% | −0.34% |
| Callbacks    |  +1.42% | +1.18% |
| Control flow |  +0.13% | +0.04% |

The 2,194-file fixture suite was slightly faster in both runs, and the control-flow workload stayed within 0.2% of baseline. Callback compile and lint were slower in both runs, by about 0.15 ms and 0.1–0.2 ms respectively per file of 200 components. The middle half of paired changes included zero for all eight measurements in both runs. The repeated direction on callbacks warrants follow-up. These measurements cover the whole OXC binary and cannot isolate a cost attributable to static dispatch. SWC throughput and output generation remain unmeasured.

### Pinned OXC workspace

I ran the React Compiler and general linter benchmarks at OXC revision `d5b3bf5471` against the saved `jsx` baseline. Each test used 40 samples with a one-second warm-up and a three-second measurement target. Criterion flagged no regressions, classifying the increases as within its noise threshold or statistically unchanged.

| File                       | React Compiler | Linter |
| -------------------------- | -------------: | -----: |
| RadixUIAdoptionSection.jsx |         +0.16% | −2.00% |
| react.development.js       |         −0.28% | +1.77% |
| App.tsx                    |         −0.06% | −1.88% |
| binder.ts                  |         +0.01% | −0.75% |
| kitchen-sink.tsx           |         +0.52% | −1.26% |

## Fifth stage on arm64 macOS, destructuring and literals

I saved the compiler source immediately after the fourth stage as the control-flow baseline. The new workload exercises object parameters, a sparse array pattern with a rest binding, a default that reads another local, and nested literals. The same harness was built against each source tree. All 2,194 inputs had matching counts, with 1,602 file rewrites, 674 compile diagnostics and 670 lint diagnostics. All four generated files were rewritten without diagnostics.

### Intermediate OXC measurements

Each intermediate comparison used four fresh pairs of processes with six measured iterations per pair. Numbers are median paired changes in total compile and lint times against the control-flow baseline. Negative changes mean lower elapsed time.

| Step                                |        Fixtures |       Callbacks | Destructuring and literals |
| ----------------------------------- | --------------: | --------------: | -------------------------: |
| Literal construction                | +1.75% / +1.84% | +3.10% / +3.58% |            +2.64% / +2.08% |
| Shared binding patterns             | +0.77% / +1.56% | +3.01% / +2.66% |            +0.95% / +1.54% |
| Inline capture list, reverted       | +1.93% / +2.84% | +5.27% / +6.26% |            +2.18% / +2.40% |
| Skip unreachable return block       | +0.03% / −0.01% | −0.58% / +0.95% |            +2.91% / +2.96% |
| Reserve initial instructions        | −1.92% / −1.24% | −1.40% / −1.85% |            +1.50% / +2.40% |
| Inline first deferred pattern store | −0.57% / −0.81% | −1.21% / −1.57% |            −0.08% / −0.05% |

The builder used to complete a second block after an entry block ending in a return or throw, even when it contained only the synthetic return of `undefined`. That triggered a full graph traversal for simple callbacks. The builder now skips that block while retaining the instruction and its ID. Unreachable user statements still go through the existing checks for hoisted declarations. The instruction table and entry block start with capacity for eight instructions. Short patterns keep one deferred store inline. The separate capture-list experiment was slower and was reverted.

Adding a workload to the release binary changed the relative timings of the earlier builds. In a 24-pair check with the expanded harness the control-flow build itself measured 2.74% faster than the JSX build on callback compile and 4.57% faster on lint. To check the previously observed callback regression, I also rebuilt this stage with the original four-workload harness and compared it with the original JSX executable. Comparisons below always use matching harnesses.

### Final paired OXC results

Each comparison used eight fresh process pairs, two warm-up pairs per process and eight measured pairs per process. The table reports median elapsed time and the median of paired changes. The original harness compares against the JSX and captures build, and the expanded harness compares against the control-flow build. The middle half of the paired changes shows run-to-run variability.

```sh
python3 tasks/frontends/compare.py /path/to/jsx /path/to/current-original-harness --runs 8 --pairs 8
python3 tasks/frontends/compare.py /path/to/control-flow /path/to/current --runs 8 --pairs 8
```

| Original harness, JSX baseline |  Baseline |   Current | Paired change |       Middle 50% |
| ------------------------------ | --------: | --------: | ------------: | ---------------: |
| Fixtures, compile              | 189.56 ms | 190.21 ms |        +0.08% | −0.91% to +1.64% |
| Fixtures, lint                 | 163.79 ms | 164.88 ms |        +0.47% | −0.50% to +1.09% |
| Rows, compile                  |  14.95 ms |  15.19 ms |        +1.70% | +0.62% to +2.24% |
| Rows, lint                     |  13.47 ms |  13.69 ms |        +1.55% | +0.33% to +2.29% |
| Callbacks, compile             |  11.35 ms |  11.40 ms |        +0.00% | −1.28% to +1.67% |
| Callbacks, lint                |   9.55 ms |   9.54 ms |        −0.52% | −1.85% to +1.36% |
| Control flow, compile          |  19.46 ms |  19.72 ms |        +1.28% | +0.22% to +2.29% |
| Control flow, lint             |  18.71 ms |  18.93 ms |        +1.33% | +0.36% to +2.42% |

| Expanded harness, control-flow baseline |  Baseline |   Current | Paired change |       Middle 50% |
| --------------------------------------- | --------: | --------: | ------------: | ---------------: |
| Fixtures, compile                       | 188.93 ms | 185.77 ms |        −1.78% | −2.85% to −0.15% |
| Fixtures, lint                          | 163.04 ms | 160.64 ms |        −1.48% | −2.03% to −0.98% |
| Rows, compile                           |  14.97 ms |  15.11 ms |        +0.87% | −0.41% to +1.81% |
| Rows, lint                              |  13.42 ms |  13.62 ms |        +1.54% | +0.05% to +2.01% |
| Callbacks, compile                      |  11.41 ms |  11.15 ms |        −2.21% | −2.89% to −1.40% |
| Callbacks, lint                         |   9.52 ms |   9.28 ms |        −2.74% | −3.48% to −1.83% |
| Control flow, compile                   |  19.52 ms |  19.72 ms |        +0.82% | −0.23% to +1.65% |
| Control flow, lint                      |  18.74 ms |  18.87 ms |        +0.62% | −0.04% to +1.35% |
| Destructuring and literals, compile     |  11.19 ms |  11.12 ms |        −0.56% | −1.62% to +0.24% |
| Destructuring and literals, lint        |  10.21 ms |  10.14 ms |        −0.72% | −1.43% to +0.21% |

The earlier callback regression did not reproduce in this build with the original harness. Against the more recent control-flow build, both the aggregate fixture suite and callbacks improved. Rows and loops remained slightly slower on both harnesses. The measurements include changes in code layout and allocation behavior and do not isolate the cost of generic dispatch.

A subsequent experiment reused the block map's index during unreachable-code cleanup. Against the control-flow build it improved row and loop compile times by 1.58% and 1.13%, but the new destructuring workload rose 1.23% for compile and 1.69% for lint. The original harness showed callback increases of 5.12% and 5.44% against the JSX build. I reverted that experiment. All measurements above and the Criterion results below use the retained version.

### Pinned OXC workspace

Criterion compared the same OXC revision `d5b3bf5471` with the control-flow baseline saved as `flow`. I used the earlier settings of 40 samples, a one-second warm-up and a three-second measurement target. Criterion reported improvements for the first two React Compiler benchmarks and classified the other changes as within the noise threshold or statistically unchanged. The general linter runs all enabled rules.

| File                       | React Compiler | Linter |
| -------------------------- | -------------: | -----: |
| RadixUIAdoptionSection.jsx |         −6.18% | +0.41% |
| react.development.js       |         −5.73% | −0.83% |
| App.tsx                    |         +0.62% | +0.83% |
| binder.ts                  |         −0.61% | +1.05% |
| kitchen-sink.tsx           |         −0.38% | +0.76% |

## Sixth stage on arm64 macOS, member writes, functions and modules

The comparison now selects all supported top-level roots independently with each parser. The first scan found eleven functions with missing declaration spans on hoisted bindings and one mismatch when a function contained a local with the same name. The SWC visitor now records declaration positions and the two frontends share the scope walk that accounts for HIR renaming. The final scan covered 607 more compiler fixture modules than the fifth stage. All 1,359 matched before and after SSA and type inference. This comparison does not exercise SWC printing or execution.

### Intermediate OXC measurements

These are median paired changes against the fifth-stage binary with identical inputs. Each row used four alternating process pairs and six measured iterations per pair. Each cell lists compile then lint. Negative values mean faster.

| Change                                                          |    All fixtures |        JSX rows |       Callbacks |    Control flow |   Destructuring |
| --------------------------------------------------------------- | --------------: | --------------: | --------------: | --------------: | --------------: |
| Use dense block positions in reverse postorder                  | −1.00% / −0.69% | −2.99% / −3.84% | +0.64% / +2.51% | −2.15% / −2.95% | −0.75% / −1.22% |
| Add shared member writes                                        | +1.70% / +1.17% | −1.82% / −3.21% | +1.84% / +2.13% | −1.87% / −2.86% | +2.15% / +3.15% |
| Combine unreachable-target cleanup and share declaration stores | −0.55% / −0.53% | −1.10% / −1.75% | −0.59% / −0.89% | −2.40% / −2.55% | +0.05% / +0.34% |

The final compiler reuses the block map's index, retains completion order for unreachable declarations and moves reachable blocks during reordering in later optimization passes. Predecessor traversal uses the first incoming edge to detect a newly visited block, with special handling for the entry. It preserves DFS insertion order for phi operands. These optimizations apply to both frontends.

With those changes, the first 64 pairs showed faster JSX and control flow than the fifth stage (−3.94% / −4.07% and −4.16% / −4.20%). The original harness still put callbacks 1.90% / 1.60% above the earlier JSX baseline. The final version keeps up to eight instruction IDs inline while building each block, spilling to a vector for longer blocks. This trades a slightly larger block under construction for fewer small heap allocations.

### Paired end-to-end comparisons

The first two comparisons use 64 measured pairs across eight fresh process pairs. The third compares the complete series against an unmodified checkout at `74c7405` with the current benchmark harness, using 32 measured pairs across four fresh process pairs. All runs alternate launch and sample order. The middle 50% describes the distribution of paired changes. The harness checks file, rewrite and diagnostic counts on every sample. The full suite included 2,194 inputs, 1,602 rewrites, 674 compile diagnostics and 670 lint diagnostics. The original four-workload build allows a direct comparison with the earlier JSX build. Adding a workload changes the linked release binary, so comparisons stay within a harness.

| Fifth-stage baseline                |  Baseline |   Current | Paired change |       Middle 50% |
| ----------------------------------- | --------: | --------: | ------------: | ---------------: |
| Fixtures, compile                   | 186.48 ms | 183.40 ms |        −1.58% | −2.78% to +0.04% |
| Fixtures, lint                      | 160.87 ms | 158.00 ms |        −1.80% | −2.24% to −1.41% |
| JSX rows, compile                   |  15.24 ms |  14.55 ms |        −4.39% | −5.03% to −3.35% |
| JSX rows, lint                      |  13.74 ms |  13.08 ms |        −4.72% | −5.58% to −4.02% |
| Callbacks, compile                  |  11.22 ms |  11.32 ms |        +0.80% | −0.68% to +1.98% |
| Callbacks, lint                     |   9.34 ms |   9.49 ms |        +1.61% | −0.29% to +2.49% |
| Control flow, compile               |  19.84 ms |  18.96 ms |        −4.17% | −4.85% to −3.58% |
| Control flow, lint                  |  19.01 ms |  18.17 ms |        −4.66% | −5.22% to −3.47% |
| Destructuring and literals, compile |  11.18 ms |  10.87 ms |        −2.61% | −3.26% to −1.70% |
| Destructuring and literals, lint    |  10.21 ms |   9.94 ms |        −2.49% | −3.62% to −1.81% |

| Earlier JSX baseline  |  Baseline |   Current | Paired change |       Middle 50% |
| --------------------- | --------: | --------: | ------------: | ---------------: |
| Fixtures, compile     | 189.32 ms | 185.11 ms |        −2.22% | −3.38% to −0.50% |
| Fixtures, lint        | 163.48 ms | 159.45 ms |        −2.37% | −3.05% to −1.55% |
| JSX rows, compile     |  15.01 ms |  14.84 ms |        −1.20% | −1.91% to −0.50% |
| JSX rows, lint        |  13.50 ms |  13.30 ms |        −1.51% | −2.08% to −0.46% |
| Callbacks, compile    |  11.41 ms |  11.13 ms |        −2.62% | −3.51% to −1.37% |
| Callbacks, lint       |   9.56 ms |   9.26 ms |        −3.18% | −4.28% to −2.25% |
| Control flow, compile |  19.51 ms |  19.17 ms |        −1.71% | −2.48% to −1.08% |
| Control flow, lint    |  18.72 ms |  18.36 ms |        −1.92% | −2.59% to −1.25% |

| Unmodified 74c7405                  |  Baseline |   Current | Paired change |       Middle 50% |
| ----------------------------------- | --------: | --------: | ------------: | ---------------: |
| Fixtures, compile                   | 189.29 ms | 183.93 ms |        −2.22% | −4.29% to −1.37% |
| Fixtures, lint                      | 163.17 ms | 158.02 ms |        −3.40% | −3.61% to −2.73% |
| JSX rows, compile                   |  15.38 ms |  14.53 ms |        −4.89% | −6.10% to −4.36% |
| JSX rows, lint                      |  13.80 ms |  13.02 ms |        −5.14% | −5.79% to −4.65% |
| Callbacks, compile                  |  11.40 ms |  11.39 ms |        −0.22% | −2.32% to +0.40% |
| Callbacks, lint                     |   9.57 ms |   9.52 ms |        −1.01% | −2.53% to +0.40% |
| Control flow, compile               |  19.75 ms |  18.85 ms |        −4.52% | −5.04% to −3.99% |
| Control flow, lint                  |  18.97 ms |  18.11 ms |        −4.39% | −4.82% to −3.93% |
| Destructuring and literals, compile |  11.50 ms |  10.87 ms |        −4.99% | −6.54% to −4.46% |
| Destructuring and literals, lint    |  10.50 ms |   9.90 ms |        −5.53% | −6.37% to −4.49% |

The JSX and control-flow regressions from the previous comparison did not reproduce on either harness. Callback timing still depends on the baseline. The five-workload comparison against the fifth stage measured +0.80% for compile and +1.61% for lint, with the middle half crossing zero in each case. With the same harness against unmodified OXC, callback medians were −0.22% and −1.01%. On the older four-workload harness against the JSX build they were −2.62% and −3.18%. These measurements include the CFG optimizations and changes to release code layout. They cannot establish the isolated cost of generic dispatch.

### Pinned OXC workspace

OXC revision `d5b3bf5471` used the same 40 samples, one-second warm-up, three-second measurement target and saved fifth-stage baseline for each comparison. These samples are sequential, making them more sensitive to changes in system load than the alternating runs above. The linter benchmark includes all enabled rules.

| File                       | React Compiler | Linter |
| -------------------------- | -------------: | -----: |
| RadixUIAdoptionSection.jsx |         +0.01% | −1.15% |
| react.development.js       |         −8.40% | −0.04% |
| App.tsx                    |         +0.77% | +1.16% |
| binder.ts                  |         +0.40% | −0.47% |
| kitchen-sink.tsx           |         −0.94% | −0.37% |

Criterion classified the React Compiler run on `react.development.js` as improved. The other nine results were statistically unchanged or within its noise threshold. The table uses the final build with inline instruction IDs. The preceding build's first run reported a 17.69% increase on `kitchen-sink.tsx`, which changed to a 0.52% decrease on a repeat with the same binaries. The final run measured a 0.94% decrease. This variability is one reason to use alternating pairs for the end-to-end comparison.

## Seventh stage on arm64 macOS, TypeScript and expressions

The baseline is the preceding member-write and module implementation with the same expanded harness. Each build used release mode, fat LTO and one codegen unit. The production timings exclude the experimental feature. File, rewrite and diagnostic counts agreed for every pair. The full fixture batch had 2,194 inputs, 1,602 rewrites and 674 compile and 670 lint diagnostics. Its 312 TS and TSX inputs had 263 rewrites and 46 diagnostics in both modes. The generated TSX file had 200 components, one rewritten file and no diagnostics.

Short runs of 24 pairs each measured the steps along the way. Sharing templates, sequences and constructors changed whole-corpus compile and lint time by +0.35% and −0.32%. After adding assertions the changes were −0.63% and −0.06%. After enum preservation they were −1.48% and −1.10%. These shorter runs are useful for spotting large changes.

### End-to-end OXC

Each column of changes below uses 64 paired samples across eight fresh process pairs. The first build put diagnostic dispatch in a shared cold helper. The second tried forced inlining for that dispatch and an inline hint on the shared mutable-parameter check. Both increased time on several workloads. The final build keeps OXC’s existing dispatch and implements those decisions inside the opt-in bridge for SWC. All three use the same baseline. Times and middle 50% intervals refer to the final comparison. Changes are medians of the paired ratios, so they can differ from the ratios of the two time columns. Negative values mean faster.

| Batch                               |  Baseline |     Final | Cold helper | Inline | Final change |       Middle 50% |
| ----------------------------------- | --------: | --------: | ----------: | -----: | -----------: | ---------------: |
| Fixtures, compile                   | 185.15 ms | 183.43 ms |      +0.90% | +1.59% |       −0.94% | −2.03% to +0.60% |
| Fixtures, lint                      | 158.83 ms | 157.53 ms |      +0.31% | +1.90% |       −0.68% | −1.17% to +0.08% |
| JSX rows, compile                   |  14.75 ms |  14.55 ms |      −0.49% | +0.73% |       −1.42% | −2.36% to −0.56% |
| JSX rows, lint                      |  13.15 ms |  12.95 ms |      −0.85% | +0.59% |       −1.47% | −2.39% to −0.20% |
| Callbacks, compile                  |  11.07 ms |  11.07 ms |      +1.50% | +2.86% |       −0.03% | −0.70% to +0.48% |
| Callbacks, lint                     |   9.19 ms |   9.20 ms |      +2.63% | +3.55% |       +0.05% | −1.00% to +0.77% |
| Control flow, compile               |  19.31 ms |  19.20 ms |      −2.67% | +0.05% |       −0.64% | −1.29% to +0.17% |
| Control flow, lint                  |  18.43 ms |  18.29 ms |      −3.04% | −0.55% |       −0.48% | −1.47% to +0.36% |
| Destructuring and literals, compile |  11.05 ms |  10.87 ms |      +2.30% | +2.73% |       −1.32% | −2.56% to −0.38% |
| Destructuring and literals, lint    |  10.02 ms |   9.89 ms |      +2.28% | +2.53% |       −1.77% | −3.13% to −0.02% |
| TS and TSX fixtures, compile        |  21.38 ms |  21.24 ms |      +0.40% | +2.11% |       −0.62% | −1.25% to +0.37% |
| TS and TSX fixtures, lint           |  19.31 ms |  19.23 ms |      +0.67% | +2.21% |       −0.32% | −1.13% to +0.38% |
| Typed JSX, compile                  |   7.90 ms |   7.89 ms |      +1.89% | +3.82% |       −0.51% | −1.13% to +0.31% |
| Typed JSX, lint                     |   6.95 ms |   6.95 ms |      +2.38% | +3.74% |       −0.42% | −1.03% to +0.53% |

### Pinned OXC workspace

The three builds used OXC revision `d5b3bf5471` with the same sixth-stage Criterion baseline, 40 samples, one second of warm-up and three seconds of target measurement time per input. These timings are sequential. The linter includes other enabled rules.

| File                       | Cold, compiler | Inline, compiler | Final, compiler | Cold, linter | Inline, linter | Final, linter |
| -------------------------- | -------------: | ---------------: | --------------: | -----------: | -------------: | ------------: |
| RadixUIAdoptionSection.jsx |         −0.58% |           −0.24% |          −0.11% |       +0.85% |         +0.78% |        +2.56% |
| react.development.js       |         −1.12% |           −0.22% |          −1.27% |       −0.45% |         −1.55% |        −2.33% |
| App.tsx                    |         +1.81% |           +2.07% |          +0.56% |       −0.72% |         +0.71% |        −0.17% |
| binder.ts                  |         +0.70% |           +0.42% |          −0.23% |       +0.09% |         +0.19% |        −0.36% |
| kitchen-sink.tsx           |         +1.84% |           +0.90% |          +0.97% |       −1.75% |         −2.77% |        −1.97% |

The shared cold helper regressed `kitchen-sink.tsx` and the inline build regressed `App.tsx`. A 100-sample repeat of the inline build on `App.tsx` measured +3.10%. Criterion classified all five compiler comparisons in the final build as unchanged or within its noise threshold. It flagged the full linter on `RadixUIAdoptionSection.jsx` at +2.56%. A longer repeat with the same binary, 100 samples, two seconds of warm-up and a ten-second target measured +0.95%, within its noise threshold.

Keeping OXC’s native diagnostic dispatch produced the best overall paired results here. The middle half of the full-corpus and TS-only paired changes includes zero in both modes. These timings are consistent with little end-to-end impact on this machine. They cannot establish a zero cost for every input or separate code layout effects from the work done by the shared lowering functions.

## Eighth stage on arm64 macOS, fbt, statements and patterns

The baseline is the seventh-stage release build with the same seven workloads. In that run the SWC-specific statement, binding and comparison code lived behind the experimental feature or in the standalone workspace. The shared fbt validation uses an explicit worklist and preserves duplicate-label order. The first implementation distinguished JSX spread children with an extra variant. In 24 alternating pairs, whole-corpus compile and lint changed by +0.76% and +0.71%. Typed JSX changed by +2.33% and +2.35%.

The final build specializes the child iterator so the validation pass skips spreads and ordinary JSX lowering still sees expressions. The fbt-only prepass is marked cold. A second 24-pair comparison measured −0.23% and +0.31% on the whole corpus and +0.53% and +0.09% on typed JSX. Code layout can also affect these results.

### End-to-end OXC

The table uses 64 pairs across eight fresh process pairs with the experimental feature off. The baseline and candidate produced the same file, rewrite and diagnostic counts in every pair. The 2,194-file batch includes the compiler’s existing fbt fixtures. The runner’s new focused cases are separate from these timings.

| Batch                               |  Baseline |   Current | Paired change |       Middle 50% |
| ----------------------------------- | --------: | --------: | ------------: | ---------------: |
| Fixtures, compile                   | 184.73 ms | 185.97 ms |        +0.33% | −1.46% to +2.09% |
| Fixtures, lint                      | 159.21 ms | 159.15 ms |        +0.33% | −0.48% to +1.25% |
| JSX rows, compile                   |  14.78 ms |  14.66 ms |        −0.34% | −1.75% to +2.44% |
| JSX rows, lint                      |  13.12 ms |  13.04 ms |        +0.38% | −1.64% to +2.69% |
| Callbacks, compile                  |  11.07 ms |  11.13 ms |        +0.60% | −0.52% to +2.09% |
| Callbacks, lint                     |   9.23 ms |   9.24 ms |        +0.15% | −1.06% to +1.81% |
| Control flow, compile               |  19.28 ms |  18.99 ms |        −1.55% | −2.74% to −0.62% |
| Control flow, lint                  |  18.39 ms |  18.08 ms |        −1.64% | −2.56% to −0.57% |
| Destructuring and literals, compile |  10.87 ms |  10.95 ms |        +0.48% | −0.77% to +3.97% |
| Destructuring and literals, lint    |   9.91 ms |   9.91 ms |        +0.04% | −1.46% to +7.51% |
| TS and TSX fixtures, compile        |  21.47 ms |  21.44 ms |        +0.25% | −0.54% to +1.12% |
| TS and TSX fixtures, lint           |  19.36 ms |  19.42 ms |        +0.43% | −0.63% to +1.34% |
| Typed JSX, compile                  |   7.91 ms |   7.92 ms |        −0.36% | −1.44% to +2.69% |
| Typed JSX, lint                     |   6.96 ms |   6.96 ms |        −0.02% | −1.06% to +4.26% |

### Pinned OXC workspace

OXC revision `d5b3bf5471` used a seventh-stage Criterion baseline, 40 samples, one second of warm-up and three seconds of target measurement time. The compiler benchmark includes semantic analysis and applying rewrites. The linter runs other enabled rules too.

| File                       | React Compiler | Linter |
| -------------------------- | -------------: | -----: |
| RadixUIAdoptionSection.jsx |         +0.62% | −1.55% |
| react.development.js       |         +0.03% | −0.47% |
| App.tsx                    |         +1.72% | −2.14% |
| binder.ts                  |         −0.43% | −1.79% |
| kitchen-sink.tsx           |         −0.33% | −0.76% |

Criterion flagged `App.tsx` at +1.72%. A repeat of that compiler case with the same binary, two seconds of warm-up, 100 samples and a ten-second target measured −0.01% (−0.22% to +0.22%). The initial slowdown did not reproduce.

### Dedicated fbt workloads

After the full comparison, the harness gained a separate `--fbt` mode. Build both revisions with this version of the example and run the following command.

```sh
python3 tasks/frontends/compare.py "$base/target/release/examples/bench_frontend" target/release/examples/bench_frontend --fbt --pairs 16 --runs 8
```

These 128 alternating pairs compare the same two compiler revisions. The 42 fixtures produced 33 rewrites, 11 compile diagnostics and 12 lint diagnostics in both builds. The generated file contains 200 functions with fbt text, a parameter and a nested plural. Both builds rewrote it without diagnostics.

| Batch                  | Baseline | Current | Paired change |         Middle 50% |
| ---------------------- | -------: | ------: | ------------: | -----------------: |
| fbt fixtures, compile  |  2.52 ms | 2.53 ms |        −0.60% | −10.72% to +13.99% |
| fbt fixtures, lint     |  2.06 ms | 2.07 ms |        +0.38% |   −2.76% to +4.27% |
| Generated fbt, compile |  6.47 ms | 6.50 ms |        +0.41% |   −1.59% to +2.04% |
| Generated fbt, lint    |  5.82 ms | 5.84 ms |        +0.44% |   −1.08% to +1.99% |

All four paired intervals cross zero. The short fixture batches are particularly noisy. These runs do not establish a precise per-tag cost.

## Crate split

The baseline includes the fbt, statement and pattern work above. The candidate
moves generic lowering and the function pipeline into `react_compiler_core`.
The OXC entry point passes the lowered HIR by value and supplies a
statically dispatched emitter. The SWC library accepts a resolved program and
calls back with each root's HIR and environment. The comparison harness owns
the snapshot formatting and downstream checks.

The debug and release runners agreed on all selected roots, diagnostics and
bailouts, including the 7,872 additional expression checks. The comparison
stops after SSA and type inference. Run it with
`cargo run --locked -p compiler-frontends --bin hir`.

### OXC end-to-end timings

Both release builds used the same harness, fat LTO and one codegen unit.
The table shows the median paired change in total time, including parsing.
Positive numbers mean the split build took longer. Each row uses 64 alternating
pairs across eight fresh process pairs, or 128 pairs for fbt. File, rewrite
and diagnostic counts agreed in every pair.

| Workload                   | Compile |   Lint |
| -------------------------- | ------: | -----: |
| All fixtures               |  -0.20% | -0.40% |
| JSX rows                   |  +0.52% | +0.85% |
| Callbacks                  |  -0.06% | -0.04% |
| Control flow               |  -0.34% | -0.53% |
| Destructuring and literals |  -2.15% | -2.15% |
| TypeScript fixtures        |  -0.46% | -0.41% |
| Typed JSX                  |  +0.30% | +0.60% |
| fbt fixtures               |  -2.29% | -1.68% |
| Generated fbt              |  -0.26% | +0.35% |

The middle 50% of paired changes included zero on every workload. For the
full fixture suite that range was −1.76% to +1.74% for compile and −1.33%
to +0.62% for lint.

The intermediate build with inline hints on temporary lowering measured
+1.89% on callback compilation relative to the pre-split baseline.
A version borrowing the lowered HIR in place and combining the
entry point and pass invocation measured +5.00% on callback compilation and
+5.62% on callback lint. Restoring the separate entry point brought those figures
to +3.68% and +4.34%. The final build also inserts captures directly into
the inherited context, sorting a copy of the references only when the visitor
encounters them out of source order. These measurements compare whole builds
and cannot isolate the cost of passing an individual argument.

### Pinned OXC workspace

The mirror used the two shared paths, the pinned OXC revision and the same
40-sample Criterion settings as the preceding stage. Positive percentages
indicate longer runtimes. The table reports mean changes.

| Input                        | Compiler | Linter |
| ---------------------------- | -------: | -----: |
| `RadixUIAdoptionSection.jsx` |   -1.25% | -1.08% |
| `react.development.js`       |   +3.50% | -1.34% |
| `App.tsx`                    |   +0.34% | -1.84% |
| `binder.ts`                  |   +0.07% | -0.92% |
| `kitchen-sink.tsx`           |   -0.10% | +0.55% |

Criterion flagged one regression on `react.development.js`, with seven high
outliers among 40 samples. I repeated that case using the same two binaries
in eight fresh process pairs, alternating which ran first. Each launch used
30 samples, a 0.5-second warm-up and a 1.2-second measurement target. The
median paired change was −0.30% using sample medians and −0.35% using sample
means. Seven pairs had a lower sample median for the split build. The original
slowdown did not reproduce consistently.

## Shared reactive code generation

The baseline is `0b964a2`, immediately after the crate split. Both builds
use the same OXC release harness with fat LTO and one codegen unit. Compile
timings include parsing, semantic analysis, compilation, applying edits and
printing. Lint runs with emission disabled. SWC is absent from both binaries.

The candidate specializes reactive block traversal and memoization for each
backend. It sorts indices into borrowed dependency paths, emits sequence
instructions directly and saves the temporary table once per computation block.
Preparing reactive control flow uses inline bit sets for
block membership and inline storage for short scheduling lists.

The table reports the median paired change and the middle 50% of paired
changes. Positive numbers indicate slower runs. Each row uses 64 alternating
pairs across eight fresh process pairs, or 128 pairs for fbt. File, rewrite
and diagnostic counts agreed in every pair.

| Workload                   | Compile | Compile middle 50% |   Lint |  Lint middle 50% |
| -------------------------- | ------: | -----------------: | -----: | ---------------: |
| All fixtures               |  -0.97% |   -2.52% to -0.18% | +1.65% | +0.88% to +2.57% |
| JSX rows                   |  -0.88% |   -2.84% to +0.79% | +1.34% | -1.25% to +2.38% |
| Callbacks                  |  -1.12% |   -1.85% to +0.46% | +1.49% | -0.25% to +3.00% |
| Control flow               |  +0.91% |   -0.23% to +1.84% | +1.03% | -0.02% to +2.27% |
| Destructuring and literals |  +0.51% |   -2.77% to +2.10% | +1.72% | -1.75% to +3.15% |
| TypeScript fixtures        |  +0.92% |   -0.23% to +1.76% | +2.21% | +0.77% to +3.02% |
| Typed JSX                  |  -1.63% |   -2.44% to -0.80% | -0.90% | -1.48% to +0.17% |
| fbt fixtures               |  -2.19% | -10.24% to +14.20% | +0.33% | -2.80% to +4.88% |
| Generated fbt              |  -0.69% |   -2.40% to +1.11% | -0.26% | -1.76% to +1.45% |

### Pinned OXC workspace

Criterion compared both builds in the OXC workspace at `d5b3bf5471`, with
40 samples, a one-second warm-up and a three-second measurement target.
These are sequential runs against a saved baseline. The linter measurements
include other rules.

| File                         | React Compiler | Linter |
| ---------------------------- | -------------: | -----: |
| `RadixUIAdoptionSection.jsx` |         -1.19% | +0.80% |
| `react.development.js`       |         +2.78% | -0.03% |
| `App.tsx`                    |         +0.07% | -1.02% |
| `binder.ts`                  |         +1.77% | -0.17% |
| `kitchen-sink.tsx`           |         -0.56% | -0.68% |

To check the two largest increases, I rebuilt the checkpoint and alternated
the two executables across eight fresh process pairs. Each launch used 30
samples, a 0.5-second warm-up and a 1.2-second measurement target.

| File                   | Paired change in sample medians | Paired change in sample means |
| ---------------------- | ------------------------------: | ----------------------------: |
| `react.development.js` |                          -0.02% |                        -0.05% |
| `binder.ts`            |                          +0.23% |                        +0.20% |

### Lint in isolation

The main harness runs lint immediately after compiling each batch. I also
built both revisions with the compile calls removed from `bench_frontend`
and ran the same lint inputs across eight fresh process pairs with eight
measured pairs each. Diagnostic counts matched.

| Workload                   | Lint only |       Middle 50% |
| -------------------------- | --------: | ---------------: |
| All fixtures               |    -0.04% | -1.53% to +1.47% |
| JSX rows                   |    -1.26% | -2.35% to -0.34% |
| Callbacks                  |    -0.74% | -2.10% to +0.61% |
| Control flow               |    -0.84% | -1.57% to -0.07% |
| Destructuring and literals |    -3.26% | -4.81% to -1.79% |
| TypeScript fixtures        |    +0.38% | -0.84% to +1.62% |
| Typed JSX                  |    +0.75% | -1.31% to +2.27% |

The full-fixture lint slowdown in the combined harness did not reproduce in
isolation. These results describe whole binaries and do not isolate the cost
of dispatch. The output comparison measures correctness. It does not measure
SWC throughput or the cost of re-resolving the rewritten module.
