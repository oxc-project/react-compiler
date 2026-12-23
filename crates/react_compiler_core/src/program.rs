//! Program.ts decisions shared by the native program walkers. Frontends own
//! AST traversal, scope identity and edits. This module needs only borrowed
//! directive text, source spans and the result of compiling a single root.
use crate::diagnostics::{log_error, should_panic};
use crate::options::{
    CompilationMode, CompilerOutputMode, DynamicGatingConfig, GatingConfig, PanicThreshold,
    PluginOptions, dynamic_gate, find_directive_disabling_memoization,
};
use crate::pipeline::{
    FunctionCompilationOutcome, FunctionCompilationOutcomeKind as Kind, FunctionResult,
};
use crate::react_compiler_hir::{
    ReactFunctionType,
    environment::{OutputMode, is_hook_name},
};
use oxc_diagnostics::Diagnostics;
use oxc_span::Span;

impl From<CompilerOutputMode> for OutputMode {
    fn from(mode: CompilerOutputMode) -> Self {
        match mode {
            CompilerOutputMode::Client => Self::Client,
            CompilerOutputMode::Ssr => Self::Ssr,
            CompilerOutputMode::Lint => Self::Lint,
        }
    }
}

pub fn is_component_name(name: &str) -> bool {
    name.as_bytes().first().is_some_and(u8::is_ascii_uppercase)
}

fn explicit(value: &str) -> bool {
    matches!(value, "use memo" | "use forget")
}

/// Both parsers support JS and TS functions, including callbacks to memo
/// and forwardRef. Neither has Flow component or hook declarations.
/// Only visit the body if the mode and name make it a candidate.
#[inline]
pub fn select_function<'a>(
    mode: CompilationMode,
    dynamic: Option<&DynamicGatingConfig>,
    directives: impl Iterator<Item = (&'a str, Span)> + Clone,
    name: Option<&str>,
    wrapper: bool,
    inspect: impl FnOnce(Candidate) -> bool,
) -> Option<ReactFunctionType> {
    let opted_in = mode != CompilationMode::All
        && (directives.clone().any(|(s, _)| explicit(s))
            || dynamic
                .is_some_and(|config| matches!(dynamic_gate(directives, config), Ok(Some(_)))));
    if !opted_in && matches!(mode, CompilationMode::Annotation | CompilationMode::Syntax) {
        return None;
    }
    let candidate = if name.is_some_and(is_component_name) {
        Some(Candidate::Component)
    } else if name.is_some_and(is_hook_name) {
        Some(Candidate::Hook)
    } else {
        wrapper.then_some(Candidate::Wrapper)
    };
    if let Some(kind) = candidate
        && inspect(kind)
    {
        return Some(match kind {
            Candidate::Hook => ReactFunctionType::Hook,
            Candidate::Component | Candidate::Wrapper => ReactFunctionType::Component,
        });
    }
    (opted_in || mode == CompilationMode::All).then_some(ReactFunctionType::Other)
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Candidate {
    Component,
    Hook,
    Wrapper,
}

/// A successful rewrite may still be discarded. An opt-out also affects
/// escalation of pipeline errors, independently of whether it is ignored.
pub struct FunctionPolicy<'a> {
    directive: Option<&'a str>,
    threshold: Option<PanicThreshold>,
    skip_unannotated: bool,
    lint: bool,
    gate: Option<GatingConfig>,
    invalid: Option<Diagnostics>,
}

pub struct AbortFile;

pub struct Compiled<T> {
    pub output: T,
    pub gate: Option<GatingConfig>,
}

impl<'a> FunctionPolicy<'a> {
    pub fn new(
        directives: impl Iterator<Item = (&'a str, Span)> + Clone,
        options: &PluginOptions,
        module_opt_out: bool,
    ) -> Self {
        let opt_out = find_directive_disabling_memoization(
            directives.clone().map(|(s, _)| s),
            options.custom_opt_out_directives.as_deref(),
        );
        let directive = if module_opt_out {
            Some("Module opt-out directive")
        } else if options.ignore_use_no_forget {
            None
        } else {
            opt_out
        };
        let annotated = directives.clone().any(|(s, _)| explicit(s));
        let gate = match &options.dynamic_gating {
            None => Ok(None),
            Some(config) => match dynamic_gate(directives, config) {
                Ok(result) => Ok(result.map(|d| d.gating)),
                // An unconditional opt-in takes precedence over a malformed gate.
                Err(_) if annotated => Ok(None),
                Err(errors) => Err(errors),
            },
        };
        let (dynamic, invalid) = match gate {
            Ok(dynamic) => (dynamic, None),
            Err(errors) => (None, Some(errors)),
        };
        Self {
            directive,
            threshold: (opt_out.is_none() || invalid.is_some()).then_some(options.panic_threshold),
            skip_unannotated: options.compilation_mode == CompilationMode::Annotation
                && !annotated
                && dynamic.is_none(),
            lint: CompilerOutputMode::from_opts(options) == CompilerOutputMode::Lint,
            gate: dynamic.or_else(|| options.gating.clone()),
            invalid,
        }
    }

    pub fn opted_out(&self) -> bool {
        self.directive.is_some()
    }

    pub fn gated(&self) -> bool {
        self.gate.is_some()
    }

    pub fn run<T>(
        &mut self,
        compile: impl FnOnce() -> Result<FunctionResult<T>, Diagnostics>,
    ) -> Result<FunctionResult<T>, Diagnostics> {
        match self.invalid.take() {
            Some(errors) => Err(errors),
            None => compile(),
        }
    }

    /// Report each original root exactly once. Retain native output only for
    /// successful, enabled transforms. The caller owns file-level rollback.
    pub fn finish<T>(
        self,
        result: Result<FunctionResult<T>, Diagnostics>,
        span: Option<Span>,
        diagnostic_span: impl FnOnce() -> Span,
        diagnostics: &mut Diagnostics,
        outcomes: Option<&mut Vec<FunctionCompilationOutcome>>,
        slots: impl FnOnce(&T) -> u32,
    ) -> Result<Option<Compiled<T>>, AbortFile> {
        let report = |kind, reason: Option<&str>, slots| {
            if let (Some(outcomes), Some(span)) = (outcomes, span) {
                outcomes.push(FunctionCompilationOutcome::new(
                    span,
                    self.directive,
                    kind,
                    reason,
                    slots,
                ));
            }
        };
        match result {
            Err(errors) => {
                report(Kind::Bailout, errors.iter().next().map(|e| e.message.as_ref()), None);
                log_error(&errors, Some(diagnostic_span()), diagnostics);
                if self.threshold.is_some_and(|threshold| should_panic(&errors, threshold)) {
                    return Err(AbortFile);
                }
            }
            Ok(FunctionResult::Skipped(reason)) => report(Kind::Skipped, Some(reason), None),
            Ok(FunctionResult::Analyzed) => report(Kind::Analyzed, None, None),
            Ok(FunctionResult::Compiled(_)) if self.opted_out() => {
                report(Kind::OptedOut, None, None)
            }
            Ok(FunctionResult::Compiled(_)) if self.lint => report(Kind::Analyzed, None, None),
            Ok(FunctionResult::Compiled(_)) if self.skip_unannotated => {
                report(Kind::Skipped, Some("Missing opt-in directive"), None)
            }
            Ok(FunctionResult::Compiled(output)) => {
                report(Kind::Compiled, None, Some(slots(&output)));
                return Ok(Some(Compiled { output, gate: self.gate }));
            }
        }
        Ok(None)
    }
}
