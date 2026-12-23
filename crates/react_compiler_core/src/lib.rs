//! Shared HIR, lowering and React Compiler passes.

pub mod codegen;
pub mod diagnostics;
pub mod options;
pub mod pipeline;
pub mod react_compiler_hir;
pub mod react_compiler_inference;
pub mod react_compiler_lowering;
pub mod react_compiler_optimization;
pub mod react_compiler_reactive_scopes;
pub mod react_compiler_ssa;
pub mod react_compiler_typeinference;
pub mod react_compiler_utils;
pub mod react_compiler_validation;
pub mod scope;
pub mod suppression;

pub use react_compiler_hir::environment_config::EnvironmentConfig;
pub use react_compiler_utils::FxIndexMap;

pub mod frontend {
    pub use crate::react_compiler_hir::{
        FunctionDirective, FunctionExpressionType, InstructionValue, ObjectPropertyKey, Place,
        PrimitiveValue, RawTypeCategory, TemplateQuasi,
    };
    #[cfg(feature = "external_syntax")]
    pub use crate::react_compiler_lowering::build_hir::adapter::*;
    pub use crate::react_compiler_lowering::build_hir::syntax::{
        Call, ExprBuilder, Key, Member, Syntax, View,
    };
    pub use crate::react_compiler_lowering::build_hir::{
        aggregates, control_flow, jsx, lower_name_assignment, patterns, writes,
    };
    pub use crate::scope::{
        BindingKind, ImportBindingData, ImportBindingKind, ReferenceId, ScopeId, Scopes, SymbolId,
    };
}
