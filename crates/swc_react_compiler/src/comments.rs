//! SWC stores comments separately from the syntax tree, keyed by absolute
//! byte positions. Restrict every operation to the current source file.
use super::functions::FunctionKey;
use react_compiler_core::{options::PluginOptions, suppression::Suppressions};
use swc_common::{BytePos, Span, comments::SingleThreadedComments};

pub fn suppressions(
    comments: Option<&SingleThreadedComments>,
    base: BytePos,
    len: usize,
    options: &PluginOptions,
) -> Suppressions<String> {
    let store = comments.map(SingleThreadedComments::borrow_all);
    let comments = store
        .iter()
        .flat_map(|(leading, trailing)| leading.values().chain(trailing.values()).flatten())
        .filter_map(|comment| {
            let span = comment.span;
            (span.lo >= base && span.hi.0 <= base.0 + len as u32)
                .then(|| (super::syntax::span(&span, base.0), comment.text.as_ref()))
        });
    Suppressions::collect(options, comments, str::to_owned)
}

// Reattach comments whose original statements were folded away. Avoid
// moving comments on skipped roots or other files sharing the parser store.
pub fn reattach(
    comments: &SingleThreadedComments,
    roots: &[(Span, FunctionKey)],
    edits: &rustc_hash::FxHashMap<FunctionKey, super::codegen::Output>,
) {
    use swc_common::Spanned;
    use swc_ecma_ast::{Expr, Stmt};
    use swc_ecma_visit::{Visit, VisitWith};
    #[derive(Default)]
    struct Anchors {
        statements: Vec<BytePos>,
        expressions: rustc_hash::FxHashSet<BytePos>,
    }
    impl Visit for Anchors {
        fn visit_stmt(&mut self, stmt: &Stmt) {
            let span = stmt.span();
            if !span.is_dummy() {
                self.statements.push(span.lo);
            }
            stmt.visit_children_with(self);
        }
        fn visit_expr(&mut self, expr: &Expr) {
            self.expressions.insert(expr.span().lo);
            expr.visit_children_with(self);
        }
    }

    let (mut leading, mut trailing) = comments.borrow_all_mut();
    let mut anchors = rustc_hash::FxHashMap::default();
    let mut moved = Vec::new();
    for (is_leading, store) in [(true, &mut *leading), (false, &mut *trailing)] {
        store.retain(|pos, group| {
            let Some(index) = roots.partition_point(|(s, _)| s.lo < *pos).checked_sub(1) else {
                return true;
            };
            let (root, key) = roots[index];
            if *pos >= root.hi {
                return true;
            }
            let target = anchors.entry(key).or_insert_with(|| {
                let mut target = Anchors::default();
                edits[&key].body.visit_with(&mut target);
                target.statements.sort_unstable();
                target
            });
            if is_leading && target.expressions.contains(pos) {
                return true;
            }
            // A trailing line comment inside an expression can introduce
            // an unintended line break (e.g. after return). Use a statement.
            let i = target.statements.partition_point(|p| p < pos);
            let next = target.statements.get(i).copied().unwrap_or(root.lo);
            moved.push((next, std::mem::take(group)));
            false
        });
    }
    for (pos, group) in moved {
        let dest = leading.entry(pos).or_default();
        dest.extend(group);
        dest.sort_by_key(|c| c.span.lo);
    }
}
