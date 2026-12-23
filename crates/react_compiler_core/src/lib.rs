//! Shared HIR, lowering and React Compiler passes.

pub mod codegen;
pub mod diagnostics;
pub mod options;
pub mod pipeline;
pub mod program;
pub mod react_compiler_hir;
mod react_compiler_inference;
pub mod react_compiler_lowering;
mod react_compiler_optimization;
mod react_compiler_reactive_scopes;
mod react_compiler_ssa;
mod react_compiler_typeinference;
mod react_compiler_utils;
mod react_compiler_validation;
pub mod scope;
pub mod suppression;

/// Host configuration shared by both frontend crates.
pub mod config {
    pub use crate::options::{
        CompilationMode, CompilerOutputMode, CompilerTarget, DynamicGatingConfig, GatingConfig,
        PanicThreshold, PluginOptions,
    };
    pub use crate::react_compiler_hir::Effect;
    pub use crate::react_compiler_hir::environment_config::{
        EnvironmentConfig, ExhaustiveEffectDepsMode, ExternalFunctionConfig, HookConfig,
        InstrumentationConfig,
    };
    pub use crate::react_compiler_hir::type_config::{
        AliasingEffectConfig, AliasingSignatureConfig, ApplyArgConfig, BuiltInTypeRef,
        FunctionTypeConfig, HookTypeConfig, ObjectTypeConfig, TypeConfig, TypeReferenceConfig,
        ValueKind, ValueReason,
    };
    pub use crate::react_compiler_utils::FxIndexMap;
}
pub use config::*;

#[cfg(feature = "internal_testing")]
#[doc(hidden)]
pub mod testing {
    pub use crate::react_compiler_ssa::{eliminate_redundant_phi, enter_ssa};
    pub use crate::react_compiler_typeinference::infer_types;
}

pub mod frontend {
    pub use crate::react_compiler_hir::{
        FunctionDirective, FunctionExpressionType, InstructionValue, ObjectPropertyKey, Place,
        PrimitiveValue, RawTypeCategory, TemplateQuasi,
    };
    pub use crate::react_compiler_lowering::build_hir::LowerInnerResult;
    pub use crate::react_compiler_lowering::build_hir::adapter::*;
    pub use crate::react_compiler_lowering::build_hir::syntax::{
        Call, ExprBuilder, Key, Member, Syntax, View,
    };
    pub use crate::react_compiler_lowering::build_hir::{
        aggregates, control_flow, jsx, lower_name_assignment, patterns, writes,
    };
    pub use crate::react_compiler_utils::FxIndexSet;
    pub use crate::scope::{
        BindingKind, ImportBindingData, ImportBindingKind, ReferenceId, ScopeId, Scopes, SymbolId,
    };
}
