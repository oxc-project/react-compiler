/**
 * Copyright (c) Meta Platforms, Inc. and affiliates.
 *
 * This source code is licensed under the MIT license found in the
 * LICENSE file in the root directory of this source tree.
 */
// Comment syntax and diagnostics shared by native frontends.
use crate::options::PluginOptions;
use oxc_diagnostics::{Diagnostics, OxcDiagnostic};
use oxc_span::Span;

#[derive(Debug, Clone, Copy)]
enum SuppressionSource {
    Eslint,
    Flow,
}

/// Check if a comment value matches `eslint-disable-next-line <rule>` for any rule in `rule_names`.
fn matches_eslint_disable_next_line<S: AsRef<str>>(value: &str, rule_names: &[S]) -> bool {
    value
        .strip_prefix("eslint-disable-next-line ")
        .or_else(|| value.strip_prefix("oxlint-disable-next-line "))
        .is_some_and(|rest| rule_names.iter().any(|name| rest.starts_with(name.as_ref())))
}

/// Check if a comment value matches `eslint-disable <rule>` for any rule in `rule_names`.
fn matches_eslint_disable<S: AsRef<str>>(value: &str, rule_names: &[S]) -> bool {
    value
        .strip_prefix("eslint-disable ")
        .or_else(|| value.strip_prefix("oxlint-disable "))
        .is_some_and(|rest| rule_names.iter().any(|name| rest.starts_with(name.as_ref())))
}

/// Check if a comment value matches a Flow suppression pattern.
/// Matches: $FlowFixMe[react-rule, $FlowFixMe_xxx[react-rule,
///          $FlowExpectedError[react-rule, $FlowIssue[react-rule
fn matches_flow_suppression(value: &str) -> bool {
    // Find "$Flow" anywhere in the value
    let Some(idx) = value.find("$Flow") else {
        return false;
    };
    let after_dollar_flow = &value[idx + "$Flow".len()..];

    // Match FlowFixMe (with optional word chars), FlowExpectedError, or FlowIssue
    let after_kind = if let Some(rest) = after_dollar_flow.strip_prefix("FixMe") {
        // Skip "FixMe" + any word characters
        let word_end = rest.find(|c: char| !c.is_alphanumeric() && c != '_').unwrap_or(rest.len());
        &rest[word_end..]
    } else if let Some(rest) = after_dollar_flow.strip_prefix("ExpectedError") {
        rest
    } else if let Some(rest) = after_dollar_flow.strip_prefix("Issue") {
        rest
    } else {
        return false;
    };

    // Must be followed by "[react-rule"
    after_kind.starts_with("[react-rule")
}

impl SuppressionSource {
    fn diagnostic(self, value: &str, span: Span) -> OxcDiagnostic {
        let reason = match self {
            SuppressionSource::Eslint => {
                "React Compiler has skipped optimizing this component because one or more React ESLint rules were disabled"
            }
            SuppressionSource::Flow => {
                "React Compiler has skipped optimizing this component because one or more React rule violations were reported by Flow"
            }
        };

        let description = format!(
            "React Compiler only works when your components follow all the rules of React, disabling them may result in unexpected or incorrect behavior. Found suppression `{}`",
            value
        );

        crate::diagnostics::suppression(reason, description, span)
    }
}

struct Suppression<T> {
    span: Span,
    text: T,
    source: SuppressionSource,
    whole_file: bool,
}

/// OXC borrows comment text directly. SWC can release the comment store
/// before compilation by retaining just the matching comments.
pub struct Suppressions<T>(Vec<Suppression<T>>);

impl<T: AsRef<str>> Suppressions<T> {
    pub fn collect<'a>(
        options: &PluginOptions,
        comments: impl Iterator<Item = (Span, &'a str)>,
        retain: impl Fn(&'a str) -> T,
    ) -> Self {
        // React 03e775554a, entrypoint/program.rs. When both validations
        // run, the compiler itself checks the suppressed rules.
        let env = &options.environment;
        if env.validate_exhaustive_memoization_dependencies && env.validate_hooks_usage {
            Self::scan(comments, retain, &[] as &[&str], options.flow_suppressions)
        } else if let Some(rules) = &options.eslint_suppression_rules {
            Self::scan(comments, retain, rules, options.flow_suppressions)
        } else {
            Self::scan(
                comments,
                retain,
                &["react-hooks/exhaustive-deps", "react-hooks/rules-of-hooks"],
                options.flow_suppressions,
            )
        }
    }

    fn scan<'a>(
        comments: impl Iterator<Item = (Span, &'a str)>,
        retain: impl Fn(&'a str) -> T,
        rules: &[impl AsRef<str>],
        flow: bool,
    ) -> Self {
        let mut found = Vec::new();
        if rules.is_empty() && !flow {
            return Self(found);
        }
        for (span, raw) in comments {
            let may_flow = flow && raw.as_bytes().contains(&b'$');
            let may_eslint = !rules.is_empty()
                && raw
                    .as_bytes()
                    .iter()
                    .find(|b| !b.is_ascii_whitespace())
                    .is_some_and(|&b| b == b'e' || b == b'o' || b >= 0x80);
            if !may_flow && !may_eslint {
                continue;
            }
            let value = raw.trim();
            let (source, whole_file) =
                if may_eslint && matches_eslint_disable_next_line(value, rules) {
                    (SuppressionSource::Eslint, false)
                } else if may_flow && matches_flow_suppression(value) {
                    (SuppressionSource::Flow, false)
                } else if may_eslint && matches_eslint_disable(value, rules) {
                    (SuppressionSource::Eslint, true)
                } else {
                    continue;
                };
            found.push(Suppression { span, text: retain(value), source, whole_file });
        }
        // SWC's leading and trailing comments come from separate maps.
        found.sort_by_key(|s| s.span.start);
        Self(found)
    }

    pub fn check(&self, root: Span) -> Result<(), Diagnostics> {
        let mut errors = Diagnostics::new();
        for s in &self.0 {
            if s.whole_file || (s.span.start > root.start && s.span.end < root.end) {
                errors.push(s.source.diagnostic(s.text.as_ref(), s.span));
            }
        }
        if errors.is_empty() { Ok(()) } else { Err(errors) }
    }
}
