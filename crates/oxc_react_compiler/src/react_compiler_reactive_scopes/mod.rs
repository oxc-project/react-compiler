use react_compiler_core::codegen::{
    build_reactive_function, outline_captured_closures, prune_unused_labels, prune_unused_lvalues,
    rename_variables,
};
pub mod codegen_reactive_function;
pub use codegen_reactive_function::codegen_function;
