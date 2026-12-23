pub mod build_hir;
pub mod hir_builder;
pub mod identifier_loc_index;
use crate::react_compiler_hir::BindingKind;

/// Convert AST binding kind to HIR binding kind.
pub fn convert_binding_kind(kind: &crate::scope::BindingKind) -> BindingKind {
    match kind {
        crate::scope::BindingKind::Var => BindingKind::Var,
        crate::scope::BindingKind::Let => BindingKind::Let,
        crate::scope::BindingKind::Const => BindingKind::Const,
        crate::scope::BindingKind::Param => BindingKind::Param,
        crate::scope::BindingKind::Module => BindingKind::Module,
        crate::scope::BindingKind::Hoisted => BindingKind::Hoisted,
        crate::scope::BindingKind::Local => BindingKind::Local,
        crate::scope::BindingKind::Unknown => BindingKind::Unknown,
    }
}

pub use hir_builder::{
    cleanup_unreachable_terminals, create_temporary_place, mark_instruction_ids, mark_predecessors,
    reverse_postorder_blocks_in_place,
};
