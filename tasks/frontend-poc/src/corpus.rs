//! Collect short standalone expressions from real compiler inputs outside
//! the timed region. Keep duplicates to preserve the observed distribution.
use std::{fs, path::Path};

use oxc_allocator::Allocator;
use oxc_ast::ast::Expression;
use oxc_parser::Source;
use oxc_span::SourceType;
use oxc_syntax::operator::BinaryOperator::*;

use crate::lower::{Key, Syntax, View};

fn supported(expr: &Expression<'_>) -> bool {
    match expr.view() {
        View::Name(_) | View::Number(_) => true,
        View::Binary(l, Addition | Subtraction | Multiplication | Division | StrictEquality, r) => {
            supported(l) && supported(r)
        }
        View::Paren(inner) | View::Member(inner, Key::Static(_), _) => supported(inner),
        View::Member(obj, Key::Computed(key), _) => supported(obj) && supported(key),
        View::Call(callee, args, _) => {
            supported(callee) && args.iter().all(|arg| arg.as_expression().is_some_and(supported))
        }
        _ => false,
    }
}

pub fn read() -> Vec<String> {
    let root =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../crates/oxc_react_compiler/fixtures");
    let mut files: Vec<_> = fs::read_dir(root)
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "js"))
        .collect();
    files.sort();
    let mut arena = Allocator::default();
    let mut sources = Vec::new();
    for path in files {
        let text = fs::read_to_string(path).unwrap();
        for line in text.lines() {
            let Some(line) = line.trim().strip_suffix(';') else { continue };
            let Some(src) = line
                .strip_prefix("return ")
                .or_else(|| line.strip_prefix("const ")?.split_once(" = ").map(|(_, rhs)| rhs))
            else {
                continue;
            };
            if src.len() > 256 || src.contains(';') {
                continue;
            }
            arena.reset();
            let Ok(expr) = Source::from_str(src, SourceType::mjs(), &arena).parse_expression()
            else {
                continue;
            };
            if !matches!(expr, Expression::Identifier(_) | Expression::NumericLiteral(_))
                && supported(&expr)
            {
                sources.push(src.to_owned());
            }
        }
    }
    sources
}

/// All JavaScript inputs, including intentionally invalid syntax. Each
/// harness filters parse failures with its own parser configuration.
pub fn javascript_files(dir: &Path) -> Vec<std::path::PathBuf> {
    module_files(dir, false)
}

pub fn module_files(dir: &Path, ts: bool) -> Vec<std::path::PathBuf> {
    fn files(dir: &Path, paths: &mut Vec<std::path::PathBuf>, ts: bool) {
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
