//! Compare real HIR from two independently parsed and resolved programs.

mod snapshot;

use react_compiler_core::frontend::Context;
use snapshot::{Snapshot, check};
use std::{error::Error, path::Path};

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

fn compare(map: &SourceMap, name: &str, source: &str, expected_outcome: Outcome) -> Result<()> {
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
    Ok(())
}

#[test]
fn lowering_and_ssa() {
    use super::snapshot::{fixture_name, for_each_fixture, root};
    let mut exceptions = std::collections::BTreeMap::new();
    for (files, outcome) in [
        (include_str!("hir/no-roots.txt"), Outcome::NoRoots),
        (include_str!("hir/diagnostic-fixtures.txt"), Outcome::Diagnostics),
        (include_str!("hir/bailout-fixtures.txt"), Outcome::Stopped),
    ] {
        for file in files.lines() {
            assert!(exceptions.insert(file, outcome).is_none(), "duplicate fixture {file}");
        }
    }
    let parser_errors = super::parser::parser_errors();
    for name in exceptions.keys() {
        assert!(root().join(name).is_file(), "stale HIR exception {name}");
        assert!(!parser_errors.contains_key(name), "unreachable HIR exception {name}");
    }
    for_each_fixture(move |path, source, _, _| {
        let name = fixture_name(path);
        if parser_errors.contains_key(name.as_str()) {
            // The snapshot test verifies each parser failure.
            return;
        }
        let expected = exceptions.get(name.as_str()).copied().unwrap_or(Outcome::Clean);
        compare(&SourceMap::default(), &name, source, expected)
            .unwrap_or_else(|e| panic!("{name}: {e}"));
    });
}
