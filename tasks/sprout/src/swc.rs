//! Exercise the native SWC pipeline, including the host resolver, hygiene, fixer and printer.
use swc_common::{FileName, GLOBALS, Globals, Mark, SourceMap, comments::SingleThreadedComments};
use swc_ecma_ast::{EsVersion, Program};
use swc_ecma_parser::{Syntax, TsSyntax, parse_file_as_module, parse_file_as_script};
use swc_ecma_transforms_base::{fixer::fixer, hygiene::hygiene, resolver};

use swc_ecma_visit::{VisitMut, VisitMutWith};

use super::{Input, Output, fixture};

pub fn transform(input: Input, defaults: bool) -> Output {
    let mut diagnostics = Vec::new();
    let code = GLOBALS.set(&Globals::new(), || compile(&input, defaults, &mut diagnostics));
    Output { input, code, diagnostics }
}

fn compile(input: &Input, defaults: bool, diagnostics: &mut Vec<String>) -> Option<String> {
    let (ty, options) = fixture::parse_pragma_with_defaults(&input.source, defaults);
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
    prepare_fbt_macros(&mut program);
    Some(swc_ecma_codegen::to_code_with_comments(
        Some(&comments),
        &program.apply(hygiene()).apply(fixer(Some(&comments))),
    ))
}

// Normally JSX macros run before hygiene. Sprout runs Babel's FBT plugin
// after printing, so keep its lowercase tags bound to their import until
// then. SWC's resolver treats lowercase JSX names as intrinsic elements.
fn prepare_fbt_macros(program: &mut Program) {
    use swc_ecma_ast::{JSXElementName, ModuleDecl, ModuleItem};
    struct Macro<'a>(&'a swc_ecma_ast::Ident);
    impl VisitMut for Macro<'_> {
        fn visit_mut_jsx_element_name(&mut self, name: &mut JSXElementName) {
            if let JSXElementName::Ident(id) = name
                && id.sym == self.0.sym
            {
                id.ctxt = self.0.ctxt;
            }
        }
    }
    let Program::Module(module) = program else { return };
    let macros: Vec<_> = module
        .body
        .iter()
        .filter_map(|item| match item {
            ModuleItem::ModuleDecl(ModuleDecl::Import(import))
                if import.src.value == "fbt" && !import.type_only =>
            {
                Some(&import.specifiers)
            }
            _ => None,
        })
        .flatten()
        .filter(|s| !s.is_type_only())
        .map(swc_ecma_ast::ImportSpecifier::local)
        .filter(|id| matches!(id.sym.as_ref(), "fbt" | "fbs"))
        .cloned()
        .collect();
    for id in &macros {
        module.visit_mut_with(&mut Macro(id));
    }
}
