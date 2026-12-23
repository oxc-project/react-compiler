//! Compare real HIR from two independently parsed and resolved programs.

mod snapshot;

use react_compiler_core::frontend::Context;
use snapshot::{Snapshot, check};
use std::{error::Error, fs, path::Path};

use oxc_allocator::Allocator;
use oxc_ast::AstKind;
use oxc_parser::Source;
use oxc_react_compiler::experimental_frontend::{FunctionNode, ScopeResolver, lower};
use oxc_semantic::SemanticBuilder;
use oxc_span::SourceType;
use swc_common::{FileName, GLOBALS, Globals, Mark, SourceMap};
use swc_ecma_ast as swc;
use swc_ecma_parser::{Syntax, parse_file_as_module, parse_file_as_script};
use swc_ecma_transforms_base::resolver;

type Result<T, E = Box<dyn Error>> = std::result::Result<T, E>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Outcome {
    NoRoots,
    Clean,
    Diagnostics,
    Stopped,
}

fn native(source: &str, source_type: SourceType) -> Result<Vec<Snapshot>> {
    let allocator = Allocator::default();
    let parsed = Source::from_str(source, source_type, &allocator).parse();
    if !parsed.diagnostics.is_empty() {
        return Err(format!("{:?}", parsed.diagnostics).into());
    }
    let result = SemanticBuilder::new().with_build_nodes(true).build(&parsed.program);
    if !result.diagnostics.is_empty() {
        return Err(format!("{:?}", result.diagnostics).into());
    }
    // Semantic nodes are in parent-first order. Once a root is selected,
    // its nested functions are already covered by the parent's HIR.
    let nodes = result.semantic.nodes();
    let mut nested = vec![false; nodes.len()];
    let mut roots = Vec::new();
    for (id, node) in nodes.iter_enumerated() {
        if nested[nodes.parent_id(id).index()] {
            nested[id.index()] = true;
            continue;
        }
        match node.kind() {
            AstKind::Function(f) if f.body.is_some() => roots.push((f.span.start, node.kind())),
            AstKind::ArrowFunctionExpression(a) => roots.push((a.span.start, node.kind())),
            AstKind::Class(_) | AstKind::ObjectMethodProperty(_) | AstKind::TSModuleBlock(_) => {}
            _ => continue,
        }
        nested[id.index()] = true;
    }
    roots.sort_by_key(|(start, _)| *start);
    let mut dump = Vec::with_capacity(roots.len());
    let scope = ScopeResolver::new(&result.semantic);
    for (_, node) in roots {
        let mut ctx = Context::new(&allocator);
        let function = match node {
            AstKind::Function(f) => FunctionNode::Function(f),
            AstKind::ArrowFunctionExpression(a) => FunctionNode::Arrow(a),
            _ => unreachable!(),
        };
        let hir = lower(&function, &scope, &mut ctx.env).map(|(hir, _)| hir);
        dump.push(check(ctx.env, hir)?);
    }
    Ok(dump)
}

fn from_swc(
    program: &swc::Program,
    base: swc_common::BytePos,
    source: &str,
) -> Result<Vec<Snapshot>> {
    let mut snapshots = Vec::new();
    swc_react_compiler::lower_program(program, base, source, |start, ctx, hir| {
        snapshots.push((start, check(ctx.env, hir)));
    })?;
    snapshots.sort_by_key(|(start, _)| *start);
    snapshots.into_iter().map(|(_, result)| Ok(result?)).collect()
}

fn compare(
    map: &SourceMap,
    name: &str,
    source: &str,
    dump: bool,
    expected_outcome: Outcome,
) -> Result<usize> {
    let script = source.lines().next().is_some_and(|line| {
        line.starts_with("//") && line.split_whitespace().any(|s| s == "@script")
    });
    let source_type = match Path::new(name).extension().and_then(|e| e.to_str()) {
        Some("ts" | "mts" | "cts") => SourceType::ts(),
        // The compiler snapshot harness parses .js fixtures as TSX.
        // SWC rejects with-statements in TypeScript even in script mode.
        Some("js") if script => SourceType::jsx(),
        Some("tsx" | "js") => SourceType::tsx(),
        _ => SourceType::jsx(),
    };
    let source_type = source_type.with_script(script);
    let ts = source_type.is_typescript();
    let file = map.new_source_file(FileName::Custom(name.into()).into(), source.to_owned());
    let result = GLOBALS.set(&Globals::new(), || -> Result<Vec<Snapshot>> {
        let mut errors = vec![];
        let syntax = if ts {
            Syntax::Typescript(swc_ecma_parser::TsSyntax {
                tsx: source_type.is_jsx(),
                ..Default::default()
            })
        } else {
            Syntax::Es(swc_ecma_parser::EsSyntax {
                jsx: true,
                explicit_resource_management: true,
                ..Default::default()
            })
        };
        let program = if script {
            parse_file_as_script(&file, syntax, Default::default(), None, &mut errors)
                .map(swc::Program::Script)
        } else {
            parse_file_as_module(&file, syntax, Default::default(), None, &mut errors)
                .map(swc::Program::Module)
        }
        .map_err(|e| format!("{e:?}"))?;
        if !errors.is_empty() {
            return Err(format!("{errors:?}").into());
        }
        let program = program.apply(resolver(Mark::new(), Mark::new(), ts));
        from_swc(&program, file.start_pos, source)
    });
    let actual = result?;
    let expected = native(source, source_type)?;
    if actual.len() != expected.len() {
        return Err(format!(
            "{name} root count mismatch, OXC {}, SWC {}",
            expected.len(),
            actual.len()
        )
        .into());
    }
    let mut outcome = if actual.is_empty() { Outcome::NoRoots } else { Outcome::Clean };
    for (index, (swc, oxc)) in actual.iter().zip(&expected).enumerate() {
        let root = index + 1;
        if swc.stopped != oxc.stopped || swc.diagnostics != oxc.diagnostics {
            return Err(format!(
                "{name} root {root} diagnostic mismatch, OXC {:?} {:?}, SWC {:?} {:?}",
                oxc.diagnostics, oxc.stopped, swc.diagnostics, swc.stopped
            )
            .into());
        }
        let errors = &swc.diagnostics;
        if swc.stopped.is_some() {
            outcome = Outcome::Stopped;
        } else if !errors.is_empty() && outcome == Outcome::Clean {
            outcome = Outcome::Diagnostics;
        }
        let (actual, expected) = (&swc.hir, &oxc.hir);
        if dump {
            if let Some(failure) = &swc.stopped {
                println!("{failure:?}");
            }
            if !errors.is_empty() {
                println!("{errors:?}");
            }
            println!("{actual}");
            if actual != expected {
                eprintln!("{expected}");
            }
        }
        if actual != expected {
            for (i, (left, right)) in expected.lines().zip(actual.lines()).enumerate() {
                if left != right {
                    return Err(format!(
                        "{name} root {root} line {}\nOXC {left}\nSWC {right}",
                        i + 1
                    )
                    .into());
                }
            }
            return Err(format!("{name} root {root} HIR length mismatch").into());
        }
    }
    if outcome != expected_outcome {
        return Err(match outcome {
            Outcome::Stopped => "Matched early compiler bailout",
            Outcome::Diagnostics => "Matched compiler diagnostics",
            Outcome::Clean => "Unexpected clean lowering",
            Outcome::NoRoots => "Missing expected function roots",
        }
        .into());
    }
    Ok(actual.len())
}

fn main() -> Result<()> {
    let dump = std::env::args().any(|arg| arg == "--dump");
    let map = SourceMap::default();
    let mut inputs = std::env::args().skip(1).filter(|arg| arg != "--dump").peekable();
    if inputs.peek().is_some() {
        for name in inputs {
            compare(&map, &name, &fs::read_to_string(&name)?, dump, Outcome::Clean)
                .map_err(|e| format!("{name}: {e}"))?;
            println!("{name} passed");
        }
        return Ok(());
    }
    let mut paths = fs::read_dir(Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures"))?
        .map(|f| f.map(|f| f.path()))
        .collect::<std::io::Result<Vec<_>>>()?;
    paths.sort();
    assert!(!paths.is_empty());
    let mut focused = 0;
    let mut diagnostic_roots = 0;
    for path in paths {
        let source = fs::read_to_string(&path)?;
        let name = path.file_name().unwrap().to_string_lossy();
        let expected = if name.starts_with("diagnostic-") {
            Outcome::Diagnostics
        } else if name.starts_with("bailout-") {
            Outcome::Stopped
        } else {
            Outcome::Clean
        };
        let count =
            compare(&map, &name, &source, dump, expected).map_err(|e| format!("{name}: {e}"))?;
        if expected != Outcome::Clean {
            diagnostic_roots += count;
        } else {
            focused += count;
        }
        println!("{name} passed");
    }

    println!(
        "{focused} focused function roots matched plus {diagnostic_roots} roots in diagnostic fixtures"
    );

    // Discover new fixtures automatically. Preserve the distinction between
    // successful lowering, recoverable diagnostics and early bailouts.
    let root =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../crates/oxc_react_compiler/fixtures");
    let mut exceptions = std::collections::BTreeMap::new();
    for (files, outcome) in [
        (include_str!("../../../no-roots.txt"), Outcome::NoRoots),
        (include_str!("../../../diagnostic-fixtures.txt"), Outcome::Diagnostics),
        (include_str!("../../../bailout-fixtures.txt"), Outcome::Stopped),
    ] {
        for file in files.lines() {
            assert!(exceptions.insert(file, outcome).is_none(), "duplicate fixture {file}");
        }
    }
    let mut parser_errors = compiler_frontends::corpus::parser_errors();
    let mut matched = 0;
    let mut functions = 0;
    for (name, path) in compiler_frontends::corpus::fixture_files(&root) {
        if parser_errors.remove(name.as_str()).is_some() {
            continue;
        }
        let expected = exceptions.remove(name.as_str()).unwrap_or(Outcome::Clean);
        let source = fs::read_to_string(path)?;
        functions +=
            compare(&map, &name, &source, false, expected).map_err(|e| format!("{name}: {e}"))?;
        matched += 1;
    }
    assert!(
        parser_errors.is_empty() && exceptions.is_empty(),
        "stale fixture expectations {exceptions:?} {parser_errors:?}"
    );
    println!("{functions} function roots in {matched} parseable compiler fixtures matched");
    let corpus = compiler_frontends::corpus::read();
    for expr in &corpus {
        // Preserve the original expression, supply a mix of local and global bindings.
        let source = format!("function Component(props, x, y) {{ return {expr}; }}");
        compare(&map, expr, &source, false, Outcome::Clean).map_err(|e| format!("{expr}: {e}"))?;
        let typed = format!(
            "function Component<T>(props: T, x: number, y: number) {{ return (({expr}) as unknown) satisfies T; }}"
        );
        compare(&map, "corpus.tsx", &typed, false, Outcome::Clean)
            .map_err(|e| format!("typed {expr}: {e}"))?;
        let jsx = format!(
            "function List(props, y) {{ const Row = props.row; return props.items.map(x => <Row value={{{expr}}} onClick={{() => props.select(x, y)}} />); }}"
        );
        let branch = format!(
            "function Choose(props, x, y) {{ let selectedResult; if (props.ready && x) {{ selectedResult = {expr}; }} else {{ selectedResult = y; }} return selectedResult; }}"
        );
        let data = format!(
            "function Select({{props, x, y}}) {{ const [{{value: selectedResult, ...otherEntries}}] = [{{value: {expr}, x, y}}]; return [selectedResult, otherEntries]; }}"
        );
        let translated = format!(
            r#"function Label(props,x,y) {{ return <fbt desc="label">Item <fbt:param name="value">{{{expr}}}</fbt:param>!</fbt>; }}"#
        );
        let iteration = format!(
            "function Find(props,x,y) {{ let selectedItem; for ({{value: selectedItem}} of props.rows) {{ if (selectedItem) return {expr}; }} }}"
        );
        compare(&map, expr, &translated, false, Outcome::Clean)
            .map_err(|e| format!("fbt {expr}: {e}"))?;
        compare(&map, expr, &iteration, false, Outcome::Clean)
            .map_err(|e| format!("iteration {expr}: {e}"))?;
        let write = format!(
            "export const save = function(props, x, y) {{ return props.cache[x] ??= {expr}; }};"
        );
        compare(&map, expr, &write, false, Outcome::Clean)
            .map_err(|e| format!("member write {expr}: {e}"))?;
        compare(&map, expr, &data, false, Outcome::Clean)
            .map_err(|e| format!("destructuring {expr}: {e}"))?;
        compare(&map, expr, &branch, false, Outcome::Clean)
            .map_err(|e| format!("branch {expr}: {e}"))?;
        compare(&map, expr, &jsx, false, Outcome::Clean).map_err(|e| format!("JSX {expr}: {e}"))?;
    }
    println!(
        "{} fixture expressions matched directly, with TypeScript assertions, inside JSX callbacks, across branch joins, in destructured literals, in conditional member writes, inside fbt parameters and in loops with destructuring assignments before and after SSA and type inference",
        corpus.len()
    );
    Ok(())
}
