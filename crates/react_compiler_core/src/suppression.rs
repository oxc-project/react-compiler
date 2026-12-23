/**
 * Copyright (c) Meta Platforms, Inc. and affiliates.
 *
 * This source code is licensed under the MIT license found in the
 * LICENSE file in the root directory of this source tree.
 */
// Comment syntax and diagnostics shared by native frontends.
use oxc_diagnostics::OxcDiagnostic;
use oxc_span::Span;

#[derive(Debug, Clone, Copy)]
pub enum SuppressionSource {
    Eslint,
    Flow,
}

/// Check if a comment value matches `eslint-disable-next-line <rule>` for any rule in `rule_names`.
pub fn matches_eslint_disable_next_line<S: AsRef<str>>(value: &str, rule_names: &[S]) -> bool {
    value
        .strip_prefix("eslint-disable-next-line ")
        .or_else(|| value.strip_prefix("oxlint-disable-next-line "))
        .is_some_and(|rest| rule_names.iter().any(|name| rest.starts_with(name.as_ref())))
}

/// Check if a comment value matches `eslint-disable <rule>` for any rule in `rule_names`.
pub fn matches_eslint_disable<S: AsRef<str>>(value: &str, rule_names: &[S]) -> bool {
    value
        .strip_prefix("eslint-disable ")
        .or_else(|| value.strip_prefix("oxlint-disable "))
        .is_some_and(|rest| rule_names.iter().any(|name| rest.starts_with(name.as_ref())))
}

/// Check if a comment value matches `eslint-enable <rule>` for any rule in `rule_names`.
pub fn matches_eslint_enable<S: AsRef<str>>(value: &str, rule_names: &[S]) -> bool {
    value
        .strip_prefix("eslint-enable ")
        .or_else(|| value.strip_prefix("oxlint-enable "))
        .is_some_and(|rest| rule_names.iter().any(|name| rest.starts_with(name.as_ref())))
}

/// Check if a comment value matches a Flow suppression pattern.
/// Matches: $FlowFixMe[react-rule, $FlowFixMe_xxx[react-rule,
///          $FlowExpectedError[react-rule, $FlowIssue[react-rule
pub fn matches_flow_suppression(value: &str) -> bool {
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
    pub fn diagnostic(self, value: &str, span: Span) -> OxcDiagnostic {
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
