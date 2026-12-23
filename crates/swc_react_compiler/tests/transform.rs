//! Run the shared transform assertions on the native SWC output.
#[path = "common/bindings.rs"]
mod bindings;
mod common;

use oxc_allocator::Allocator;
use oxc_codegen::Codegen;
use oxc_parser::Source;
use oxc_span::SourceType;
use react_compiler_test_support::transform::TransformResult;
use swc_ecma_transforms_base::fixer::fixer;
use swc_react_compiler::options::PluginOptions;

react_compiler_test_support::transform_tests!(
    transform_source,
    run_lint_messages,
    reattach_inner_comments = true
);

fn transform_source(text: &str, ty: SourceType, options: PluginOptions) -> TransformResult {
    common::resolved(text, ty, |mut program, file, unresolved, top, comments| {
        let report = swc_react_compiler::compile(
            &mut program,
            file,
            unresolved,
            top,
            options,
            Some(comments),
        )
        .unwrap();
        if report.compiled > 0 {
            bindings::check_bindings("transform", &program, unresolved, top, ty.is_typescript());
        }
        let code = swc_ecma_codegen::to_code_with_comments(
            Some(comments),
            &program.apply(fixer(Some(comments))),
        );
        // Canonicalize printer formatting for the original assertions only.
        let allocator = Allocator::default();
        let parsed = Source::from_str(&code, ty, &allocator).parse();
        assert!(parsed.diagnostics.is_empty(), "{code}\n{:?}", parsed.diagnostics);
        TransformResult {
            code: Codegen::new().build(&parsed.program).code,
            changed: report.compiled > 0,
            fatal: report.fatal,
            diagnostics: report.diagnostics,
        }
    })
}

#[test]
fn local_reexport_keeps_its_import_binding() {
    use swc_ecma_ast::{ExportSpecifier, ModuleDecl, ModuleExportName, ModuleItem, Program};
    let source = react_compiler_test_support::transform::LOCAL_REEXPORT;
    common::resolved(source, SourceType::tsx(), |mut program, file, unresolved, top, comments| {
        let report = swc_react_compiler::compile(
            &mut program,
            file,
            unresolved,
            top,
            PluginOptions::default(),
            Some(comments),
        )
        .unwrap();
        assert_eq!(report.compiled, 1);
        let Program::Module(module) = program else { unreachable!() };
        let import = module
            .body
            .iter()
            .find_map(|item| match item {
                ModuleItem::ModuleDecl(ModuleDecl::Import(decl)) if decl.src.value == *"./foo" => {
                    Some(decl.specifiers[0].local().to_id())
                }
                _ => None,
            })
            .expect("Foo import");
        let export = module
            .body
            .iter()
            .find_map(|item| match item {
                ModuleItem::ModuleDecl(ModuleDecl::ExportNamed(decl)) if decl.src.is_none() => {
                    Some(&decl.specifiers[0])
                }
                _ => None,
            })
            .expect("local re-export");
        let ExportSpecifier::Named(spec) = export else { panic!("expected named export") };
        let ModuleExportName::Ident(local) = &spec.orig else {
            panic!("expected local identifier")
        };
        assert_eq!(local.to_id(), import);
    });
}

fn run_lint_messages(text: &str, options: PluginOptions) -> Vec<String> {
    common::resolved(
        text,
        SourceType::tsx().with_module(true),
        |program, file, unresolved, top, comments| {
            let result =
                swc_react_compiler::lint(&program, file, unresolved, top, options, Some(comments))
                    .unwrap();
            result.diagnostics.iter().map(|d| d.diagnostic.message.to_string()).collect()
        },
    )
}
