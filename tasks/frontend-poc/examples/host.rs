//! A bundler pipeline with a single resolver and no intermediate printer.
#[path = "../../../crates/oxc_react_compiler/tests/common/mod.rs"]
mod common;
use swc_common::{
    FileName, GLOBALS, Globals, Mark, SourceMap, comments::SingleThreadedComments, sync::Lrc,
};
use swc_ecma_ast::Program;
use swc_ecma_parser::{Syntax, TsSyntax, parse_file_as_module};
use swc_ecma_transforms_base::{fixer::fixer, hygiene::hygiene, resolver};
use swc_ecma_transforms_react::{Options, Runtime, react};
use swc_ecma_transforms_typescript::tsx;

fn main() {
    GLOBALS.set(&Globals::new(), || {
        let map = Lrc::new(SourceMap::default());
        let source = include_str!("../codegen/host.tsx");
        let file = map.new_source_file(FileName::Custom("host.tsx".into()).into(), source);
        let comments = SingleThreadedComments::default();
        let mut errors = Vec::new();
        let module = parse_file_as_module(
            &file,
            Syntax::Typescript(TsSyntax { tsx: true, ..Default::default() }),
            Default::default(),
            Some(&comments),
            &mut errors,
        )
        .unwrap();
        assert!(errors.is_empty(), "{errors:?}");
        let unresolved = Mark::new();
        let top = Mark::new();
        let mut program = Program::Module(module).apply(resolver(unresolved, top, true));
        let (_, options) = common::parse_pragma(source);
        let report = swc_react_compiler::compile(
            &mut program,
            &file,
            unresolved,
            top,
            options,
            Some(&comments),
        )
        .unwrap();
        assert!(report.diagnostics.is_empty(), "{:?}", report.diagnostics);
        assert_eq!(report.compiled, 1);
        assert!(report.memo_slots > 0);
        let program = program
            .apply(tsx(
                map.clone(),
                Default::default(),
                Default::default(),
                &comments,
                unresolved,
                top,
            ))
            .apply(react(
                map,
                Some(&comments),
                Options { runtime: Some(Runtime::Automatic), ..Default::default() },
                top,
                unresolved,
            ))
            .apply(hygiene())
            .apply(fixer(Some(&comments)));
        let code = swc_ecma_codegen::to_code_with_comments(Some(&comments), &program);
        let status = std::process::Command::new("node")
            .args(["--input-type=module", "--eval", include_str!("../codegen/host.mjs"), &code])
            .status()
            .unwrap();
        assert!(status.success(), "{code}");
    });
}
