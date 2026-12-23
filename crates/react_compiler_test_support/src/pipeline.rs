//! Shared checks for pass selection, control flow and lint diagnostics.
use crate::transform::Transform;
use oxc_span::SourceType;
use react_compiler_core::{
    CompilationMode, CompilerOutputMode, ExhaustiveEffectDepsMode, PluginOptions,
};

type Lint = fn(&str, PluginOptions) -> Vec<String>;

pub fn oxlint_options() -> PluginOptions {
    let mut opts = PluginOptions {
        compilation_mode: CompilationMode::Infer,
        output_mode: Some(CompilerOutputMode::Lint),
        lint_skip_reactive_scope_passes: true,
        ..PluginOptions::default()
    };
    opts.environment.validate_hooks_usage = true;
    opts.environment.validate_exhaustive_memoization_dependencies = true;
    opts.environment.validate_exhaustive_effect_dependencies = ExhaustiveEffectDepsMode::All;
    opts.environment.validate_ref_access_during_render = true;
    opts.environment.validate_no_set_state_in_render = true;
    opts.environment.validate_no_set_state_in_effects = true;
    opts.environment.validate_no_jsx_in_try_statements = true;
    opts.environment.validate_no_impure_functions_in_render = true;
    opts.environment.validate_static_components = true;
    opts.environment.validate_no_freezing_known_mutable_functions = true;
    opts.environment.validate_no_void_use_memo = true;
    opts.environment.validate_no_derived_computations_in_effects = true;
    opts.environment.validate_no_capitalized_calls = Some(vec!["AllowedHelper".to_owned()]);
    opts
}

fn run_compile_code(transform: Transform, source: &str) -> (Option<String>, Vec<String>, bool) {
    let result = transform(source, SourceType::tsx().with_module(true), PluginOptions::default());
    let messages = result.diagnostics.iter().map(|d| d.message.to_string()).collect();
    (result.changed.then_some(result.code), messages, result.fatal)
}

pub fn labeled_breaks_and_early_returns_preserve_rf_features(transform: Transform) {
    let src = r"
export function LabeledComponent(props: any) {
  let out = 0;
  outer: {
    if (props.skip) {
      break outer;
    }
    if (props.early) {
      return <span>early</span>;
    }
    out = props.value + 1;
  }
  return <div>{out}</div>;
}
";
    let (code, diags, fatal) = run_compile_code(transform, src);
    assert!(!fatal, "unexpected fatal error: {diags:?}");
    assert!(diags.is_empty(), "unexpected diagnostics: {diags:?}");
    let code = code.expect("expected component to compile");
    assert!(code.contains("_c("), "expected memoized output, got:\n{code}");
    assert!(!code.contains("outer:"), "unused label should still be pruned:\n{code}");
}

pub fn feature_gates_preserve_manual_memo_and_lint_validations(run_lint_messages: Lint) {
    let void_memo_src = r"
import { useMemo } from 'react';
export function VoidMemo(props: any) {
  useMemo(() => {
    console.log(props.x);
  }, [props.x]);
  return <div>{props.x}</div>;
}
";
    let msgs = run_lint_messages(void_memo_src, oxlint_options());
    assert!(!msgs.is_empty(), "useMemo returning void must still report a diagnostic");

    let aliased_memo_src = r"
import { useMemo as myMemo } from 'react';
export function AliasedMemo(props: any) {
  const val = myMemo(() => ({ a: props.x + 1 }), []);
  return <div>{val.a}</div>;
}
";
    let msgs = run_lint_messages(aliased_memo_src, oxlint_options());
    assert!(
        !msgs.is_empty(),
        "aliased useMemo with missing dependency must still trigger drop_manual_memoization + exhaustive deps"
    );

    let try_jsx_src = r"
export function TryJsx(props: any) {
  try {
    return <div>{props.a}</div>;
  } catch {
    return <span>fallback</span>;
  }
}
";
    let msgs = run_lint_messages(try_jsx_src, oxlint_options());
    assert!(!msgs.is_empty(), "JSX inside try must still be reported under lint");

    let cap_call_src = r"
export function CapCalls(props: any) {
  const okBuiltin = Array(props.n);
  const okAllowed = AllowedHelper(props.n);
  const bad = CustomWidget(props.n);
  return <div>{okBuiltin.length + okAllowed + bad}</div>;
}
";
    let msgs = run_lint_messages(cap_call_src, oxlint_options());
    assert_eq!(msgs.len(), 1, "expected exactly 1 capitalized-call diagnostic, got: {msgs:?}");
    assert!(
        msgs[0].contains("Capitalized") || msgs[0].contains("CustomWidget"),
        "unexpected diagnostic message: {msgs:?}"
    );
}

pub fn feature_gates_preserve_reassigned_locals_and_params_in_closures(run_lint_messages: Lint) {
    let local_reassign = r"
export function LocalReassign(props: any) {
  let x = props.a;
  const onClick = () => {
    x = 2;
  };
  return <button onClick={onClick}>{x}</button>;
}
";
    let msgs = run_lint_messages(local_reassign, oxlint_options());
    assert!(!msgs.is_empty(), "reassigned local in closure must still be flagged");

    let param_reassign = r"
export function ParamReassign(props: any) {
  const onClick = () => {
    props = { a: 1 };
  };
  return <button onClick={onClick}>{props.a}</button>;
}
";
    let msgs = run_lint_messages(param_reassign, oxlint_options());
    assert!(!msgs.is_empty(), "reassigned parameter in closure must still be flagged");
}

pub fn iife_inlining_and_unreachable_hoisted_fn_rpo_stay_sound(transform: Transform) {
    let iife_src = r"
export function WithIife(props: any) {
  const items = (() => {
    const arr = [];
    for (let i = 0; i < props.n; i++) {
      arr.push(i + props.base);
    }
    return arr;
  })();
  return <div>{items.length}</div>;
}
";
    let (code, diags, fatal) = run_compile_code(transform, iife_src);
    assert!(!fatal, "unexpected fatal error: {diags:?}");
    assert!(diags.is_empty(), "unexpected diagnostics: {diags:?}");
    assert!(code.is_some(), "IIFE component should compile cleanly");

    let unreachable_fn_src = r"
export function UnreachableHoisted(props: any) {
  return <div>{helper(props.a)}</div>;
  function helper(v: any) {
    return v + 1;
  }
}
";
    let (_code, diags, _fatal) = run_compile_code(transform, unreachable_fn_src);
    assert!(
        !diags.is_empty(),
        "unreachable block containing hoisted function must still report Todo diagnostic"
    );
}
