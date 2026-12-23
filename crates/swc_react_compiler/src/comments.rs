//! SWC stores comments separately from the syntax tree, keyed by absolute
//! byte positions. Restrict every operation to the current source file.
use oxc_diagnostics::Diagnostics;
use react_compiler_core::{
    options::PluginOptions,
    suppression::{
        SuppressionSource, matches_eslint_disable, matches_eslint_disable_next_line,
        matches_flow_suppression,
    },
};
use swc_common::{
    BytePos, Span,
    comments::{Comment, SingleThreadedComments},
};

#[derive(Default)]
pub struct Suppressions(Vec<(Comment, SuppressionSource, bool)>);

impl Suppressions {
    pub fn collect(
        comments: Option<&SingleThreadedComments>,
        base: BytePos,
        len: usize,
        options: &PluginOptions,
    ) -> Self {
        let Some(comments) = comments else { return Self::default() };
        let env = &options.environment;
        let rules = if env.validate_hooks_usage && env.validate_exhaustive_memoization_dependencies
        {
            Vec::new()
        } else {
            options.eslint_suppression_rules.as_ref().map_or_else(
                || vec!["react-hooks/exhaustive-deps", "react-hooks/rules-of-hooks"],
                |rules| rules.iter().map(String::as_str).collect(),
            )
        };
        let (leading, trailing) = comments.borrow_all();
        let mut found = Vec::new();
        for comment in leading.values().chain(trailing.values()).flatten() {
            if comment.span.lo < base || comment.span.hi.0 > base.0 + len as u32 {
                continue;
            }
            let text = comment.text.trim();
            if matches_eslint_disable_next_line(text, &rules) {
                found.push((comment.clone(), SuppressionSource::Eslint, false));
            } else if matches_eslint_disable(text, &rules) {
                found.push((comment.clone(), SuppressionSource::Eslint, true));
            } else if options.flow_suppressions && matches_flow_suppression(text) {
                found.push((comment.clone(), SuppressionSource::Flow, false));
            }
        }
        found.sort_by_key(|(c, ..)| c.span.lo);
        Self(found)
    }

    pub fn check(&self, root: Span, base: BytePos) -> Result<(), Diagnostics> {
        let mut errors = Diagnostics::new();
        for (comment, source, open) in &self.0 {
            let span = comment.span;
            if *open || (span.lo > root.lo && span.hi < root.hi) {
                errors.push(source.diagnostic(
                    comment.text.trim(),
                    oxc_span::Span::new(span.lo.0 - base.0, span.hi.0 - base.0),
                ));
            }
        }
        if errors.is_empty() { Ok(()) } else { Err(errors) }
    }
}

// Reattach comments whose original statements were folded away. Avoid
// moving comments on skipped roots or other files sharing the parser store.
pub fn reattach(
    comments: &SingleThreadedComments,
    roots: &[Span],
    edits: &rustc_hash::FxHashMap<u32, super::codegen::Output>,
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
            let Some(index) = roots.partition_point(|s| s.lo < *pos).checked_sub(1) else {
                return true;
            };
            let root = roots[index];
            if *pos >= root.hi {
                return true;
            }
            let target = anchors.entry(root.lo).or_insert_with(|| {
                let mut target = Anchors::default();
                edits[&root.lo.0].body.visit_with(&mut target);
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
