use oxc_span::SourceType;
use swc_common::{
    FileName, GLOBALS, Globals, Mark, SourceFile, SourceMap, comments::SingleThreadedComments,
};
use swc_ecma_ast::Program;
use swc_ecma_parser::{EsSyntax, Syntax, TsSyntax, parse_file_as_module};
use swc_ecma_transforms_base::resolver;

pub fn resolved<R>(
    text: &str,
    ty: SourceType,
    run: impl FnOnce(Program, &SourceFile, Mark, Mark, &SingleThreadedComments) -> R,
) -> R {
    GLOBALS.set(&Globals::new(), || {
        let map = SourceMap::default();
        let file = map.new_source_file(FileName::Anon.into(), text.to_owned());
        let syntax = if ty.is_typescript() {
            Syntax::Typescript(TsSyntax { tsx: ty.is_jsx(), ..Default::default() })
        } else {
            Syntax::Es(EsSyntax { jsx: ty.is_jsx(), ..Default::default() })
        };
        let comments = SingleThreadedComments::default();
        let mut errors = Vec::new();
        let module =
            parse_file_as_module(&file, syntax, Default::default(), Some(&comments), &mut errors)
                .unwrap();
        assert!(errors.is_empty(), "{errors:?}");
        let unresolved = Mark::new();
        let top = Mark::new();
        let program = Program::Module(module).apply(resolver(unresolved, top, ty.is_typescript()));
        run(program, &file, unresolved, top, &comments)
    })
}
