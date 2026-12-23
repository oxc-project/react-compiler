use swc_common::{Mark, SyntaxContext};
use swc_ecma_ast as js;
use swc_ecma_transforms_base::resolver;
use swc_ecma_visit::{Visit, VisitMut, VisitMutWith, VisitWith};

// The second resolution exists only as a test oracle. Walk every context,
// including function and block scopes. Local marks are allocated afresh so
// compare their equivalence classes, pinning the three well-known contexts.
pub fn check_bindings(name: &str, program: &js::Program, unresolved: Mark, top: Mark, ts: bool) {
    struct Clear;
    impl VisitMut for Clear {
        fn visit_mut_syntax_context(&mut self, c: &mut SyntaxContext) {
            *c = SyntaxContext::empty();
        }
    }
    #[derive(Default)]
    struct Contexts(Vec<SyntaxContext>);
    impl Visit for Contexts {
        fn visit_syntax_context(&mut self, c: &SyntaxContext) {
            self.0.push(*c);
        }
    }
    let mut copy = program.clone();
    copy.visit_mut_with(&mut Clear);
    let reference = copy.apply(resolver(unresolved, top, ts));
    let mut actual = Contexts::default();
    let mut expected = Contexts::default();
    program.visit_with(&mut actual);
    reference.visit_with(&mut expected);
    assert_eq!(actual.0.len(), expected.0.len());
    let mut forward = react_compiler_core::FxIndexMap::default();
    let mut reverse = react_compiler_core::FxIndexMap::default();
    for c in [
        SyntaxContext::empty(),
        SyntaxContext::empty().apply_mark(unresolved),
        SyntaxContext::empty().apply_mark(top),
    ] {
        forward.insert(c, c);
        reverse.insert(c, c);
    }
    for (i, (a, b)) in actual.0.iter().copied().zip(expected.0.iter().copied()).enumerate() {
        assert_eq!(
            (*forward.entry(a).or_insert(b), *reverse.entry(b).or_insert(a)),
            (b, a),
            "{name} at syntax context {i}"
        );
    }
}
