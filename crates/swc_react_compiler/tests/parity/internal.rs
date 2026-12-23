//! Tests needing private root selection and HIR access run in the library
//! test target. Public compile and lint behavior stays in the integration target.
#[path = "../common/bindings.rs"]
mod bindings;
mod codegen;
mod hir;
mod parser;

use react_compiler_test_support::snapshot::{self, module_files};
