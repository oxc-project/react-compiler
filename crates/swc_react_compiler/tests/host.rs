//! Exercise host transforms which cannot be represented by a source fixture alone.
mod common;
use swc_common::{DUMMY_SP, Span, SyntaxContext};
use swc_ecma_ast as js;
use swc_ecma_transforms_base::{fixer::fixer, hygiene::hygiene};
use swc_ecma_visit::{VisitMut, VisitMutWith};
use swc_react_compiler::{PluginOptions, compile};

#[derive(Default)]
struct Rewrite {
    span: Option<Span>,
    second: Option<SyntaxContext>,
}

impl VisitMut for Rewrite {
    fn visit_mut_ident(&mut self, id: &mut js::Ident) {
        if id.sym == "other" {
            id.sym = "helper".into();
            id.ctxt = *self
                .second
                .get_or_insert_with(|| SyntaxContext::empty().apply_mark(swc_common::Mark::new()));
        }
    }
    fn visit_mut_function(&mut self, f: &mut js::Function) {
        f.span = *self.span.get_or_insert(f.span);
        f.visit_mut_children_with(self);
    }
    fn visit_mut_arrow_expr(&mut self, a: &mut js::ArrowExpr) {
        a.span = *self.span.get_or_insert(a.span);
        a.visit_mut_children_with(self);
    }
}

#[test]
fn transformed_host_program() {
    for span in [None, Some(DUMMY_SP)] {
        for gated in [false, true] {
            common::resolved(
                include_str!("codegen/host-identities.js"),
                oxc_span::SourceType::jsx(),
                |mut program, file, unresolved, top, comments| {
                    let mut rewrite = Rewrite { span, ..Default::default() };
                    program.visit_mut_with(&mut rewrite);
                    let mut options = PluginOptions::default();
                    if gated {
                        options.gating =
                            react_compiler_test_support::fixture::parse_pragma("// @gating")
                                .1
                                .gating;
                        assert!(options.gating.is_some());
                    }
                    let result =
                        compile(&mut program, file, unresolved, top, options, Some(comments))
                            .unwrap();
                    assert_eq!(result.compiled, 3, "{:?}", result.diagnostics);
                    let output =
                        swc_ecma_codegen::to_code(&program.apply(hygiene()).apply(fixer(None)));
                    let count = if gated { 2 } else { 1 };
                    for tag in ["<div", "<span", "<strong"] {
                        assert_eq!(output.matches(tag).count(), count, "{output}");
                    }
                    assert_eq!(output.matches("_c(").count(), 3, "{output}");
                    assert_eq!(output.matches("helper(props.a)").count(), count, "{output}");
                    assert_eq!(output.matches("helper1(props.b)").count(), count, "{output}");
                },
            );
        }
    }
}

#[test]
fn emitted_constants() {
    common::resolved(
        include_str!("codegen/constants.js"),
        oxc_span::SourceType::mjs(),
        |mut program, file, unresolved, top, comments| {
            let report = compile(
                &mut program,
                file,
                unresolved,
                top,
                PluginOptions::default(),
                Some(comments),
            )
            .unwrap();
            let output = swc_ecma_codegen::to_code(&program.apply(fixer(None)));
            assert_eq!(report.compiled, 4, "{output} {:?}", report.diagnostics);
            let status = std::process::Command::new("node")
                .args([
                    "--input-type=module",
                    "--eval",
                    include_str!("codegen/constants.mjs"),
                    &output,
                ])
                .status()
                .unwrap();
            assert!(status.success(), "{output}");
        },
    );
}

#[test]
fn discover_hook_introduced_after_parsing() {
    struct InsertHook;
    impl VisitMut for InsertHook {
        fn visit_mut_ident(&mut self, id: &mut js::Ident) {
            if id.sym == "getValue" {
                id.sym = "useValue".into();
            }
        }
    }
    common::resolved(
        include_str!("codegen/host-hook.js"),
        oxc_span::SourceType::mjs(),
        |mut program, file, unresolved, top, comments| {
            program.visit_mut_with(&mut InsertHook);
            let result = compile(
                &mut program,
                file,
                unresolved,
                top,
                PluginOptions::default(),
                Some(comments),
            )
            .unwrap();
            assert_eq!(result.compiled, 1, "{:?}", result.diagnostics);
        },
    );
}
