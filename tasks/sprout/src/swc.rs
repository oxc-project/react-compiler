//! Exercise the native SWC pipeline, including the host resolver, fixer and printer.
use swc_common::{FileName, GLOBALS, Globals, Mark, SourceMap, comments::SingleThreadedComments};
use swc_ecma_ast::{EsVersion, Program};
use swc_ecma_parser::{Syntax, TsSyntax, parse_file_as_module, parse_file_as_script};
use swc_ecma_transforms_base::{fixer::fixer, resolver};

use super::{Input, Output, fixture};

pub fn transform(input: Input) -> Output {
    let mut diagnostics = Vec::new();
    let code = GLOBALS.set(&Globals::new(), || compile(&input, &mut diagnostics));
    Output { input, code, diagnostics }
}

fn compile(input: &Input, diagnostics: &mut Vec<String>) -> Option<String> {
    let (ty, options) = fixture::parse_pragma(&input.source);
    let map = SourceMap::default();
    let file = map.new_source_file(FileName::Anon.into(), input.source.clone());
    let comments = SingleThreadedComments::default();
    let syntax = Syntax::Typescript(TsSyntax { tsx: ty.is_jsx(), ..Default::default() });
    let mut errors = Vec::new();
    let parsed = if ty.is_script() {
        parse_file_as_script(&file, syntax, EsVersion::default(), Some(&comments), &mut errors)
            .map(Program::Script)
    } else {
        parse_file_as_module(&file, syntax, EsVersion::default(), Some(&comments), &mut errors)
            .map(Program::Module)
    };
    diagnostics.extend(errors.iter().map(|e| format!("{e:?}")));
    let program = parsed.map_err(|e| diagnostics.push(format!("{e:?}"))).ok()?;
    if !errors.is_empty() {
        return None;
    }
    let unresolved = Mark::new();
    let top = Mark::new();
    let mut program = program.apply(resolver(unresolved, top, true));
    let report =
        swc_react_compiler::compile(&mut program, &file, unresolved, top, options, Some(&comments))
            .map_err(|e| diagnostics.push(format!("{e:?}")))
            .ok()?;
    diagnostics.extend(report.diagnostics.iter().map(|e| format!("{e:?}")));
    if report.fatal {
        return None;
    }
    Some(swc_ecma_codegen::to_code_with_comments(
        Some(&comments),
        &program.apply(fixer(Some(&comments))),
    ))
}
