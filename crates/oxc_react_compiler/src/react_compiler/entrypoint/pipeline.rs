// Copyright (c) Meta Platforms, Inc. and affiliates.
//
// This source code is licensed under the MIT license found in the
// LICENSE file in the root directory of this source tree.

//! Compilation pipeline for a single function.
use oxc_allocator::GetAllocator;
use oxc_diagnostics::Diagnostics;

use crate::react_compiler_hir::environment::{
    CompiledEnvironmentTemplate, Environment, OutputMode,
};
use crate::react_compiler_lowering::FunctionNode;
use crate::react_compiler_lowering::lower;
use crate::react_compiler_reactive_scopes::codegen_function;
use crate::scope::*;

use super::compile_result::FunctionCompile;
use super::imports::ProgramContext;
use crate::options::{CompilerOutputMode, PluginOptions};
use crate::react_compiler_hir::ReactFunctionType;
use react_compiler_core::pipeline::{self, PipelineContext};

impl PipelineContext for ProgramContext<'_> {
    fn options(&self) -> &PluginOptions {
        &self.opts
    }
    fn diagnostics(&mut self) -> &mut Diagnostics {
        &mut self.diagnostics
    }
    fn add_new_reference(&mut self, name: &str) {
        self.add_new_reference_str(name);
    }
}

/// Run the compilation pipeline on a single function.
///
/// On failure, returns the diagnostics of the failed compilation attempt.
#[allow(clippy::too_many_arguments)]
pub fn compile_fn<'a, const EMIT: bool>(
    ast: &oxc_ast::builder::AstBuilder<'a>,
    func: &FunctionNode<'_, 'a>,
    scope: &ScopeResolver<'_>,
    fn_type: ReactFunctionType,
    mode: CompilerOutputMode,
    template: &CompiledEnvironmentTemplate<'a>,
    context: &mut ProgramContext<'a>,
) -> Result<FunctionCompile<'a>, Diagnostics> {
    let mut env = Environment::from_template(ast.allocator(), template);
    env.fn_type = fn_type;
    env.output_mode = match mode {
        CompilerOutputMode::Ssr => OutputMode::Ssr,
        CompilerOutputMode::Client => OutputMode::Client,
        CompilerOutputMode::Lint => OutputMode::Lint,
    };
    env.instrument_fn_name = context.instrument_fn_name;
    env.instrument_gating_name = context.instrument_gating_name;
    env.hook_guard_name = context.hook_guard_name;
    env.memo_cache_name = context.memo_cache_name;
    if EMIT {
        env.set_uid_table(context.take_uid_table());
    }

    let result = run_compile_fn::<EMIT>(ast, func, scope, context, &mut env);
    if EMIT && let Some(table) = env.take_uid_table() {
        context.put_uid_table(table);
    }
    result
}

fn run_compile_fn<'a, const EMIT: bool>(
    ast: &oxc_ast::builder::AstBuilder<'a>,
    func: &FunctionNode<'_, 'a>,
    scope: &ScopeResolver<'_>,
    context: &mut ProgramContext<'a>,
    env: &mut Environment<'a>,
) -> Result<FunctionCompile<'a>, Diagnostics> {
    let (hir, preserved) = lower(func, scope, env)?;
    let source_hash = context.source_hash;
    // An enclosing declaration cannot be renamed by the function pass. OXC
    // emits identifiers by spelling, so keep this root intact in that case.
    if EMIT && env.output_mode == OutputMode::Client {
        let shadowed = |name: &str| {
            hir.id.is_some_and(|id| id == name)
                || func
                    .scope_id()
                    .and_then(|scope_id| scope.scope_parent(scope_id))
                    .and_then(|parent| scope.find_binding(parent, name))
                    .is_some_and(|id| {
                        !scope.is_type_only_binding(id) && !scope.is_ambient_binding(id)
                    })
        };
        let flag = env
            .config
            .enable_emit_instrument_forget
            .as_ref()
            .and_then(|config| config.global_gating.as_deref());
        if shadowed("Symbol") || (hir.id.is_some() && flag.is_some_and(shadowed)) {
            return Ok(FunctionCompile::Skipped("Shadowed runtime global"));
        }
    }
    pipeline::run::<EMIT, _>(hir, env, scope, context, |function, env, names, fbt, opts| {
        codegen_function(ast, function, env, scope, &preserved, names, fbt, opts, source_hash)
    })
}
