// Copyright (c) Meta Platforms, Inc. and affiliates.
//
// This source code is licensed under the MIT license found in the
// LICENSE file in the root directory of this source tree.

//! Compilation pipeline for a single function.
use oxc_allocator::Allocator;
use oxc_diagnostics::Diagnostics;

use crate::react_compiler_hir::environment::{
    CompiledEnvironmentTemplate, CompilerWorkspace, Environment, EnvironmentBuffers, OutputMode,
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

struct ScratchResetGuard<'w>(&'w mut CompilerWorkspace);

impl Drop for ScratchResetGuard<'_> {
    fn drop(&mut self) {
        self.0.reset_scratch();
    }
}

/// Run the compilation pipeline on a single function.
///
/// Ephemeral HIR and `ReactiveFunction` allocations live in `workspace`'s
/// resettable scratch arena (reset before returning), so only surviving
/// emitted AST nodes are allocated in `ast.allocator()` (and 0 bytes in lint mode).
///
/// On failure, returns the diagnostics of the failed compilation attempt.
#[allow(clippy::too_many_arguments)]
pub fn compile_fn<'a, const EMIT: bool>(
    ast: &oxc_ast::builder::AstBuilder<'a>,
    func: &FunctionNode<'_, 'a>,
    scope: &ScopeResolver<'_>,
    fn_type: ReactFunctionType,
    mode: CompilerOutputMode,
    template: &CompiledEnvironmentTemplate<'_>,
    context: &mut ProgramContext<'a>,
    workspace: &mut CompilerWorkspace,
) -> Result<FunctionCompile<'a>, Diagnostics> {
    let guard = ScratchResetGuard(workspace);
    let (scratch, env_buffers) = guard.0.split_parts();
    compile_fn_in_scratch::<EMIT>(
        ast,
        func,
        scope,
        fn_type,
        mode,
        template,
        context,
        scratch,
        env_buffers,
    )
}

#[allow(clippy::too_many_arguments)]
fn compile_fn_in_scratch<'a: 'ir, 'tpl: 'ir, 'ir, const EMIT: bool>(
    ast: &oxc_ast::builder::AstBuilder<'a>,
    func: &FunctionNode<'_, 'a>,
    scope: &ScopeResolver<'_>,
    fn_type: ReactFunctionType,
    mode: CompilerOutputMode,
    template: &CompiledEnvironmentTemplate<'tpl>,
    context: &mut ProgramContext<'a>,
    scratch: &'ir Allocator,
    env_buffers: &mut EnvironmentBuffers,
) -> Result<FunctionCompile<'a>, Diagnostics> {
    let mut env = Environment::from_template_and_buffers(scratch, template, env_buffers);
    env.fn_type = fn_type;
    env.output_mode = mode.into();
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
    env.recycle_buffers(env_buffers);
    result
}

fn run_compile_fn<'a: 'ir, 'ir, const EMIT: bool>(
    ast: &oxc_ast::builder::AstBuilder<'a>,
    func: &FunctionNode<'_, 'a>,
    scope: &ScopeResolver<'_>,
    context: &mut ProgramContext<'a>,
    env: &mut Environment<'ir>,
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
