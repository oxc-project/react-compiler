//! Verify canonical HIR at the same pipeline boundaries for both frontends.
use oxc_diagnostics::OxcDiagnostic;
use react_compiler_core::frontend::LowerInnerResult;
use react_compiler_core::react_compiler_hir::visitors::{
    each_terminal_all_successors, each_terminal_operand,
};
use react_compiler_core::react_compiler_hir::{
    HirFunction, Terminal, assert_consistent_identifiers, assert_terminal_preds_exist,
    assert_terminal_successors_exist, environment::Environment,
};
use react_compiler_core::testing::{eliminate_redundant_phi, enter_ssa, infer_types};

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
    env: &mut Environment<'a>,
    lowered: LowerInnerResult<'a>,
) -> Result<Snapshot, OxcDiagnostic> {
    let mut hir = match lowered {
        Ok(hir) => hir,
        Err(error) => {
            return Ok(Snapshot {
                hir: String::new(),
                diagnostics: std::mem::take(&mut env.errors),
                stopped: Some(error),
            });
        }
    };
    // Each resolver numbers symbols in its own declaration order. Canonicalize
    // by first use across the whole root, retaining aliasing and shadowing.
    use react_compiler_core::{react_compiler_hir::InstructionValue, scope::SymbolId};
    let mut symbols = rustc_hash::FxHashMap::default();
    for function in std::iter::once(&mut hir).chain(env.functions.iter_mut()) {
        for instruction in &mut function.instructions {
            if let InstructionValue::LoadGlobal { symbol: Some(id), .. }
            | InstructionValue::StoreGlobal { symbol: Some(id), .. } = &mut instruction.value
            {
                let next = SymbolId::new(symbols.len());
                *id = *symbols.entry(*id).or_insert(next);
            }
        }
    }
    for function in std::iter::once(&hir).chain(env.functions.iter()) {
        assert_consistent_identifiers(function, &env.identifiers)?;
        assert_terminal_successors_exist(function)?;
        assert_terminal_preds_exist(function)?;
    }
    let mut dump = snapshot(&hir, env);
    if let Err(error) = enter_ssa(&mut hir, env) {
        return Ok(Snapshot {
            hir: dump,
            diagnostics: std::mem::take(&mut env.errors),
            stopped: Some(error),
        });
    }
    eliminate_redundant_phi(&mut hir, env);
    for function in std::iter::once(&hir).chain(env.functions.iter()) {
        assert_consistent_identifiers(function, &env.identifiers)?;
        assert_terminal_successors_exist(function)?;
        assert_terminal_preds_exist(function)?;
    }
    infer_types(&mut hir, env)?;
    dump.push_str(&snapshot(&hir, env));
    Ok(Snapshot { hir: dump, diagnostics: std::mem::take(&mut env.errors), stopped: None })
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
