//! Run both adapters on the same fixture inputs. OXC owns the golden files.
use crate::fixture::parse_pragma;
use cow_utils::CowUtils;
use oxc_diagnostics::Diagnostics;
use oxc_span::SourceType;
use react_compiler_core::{diagnostics::LintResult, options::PluginOptions};
use std::{
    fs,
    path::{Path, PathBuf},
};

pub fn root() -> &'static Path {
    static ROOT: std::sync::LazyLock<PathBuf> = std::sync::LazyLock::new(|| {
        Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap().join("oxc_react_compiler/fixtures")
    });
    &ROOT
}

/// Recursive lowering and semantic analysis can exceed libtest's default stack.
pub fn on_large_stack(run: impl FnOnce() + Send + 'static) {
    std::thread::Builder::new()
        .stack_size(16 * 1024 * 1024)
        .spawn(run)
        .unwrap()
        .join()
        .unwrap_or_else(|e| std::panic::resume_unwind(e));
}

pub fn for_each_fixture(run: impl Fn(&Path, &str, SourceType, PluginOptions) + Send + 'static) {
    on_large_stack(move || {
        let fixtures = root();
        insta::glob!(fixtures, "**/*.{js,cjs,mjs,ts,cts,mts,jsx,tsx}", |path| {
            let source = fs::read_to_string(path).unwrap();
            let source = source.cow_replace("\r\n", "\n");
            let source = source.cow_replace('\r', "\n");
            let (ty, options) = parse_pragma(&source);
            run(path, &source, ty, options);
        });
    });
}

pub fn snapshot_name(path: &Path) -> String {
    path.strip_prefix(root())
        .unwrap()
        .with_extension("")
        .iter()
        .map(|part| part.to_str().unwrap())
        .collect::<Vec<_>>()
        .join("__")
}

/// The differential suite reads the reviewed baseline without creating or updating snapshots.
pub fn check_reference(path: &Path, actual: &str) {
    let file = root()
        .parent()
        .unwrap()
        .join("tests/snapshots")
        .join(format!("{}.snap", snapshot_name(path)));
    let saved =
        insta::Snapshot::from_file(&file).unwrap_or_else(|e| panic!("{}: {e}", file.display()));
    assert_eq!(
        saved.as_text().unwrap().to_string(),
        actual.trim_end_matches('\n'),
        "{}",
        path.display()
    );
}

pub fn render(
    parse_errors: &Diagnostics,
    diagnostics: &Diagnostics,
    fatal: bool,
    lint_result: &LintResult,
    changed: bool,
    lint_mode: bool,
    code: &str,
) -> String {
    let mut out = String::new();
    push_diagnostics(&mut out, "Parse errors", parse_errors.as_slice());
    push_diagnostics(&mut out, "Diagnostics", diagnostics.as_slice());
    // Mirror the upstream `snap` runner, which always re-emits the program as
    // `## Code` unless a hard error turns the output into `## Error`. So when the
    // compiler cleanly declines to change anything (e.g. `@expectNothingCompiled`,
    // or a file with no React-like functions), or when a lint-mode run reports
    // findings without rewriting the program, echo the reprinted source rather than
    // the `No changes.` marker. The marker is kept only when a non-lint run is
    // fatal (a parse failure or an escalated compile diagnostic), where upstream
    // emits no code — and echoing a parse-recovered AST would be misleading.
    let clean = parse_errors.is_empty() && !fatal;
    if changed || clean || lint_mode {
        out.push_str(code);
    } else {
        out.push_str("No changes.");
    }

    // Cross-check the read-only `lint` entry point against `compile`. Both funnel
    // through the same pipeline, so their diagnostics are identical for almost
    // every fixture. They diverge only where the pipeline gates a validation on lint
    // output mode: `@validateNoSetStateInEffects` / `@validateNoJSXInTryStatements` /
    // `@validateStaticComponents` / `@validateNoDerivedComputationsInEffectsExp` fixtures
    // gain lint-only findings, while `@enableEmitHookGuards` conversely errors only when
    // emitting. Surface any divergence in the snapshot so it stays reviewed rather than
    // drifting silently.
    let transform_body = diagnostics_body(diagnostics.as_slice());
    // `lint` wraps each compiler diagnostic with its category for routing. Compare
    // only the wrapped diagnostic so lint and transform modes remain byte-identical.
    let lint_diagnostics = lint_result
        .diagnostics
        .iter()
        .map(|diagnostic| diagnostic.diagnostic.clone())
        .collect::<Vec<_>>();
    let lint_body = diagnostics_body(&lint_diagnostics);
    // A fatal compile may originate from codegen, which lint intentionally does not
    // run, and may replace diagnostics accumulated by earlier passes. A rewrite
    // bailout can preserve the source while lint continues to report errors;
    // under all_errors, those additional lint diagnostics can also be fatal.
    if !fatal && lint_body != transform_body {
        out.push_str("\n\nLint-mode diagnostics (differ from transform):\n\n");
        out.push_str(if lint_body.is_empty() { "(none)\n" } else { &lint_body });
    }
    if !fatal && lint_result.fatal {
        assert_ne!(lint_body, transform_body, "fatality differs without additional diagnostics");
        out.push_str("\nLint mode is fatal.\n");
    }
    out
}

/// Append a `"{label}:\n\n{diag}\n…\n"` section, or nothing when there are none.
fn push_diagnostics(out: &mut String, label: &str, diagnostics: &[impl std::fmt::Debug]) {
    let body = diagnostics_body(diagnostics);
    if body.is_empty() {
        return;
    }
    out.push_str(label);
    out.push_str(":\n\n");
    out.push_str(&body);
    out.push('\n');
}

/// Render diagnostics as one `{diag:?}` line each, or `""` when there are none.
fn diagnostics_body(diagnostics: &[impl std::fmt::Debug]) -> String {
    let mut body = String::new();
    for diagnostic in diagnostics {
        body.push_str(&format!("{diagnostic:?}\n"));
    }
    body
}

pub fn module_files(dir: &Path, ts: bool) -> Vec<PathBuf> {
    fn files(dir: &Path, paths: &mut Vec<PathBuf>, ts: bool) {
        for entry in fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                files(&path, paths, ts);
            } else if matches!(
                (ts, path.extension().and_then(|ext| ext.to_str())),
                (false, Some("js" | "jsx" | "mjs" | "cjs"))
                    | (true, Some("ts" | "tsx" | "mts" | "cts"))
            ) {
                paths.push(path);
            }
        }
    }
    let mut paths = Vec::new();
    files(dir, &mut paths, ts);
    paths.sort();
    paths
}

/// Portable paths for matching expected outcomes, including nested fixtures.
pub fn fixture_name(path: &Path) -> String {
    path.strip_prefix(root())
        .unwrap()
        .iter()
        .map(|s| s.to_str().unwrap())
        .collect::<Vec<_>>()
        .join("/")
}
