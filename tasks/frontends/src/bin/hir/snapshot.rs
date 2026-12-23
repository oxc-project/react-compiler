//! Verify canonical HIR at the same pipeline boundaries for both frontends.
use oxc_diagnostics::OxcDiagnostic;
use react_compiler_core::react_compiler_hir::visitors::{
    each_terminal_all_successors, each_terminal_operand,
};
use react_compiler_core::react_compiler_hir::{
    HirFunction, Terminal, assert_consistent_identifiers, assert_terminal_preds_exist,
    assert_terminal_successors_exist, environment::Environment,
};
use react_compiler_core::react_compiler_lowering::build_hir::LowerInnerResult;
use react_compiler_core::react_compiler_ssa::{eliminate_redundant_phi, enter_ssa};
use react_compiler_core::react_compiler_typeinference::infer_types;

/// An early compiler bailout is compared separately from completed HIR.
/// Preserve the pre-SSA dump if the failure happened during SSA construction.
#[derive(Debug, PartialEq)]
pub struct Snapshot {
    pub hir: String,
    pub diagnostics: oxc_diagnostics::Diagnostics,
    pub stopped: Option<OxcDiagnostic>,
}

/// Exercise the same HIR invariants and downstream passes on both frontends.
pub fn check<'a>(
    mut environment: Environment<'a>,
    lowered: LowerInnerResult<'a>,
) -> Result<Snapshot, OxcDiagnostic> {
    let mut hir = match lowered {
        Ok(hir) => hir,
        Err(error) => {
            return Ok(Snapshot {
                hir: String::new(),
                diagnostics: environment.errors,
                stopped: Some(error),
            });
        }
    };
    let env = &mut environment;
    for function in std::iter::once(&hir).chain(env.functions.iter()) {
        assert_consistent_identifiers(function, &env.identifiers)?;
        assert_terminal_successors_exist(function)?;
        assert_terminal_preds_exist(function)?;
    }
    let mut dump = snapshot(&hir, env);
    if let Err(error) = enter_ssa(&mut hir, env) {
        return Ok(Snapshot { hir: dump, diagnostics: environment.errors, stopped: Some(error) });
    }
    eliminate_redundant_phi(&mut hir, env);
    for function in std::iter::once(&hir).chain(env.functions.iter()) {
        assert_consistent_identifiers(function, &env.identifiers)?;
        assert_terminal_successors_exist(function)?;
        assert_terminal_preds_exist(function)?;
    }
    infer_types(&mut hir, env)?;
    dump.push_str(&snapshot(&hir, env));
    Ok(Snapshot { hir: dump, diagnostics: environment.errors, stopped: None })
}
fn snapshot(hir: &HirFunction<'_>, env: &Environment<'_>) -> String {
    use std::fmt::Write;
    let mut dump = format!("skip={:?}\n{:#?}\n", env.skip_compilation_reason, env.identifiers);
    for function in std::iter::once(hir).chain(env.functions.iter()) {
        writeln!(dump, "{function:#?}").unwrap();
        // Terminal's Debug only shows its discriminant.
        for block in function.body.blocks.values() {
            let t = &block.terminal;
            match t {
                Terminal::Return { return_variant, .. } => {
                    write!(dump, "{return_variant:?} ").unwrap()
                }
                Terminal::Goto { variant, .. } => write!(dump, "{variant:?} ").unwrap(),
                Terminal::Optional { optional, .. } => {
                    write!(dump, "optional={optional} ").unwrap()
                }
                Terminal::If { consequent_span, alternate_span, .. } => {
                    write!(dump, "{consequent_span:?} {alternate_span:?} ").unwrap()
                }
                Terminal::Logical { operator, .. } => write!(dump, "{operator:?} ").unwrap(),
                Terminal::Switch { cases, .. } => write!(dump, "{cases:?} ").unwrap(),
                Terminal::Try { block_span, handler_binding, handler_span, .. } => {
                    write!(dump, "{block_span:?} {handler_binding:?} {handler_span:?} ").unwrap()
                }
                Terminal::Label { block_span, .. } => write!(dump, "{block_span:?} ").unwrap(),
                Terminal::ForOf { left_span, loop_block_span, .. }
                | Terminal::ForIn { left_span, loop_block_span, .. } => {
                    write!(dump, "{left_span:?} {loop_block_span:?} ").unwrap()
                }
                Terminal::While { loop_block_span, .. }
                | Terminal::DoWhile { loop_block_span, .. }
                | Terminal::For { loop_block_span, .. } => {
                    write!(dump, "{loop_block_span:?} ").unwrap()
                }
                _ => {}
            }
            writeln!(
                dump,
                "{:?} {:?} {:?} {:?}",
                t.evaluation_order(),
                t.span(),
                each_terminal_operand(t),
                each_terminal_all_successors(t)
            )
            .unwrap();
        }
    }
    dump
}
