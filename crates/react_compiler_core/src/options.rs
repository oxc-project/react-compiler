//! Compiler options.
//!
//! [`PluginOptions`] is the public configuration surface, mirroring the upstream
//! Babel plugin's options. String-valued options are modelled as enums here; the
//! `FromStr` impls map the upstream string spellings (used by the snapshot test
//! pragma parser) onto those enums.

use crate::diagnostics;
use oxc_diagnostics::Diagnostics;
use oxc_span::Span;
use oxc_syntax::{identifier::is_identifier_name, keyword::is_reserved_keyword};
use std::str::FromStr;

use crate::react_compiler_hir::environment_config::EnvironmentConfig;

/// Which functions the compiler considers for compilation.
///
/// Mirrors the upstream `compilationMode` option.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum CompilationMode {
    /// Compile functions inferred to be components or hooks (default).
    #[default]
    Infer,
    /// Compile only functions declared with component/hook syntax.
    Syntax,
    /// Compile only functions with an opt-in directive.
    Annotation,
    /// Compile every top-level function.
    All,
}

impl FromStr for CompilationMode {
    type Err = ();

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Ok(match s {
            "infer" => Self::Infer,
            "syntax" => Self::Syntax,
            "annotation" => Self::Annotation,
            "all" => Self::All,
            _ => return Err(()),
        })
    }
}

/// When a compiler error should escalate into a hard failure.
///
/// Mirrors the upstream `panicThreshold` option.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum PanicThreshold {
    /// Never fail; skip the offending function (default).
    #[default]
    None,
    /// Fail on critical errors only.
    CriticalErrors,
    /// Fail on any error.
    AllErrors,
}

impl FromStr for PanicThreshold {
    type Err = ();

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Ok(match s {
            "none" => Self::None,
            "critical_errors" => Self::CriticalErrors,
            "all_errors" => Self::AllErrors,
            _ => return Err(()),
        })
    }
}

/// Target configuration for the compiler
#[derive(Debug, Clone)]
pub enum CompilerTarget {
    /// Standard React version target
    Version(String), // "17", "18", "19"
    /// Meta-internal target with custom runtime module
    MetaInternal {
        kind: String, // "donotuse_meta_internal"
        runtime_module: String,
    },
}

impl Default for CompilerTarget {
    /// Targets React 19. (A field-carrying variant can't be a derived `#[default]`.)
    fn default() -> Self {
        CompilerTarget::Version("19".to_string())
    }
}

/// Feature-flag gating configuration (see the `gating` option).
#[derive(Debug, Clone)]
pub struct GatingConfig {
    /// Module the gating flag is imported from.
    pub source: String,
    /// Name of the imported flag that guards compiled functions at runtime.
    pub import_specifier_name: String,
}

/// Directive-driven gating configuration (see the `dynamic_gating` option).
#[derive(Debug, Clone)]
pub struct DynamicGatingConfig {
    /// Module the `"use memo if(<flag>)"` gate imports its flag from.
    pub source: String,
}

/// Options for the React Compiler, mirroring the upstream
/// `babel-plugin-react-compiler` plugin options.
#[derive(Debug, Clone)]
pub struct PluginOptions {
    /// Which functions the compiler attempts to compile. See [`CompilationMode`].
    pub compilation_mode: CompilationMode,

    /// When a compilation error aborts with a hard failure instead of leaving the
    /// offending function untouched. See [`PanicThreshold`].
    pub panic_threshold: PanicThreshold,

    /// React version (or Meta-internal runtime) the output targets. Selects which
    /// `react/compiler-runtime` module the memo-cache `c` helper is imported from.
    pub target: CompilerTarget,

    /// Feature-flag gating. When set, each compiled function is emitted *alongside*
    /// its original and guarded at runtime by the imported flag, so the optimized
    /// version only runs when the flag is on. Applies to original (not JSX-outlined)
    /// functions.
    pub gating: Option<GatingConfig>,

    /// Enables per-function gating via a `"use memo if(<flag>)"` body directive. A
    /// directive's flag takes precedence over `gating`.
    pub dynamic_gating: Option<DynamicGatingConfig>,

    /// Run for diagnostics only, without rewriting the program. Set by [`lint`];
    /// resolves to [`CompilerOutputMode::Lint`] when no `output_mode` is given.
    ///
    /// [`lint`]: crate::lint
    pub no_emit: bool,

    /// Requested output mode. Resolved together with `no_emit` by
    /// [`CompilerOutputMode::from_opts`]; `None` defaults to `Client` (or `Lint`
    /// when `no_emit` is set).
    pub output_mode: Option<CompilerOutputMode>,

    /// ESLint rule names whose `eslint-disable` comments make the compiler skip the
    /// function they cover. `None` uses the defaults (`react-hooks/exhaustive-deps`
    /// and `react-hooks/rules-of-hooks`); an empty list disables this behavior.
    /// Ignored when both `environment.validate_hooks_usage` and
    /// `environment.validate_exhaustive_memoization_dependencies` are enabled
    /// (the default), since the compiler then validates those rules itself.
    pub eslint_suppression_rules: Option<Vec<String>>,

    /// Whether Flow suppression comments (e.g. `$FlowFixMe`) likewise make the
    /// compiler skip the function they cover.
    pub flow_suppressions: bool,

    /// Compile a function even when it carries an opt-out directive
    /// (`"use no memo"` / `"use no forget"`), ignoring the opt-out.
    pub ignore_use_no_forget: bool,

    /// Additional directive strings that opt a function or module out of compilation,
    /// on top of the built-in `"use no memo"` / `"use no forget"`.
    pub custom_opt_out_directives: Option<Vec<String>>,

    /// In lint output mode, skip the reactive-scope passes for functions without
    /// `useMemo`/`useCallback`. Those passes only report `Todo` and `Invariant`
    /// diagnostics, so set this only when those diagnostics are not needed.
    pub lint_skip_reactive_scope_passes: bool,

    /// Compiler environment: feature flags, validation toggles, and custom hook/type
    /// definitions for the compilation passes. See [`EnvironmentConfig`].
    pub environment: EnvironmentConfig,
}

impl Default for PluginOptions {
    /// The compiler's standard defaults. Override fields with struct-update syntax:
    /// `PluginOptions { ..Default::default() }`.
    fn default() -> Self {
        PluginOptions {
            compilation_mode: CompilationMode::default(),
            panic_threshold: PanicThreshold::default(),
            target: CompilerTarget::default(),
            gating: None,
            dynamic_gating: None,
            no_emit: false,
            output_mode: None,
            eslint_suppression_rules: None,
            flow_suppressions: true,
            ignore_use_no_forget: false,
            custom_opt_out_directives: None,
            lint_skip_reactive_scope_passes: false,
            environment: EnvironmentConfig::default(),
        }
    }
}

/// The compiler's output mode: the requested [`PluginOptions::output_mode`], or the
/// value [`from_opts`](Self::from_opts) resolves from the options.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum CompilerOutputMode {
    /// Server-side rendering; enables SSR-specific optimizations.
    Ssr,
    /// Client rendering (the default).
    #[default]
    Client,
    /// Validate and report diagnostics only; the program is not rewritten.
    Lint,
}

impl FromStr for CompilerOutputMode {
    type Err = ();

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Ok(match s {
            "ssr" => Self::Ssr,
            "client" => Self::Client,
            "lint" => Self::Lint,
            _ => return Err(()),
        })
    }
}

impl CompilerOutputMode {
    pub fn from_opts(opts: &PluginOptions) -> Self {
        match opts.output_mode {
            Some(Self::Ssr) => Self::Ssr,
            Some(Self::Lint) => Self::Lint,
            _ if opts.no_emit => Self::Lint,
            _ => Self::Client,
        }
    }
}

/// Directives that opt a function out of memoization
const OPT_OUT_DIRECTIVES: &[&str] = &["use no forget", "use no memo"];

/// Check if any opt-out directive is present in the given directives.
pub fn find_directive_disabling_memoization<'a>(
    mut directives: impl Iterator<Item = &'a str>,
    custom_opt_out_directives: Option<&[String]>,
) -> Option<&'a str> {
    if let Some(custom_directives) = custom_opt_out_directives {
        directives.find(|d| custom_directives.iter().any(|c| c == d))
    } else {
        directives.find(|d| OPT_OUT_DIRECTIVES.contains(d))
    }
}

/// Result of a dynamic gating directive parse.
pub struct DynamicGatingResult<'a> {
    pub directive: &'a str,
    pub gating: GatingConfig,
}

/// Check for dynamic gating directives like `use memo if(identifier)`.
/// Returns the directive and gating config if found, or an error if malformed.
pub fn dynamic_gate<'a>(
    directives: impl IntoIterator<Item = (&'a str, Span)>,
    config: &DynamicGatingConfig,
) -> Result<Option<DynamicGatingResult<'a>>, Diagnostics> {
    let mut errors = Diagnostics::new();
    let mut matches = Vec::new();

    for (value, span) in directives {
        if let Some(ident) = parse_dynamic_gating_directive(value) {
            if is_valid_identifier(ident) {
                matches.push((value, ident, span));
            } else {
                errors.push(diagnostics::invalid_gating_directive(value, span));
            }
        }
    }

    if !errors.is_empty() {
        return Err(errors);
    }

    if matches.len() > 1 {
        let names: Vec<&str> = matches.iter().map(|(directive, _, _)| *directive).collect();
        let spans = matches.iter().map(|(_, _, span)| *span);
        return Err(Diagnostics::from(diagnostics::multiple_gating_directives(&names, spans)));
    }

    if matches.len() == 1 {
        Ok(Some(DynamicGatingResult {
            directive: matches[0].0,
            gating: GatingConfig {
                source: config.source.clone(),
                import_specifier_name: matches[0].1.to_owned(),
            },
        }))
    } else {
        Ok(None)
    }
}

/// Parse a `use memo if(<condition>)` directive, returning the condition.
/// Exact equivalent of the TS DYNAMIC_GATING_DIRECTIVE regex
/// `^use memo if\(([^\)]*)\)$`: the condition may not contain `)` and the
/// directive must end at the closing paren.
fn parse_dynamic_gating_directive(value: &str) -> Option<&str> {
    let condition = value.strip_circumfix("use memo if(", ')')?;
    if condition.contains(')') {
        return None;
    }
    Some(condition)
}

/// Check if a string is a valid JavaScript identifier that is not a reserved
/// word (matching Babel's `isValidIdentifier`).
fn is_valid_identifier(s: &str) -> bool {
    is_identifier_name(s) && !is_reserved_keyword(s)
}

impl CompilerTarget {
    pub fn runtime_module(&self) -> &str {
        match self {
            Self::Version(v) if matches!(v.as_str(), "17" | "18") => "react-compiler-runtime",
            Self::MetaInternal { runtime_module, .. } => runtime_module,
            _ => "react/compiler-runtime",
        }
    }
}

/// Validate module sources before building any per-function state.
pub fn validate_imports<'a>(
    blocked: Option<&[String]>,
    imports: impl Iterator<Item = (&'a str, Span)>,
) -> Option<Diagnostics> {
    let blocked = blocked.filter(|list| !list.is_empty())?;
    let restricted: rustc_hash::FxHashSet<_> = blocked.iter().map(String::as_str).collect();
    let mut errors = Diagnostics::new();
    for (source, span) in imports {
        if restricted.contains(source) {
            errors.push(diagnostics::blocklisted_import(source, span));
        }
    }
    (!errors.is_empty()).then_some(errors)
}
