//! Apply native output only after a root and all its outlined functions succeed.
use super::functions::FunctionKey;
use super::scopes::SwcScopes;
use super::statements::directive;
use super::{FunctionCompilationOutcome, LintResult};
use react_compiler_core::diagnostics::frontend_invariant;
use react_compiler_core::react_compiler_hir::{
    HirFunction, ReactFunctionType, environment::Environment,
};

use super::Settings;
use super::codegen::{self, Output};
use oxc_diagnostics::{Diagnostics, OxcDiagnostic};
use oxc_str::Ident;
use react_compiler_core::{
    diagnostics::should_panic,
    options::{CompilerOutputMode, PluginOptions, find_directive_disabling_memoization},
    pipeline::{self, FunctionResult, PipelineContext},
    program::{Compiled, FunctionPolicy},
    react_compiler_hir::environment::{
        CompiledEnvironmentTemplate, CompilerWorkspace, OutputMode, UidTable,
    },
    scope::SymbolNames,
};
use rustc_hash::{FxHashMap, FxHashSet};
use swc_common::comments::SingleThreadedComments;
use swc_common::{BytePos, DUMMY_SP as SP, Mark, SyntaxContext};
use swc_ecma_ast as js;
use swc_ecma_visit::{Visit, VisitMut, VisitMutWith, VisitWith};

/// Counts for the original roots considered before compilation finished or
/// aborted. Each recorded outcome contributes to exactly one count. Outlined
/// helpers and unselected functions are excluded.
#[must_use]
#[derive(Default)]
pub struct CompileReport {
    /// Successful rewrites, including functions with no cache slots.
    pub compiled: usize,
    /// Opt-outs, bailouts, analyzed roots, and edits discarded on a fatal error.
    pub skipped: usize,
    /// Total slots across all rewritten roots.
    pub memo_slots: u32,
    /// Fatal diagnostics discard all pending edits for this file.
    pub fatal: bool,
    pub diagnostics: Diagnostics,
}

#[derive(Default)]
pub(super) struct Names(pub(super) FxHashSet<swc_atoms::Atom>);
impl Visit for Names {
    fn visit_ident(&mut self, i: &js::Ident) {
        self.0.insert(i.sym.clone());
    }
}

impl SymbolNames for Names {
    fn has_symbol_name(&self, name: &str) -> bool {
        self.0.contains(&swc_atoms::Atom::from(name))
    }
}

#[derive(Default)]
struct Context {
    options: PluginOptions,
    report: CompileReport,
    // Roots have separate arenas. Keep only owned suffix counters across
    // roots so each outlined helper starts at the next unused candidate.
    next_counters: FxHashMap<String, u32>,
}

impl PipelineContext for Context {
    fn options(&self) -> &PluginOptions {
        &self.options
    }

    fn diagnostics(&mut self) -> &mut Diagnostics {
        &mut self.report.diagnostics
    }
    // Generated local names are confined to this root. Only outlined helpers
    // need to be reserved in subsequent roots.
    fn add_new_reference(&mut self, _: &str) {}
}

fn directives<'a>(
    iter: impl Iterator<Item = Option<&'a js::Str>>,
    options: &PluginOptions,
) -> (usize, bool) {
    let mut prefix = 0;
    let mut disabled = false;
    for literal in iter.map_while(|s| s) {
        // A lone surrogate cannot match a UTF-8 directive, but its string
        // literal still belongs to the prologue and counts for insertion.
        prefix += 1;
        let Some(text) = literal.value.as_str() else { continue };
        disabled |= find_directive_disabling_memoization(
            std::iter::once(text),
            options.custom_opt_out_directives.as_deref(),
        )
        .is_some();
    }
    (prefix, disabled)
}

fn runtime_import<'a>(item: &'a js::ModuleItem, runtime: &str) -> Option<&'a js::ImportDecl> {
    match item {
        js::ModuleItem::ModuleDecl(js::ModuleDecl::Import(import))
            if !import.type_only && import.src.value == runtime =>
        {
            Some(import)
        }
        _ => None,
    }
}

fn imports_cache(import: &js::ImportDecl) -> bool {
    import.specifiers.iter().any(|spec| match spec {
        js::ImportSpecifier::Named(spec) if !spec.is_type_only => match &spec.imported {
            Some(name) => name.atom().as_ref() == "c",
            None => spec.local.sym == "c",
        },
        _ => false,
    })
}

// Exercise explicit root selection independently of inference in parity tests.
#[cfg(test)]
pub(super) fn compile_components(
    program: &mut js::Program,
    file: &swc_common::SourceFile,
    unresolved_mark: Mark,
    top_level_mark: Mark,
    select: impl FnMut(u32) -> bool,
) -> Result<CompileReport, OxcDiagnostic> {
    compile_selected(
        Input::Transform(program),
        None,
        file,
        unresolved_mark,
        top_level_mark,
        PluginOptions::default(),
        None,
        Some(select),
    )
}

/// Compile a resolved JS, JSX, TS or TSX program. Pass the parser's comment
/// store for suppression handling and printing. On a fatal report neither
/// the program nor its comments have been modified. A rejected input or
/// invalid host configuration returns `Err`. Compilation diagnostics belong
/// to [`CompileReport`], including recoverable per-function failures.
pub fn compile(
    program: &mut js::Program,
    file: &swc_common::SourceFile,
    unresolved_mark: Mark,
    top_level_mark: Mark,
    options: PluginOptions,
    comments: Option<&SingleThreadedComments>,
) -> Result<CompileReport, OxcDiagnostic> {
    compile_selected(
        Input::Transform(program),
        None,
        file,
        unresolved_mark,
        top_level_mark,
        options,
        comments,
        None::<fn(u32) -> bool>,
    )
}

/// Append results for each selected original function, including bailouts and opt-outs.
pub fn compile_with_outcomes(
    program: &mut js::Program,
    file: &swc_common::SourceFile,
    unresolved_mark: Mark,
    top_level_mark: Mark,
    options: PluginOptions,
    comments: Option<&SingleThreadedComments>,
    outcomes: &mut Vec<FunctionCompilationOutcome>,
) -> Result<CompileReport, OxcDiagnostic> {
    let start = outcomes.len();
    let result = compile_selected(
        Input::Transform(program),
        Some(outcomes),
        file,
        unresolved_mark,
        top_level_mark,
        options,
        comments,
        None::<fn(u32) -> bool>,
    );
    match &result {
        Ok(report) if report.fatal => {
            FunctionCompilationOutcome::abort_file(&mut outcomes[start..])
        }
        Err(_) => outcomes.truncate(start),
        _ => {}
    }
    result
}

/// Validate a borrowed, resolved program without cloning or rewriting the AST.
pub fn lint(
    program: &js::Program,
    file: &swc_common::SourceFile,
    unresolved_mark: Mark,
    top_level_mark: Mark,
    mut options: PluginOptions,
    comments: Option<&SingleThreadedComments>,
) -> Result<LintResult, OxcDiagnostic> {
    options.no_emit = true;
    let report = compile_selected(
        Input::Lint(program),
        None,
        file,
        unresolved_mark,
        top_level_mark,
        options,
        comments,
        None::<fn(u32) -> bool>,
    )?;
    Ok(LintResult::new(report.diagnostics, report.fatal))
}

enum Input<'a> {
    Transform(&'a mut js::Program),
    Lint(&'a js::Program),
}

#[allow(clippy::too_many_arguments)]
fn compile_selected(
    input: Input<'_>,
    mut outcomes: Option<&mut Vec<FunctionCompilationOutcome>>,
    file: &swc_common::SourceFile,
    unresolved_mark: Mark,
    top_level_mark: Mark,
    mut options: PluginOptions,
    comments: Option<&SingleThreadedComments>,
    mut select: Option<impl FnMut(u32) -> bool>,
) -> Result<CompileReport, OxcDiagnostic> {
    let base = file.start_pos;
    let source = file.src.as_str();
    let program = match &input {
        Input::Transform(program) => &**program,
        Input::Lint(program) => *program,
    };
    if unresolved_mark == top_level_mark
        || [unresolved_mark, top_level_mark].contains(&Mark::root())
    {
        return Err(OxcDiagnostic::error("Expected distinct, non-root SWC resolver marks"));
    }
    // Source slices and reported offsets are relative to this file.
    // Reject a mismatched SourceMap entry before subtracting the base.
    let span = swc_common::Spanned::span(program);
    if !span.is_dummy() && (span.lo < base || span.hi > file.end_pos) {
        return Err(OxcDiagnostic::error("SWC program span is outside its source file"));
    }
    let (prefix, module_opt_out) = match program {
        js::Program::Script(script) => directives(script.body.iter().map(directive), &options),
        js::Program::Module(module) => {
            if module
                .body
                .iter()
                .filter_map(|i| runtime_import(i, options.target.runtime_module()))
                .any(imports_cache)
            {
                return Ok(CompileReport::default());
            }
            if let Some(diagnostics) = react_compiler_core::options::validate_imports(
                options.environment.validate_blocklisted_imports.as_deref(),
                module.body.iter().filter_map(|item| {
                    if let js::ModuleItem::ModuleDecl(js::ModuleDecl::Import(i)) = item {
                        Some((i.src.value.as_str()?, super::syntax::span(&*i.src, base.0)))
                    } else {
                        None
                    }
                }),
            ) {
                return Ok(CompileReport {
                    fatal: should_panic(&diagnostics, options.panic_threshold),
                    diagnostics,
                    ..Default::default()
                });
            }
            directives(
                module.body.iter().map(|item| match item {
                    js::ModuleItem::Stmt(stmt) => directive(stmt),
                    _ => None,
                }),
                &options,
            )
        }
    };
    super::imports::Runtime::validate(&options)?;
    if select.is_none() && !super::is_required(program, base.0, &options) {
        return Ok(CompileReport::default());
    }
    let top = SyntaxContext::empty().apply_mark(top_level_mark);
    let unresolved = SyntaxContext::empty().apply_mark(unresolved_mark);
    let mut names = Names::default();
    program.visit_with(&mut names);
    let mut references = super::gating::References::default();
    if options.gating.is_some() || options.dynamic_gating.is_some() {
        program.visit_with(&mut references);
    }
    let mut imports = super::imports::Imports::default();
    let features =
        super::imports::Runtime::prepare(&options, &mut names, &mut imports, source, &file.name);
    let mut runtime = String::from("_c");
    let mut suffix = 2;
    while names.has_symbol_name(&runtime) {
        runtime = format!("_c{suffix}");
        suffix += 1;
    }
    names.0.insert(runtime.as_str().into());
    let suppressions = super::comments::suppressions(comments, base, source.len(), &options);
    let explicit = select.is_some();
    let allocator = oxc_allocator::Allocator::default();
    let template = CompiledEnvironmentTemplate::for_file(
        std::mem::take(&mut options.environment),
        &allocator,
        false,
    );
    let settings = Settings {
        dynamic: options.dynamic_gating.clone(),
        mode: (!explicit).then_some(options.compilation_mode),
        output: CompilerOutputMode::from_opts(&options).into(),
        template: &template,
    };
    let file = File {
        emit: matches!(input, Input::Transform(_)),
        base,
        source,
        top,
        unresolved,
        features: &features,
        runtime: &runtime,
        template: &template,
        output_mode: settings.output,
    };
    let mut context = Context { options, ..Default::default() };
    let mut edits = Replacements { unresolved, ..Default::default() };
    let mut gates = super::gating::Gates::default();
    let mut helpers = Vec::new();
    let mut outlined_cache = false;
    let mut rewritten = Vec::new();
    super::lower_selected(
        program,
        base,
        source,
        settings,
        |offset| select.as_mut().is_none_or(|s| s(offset)),
        |_, root, scopes, ctx, result| {
            use super::functions::Root;
            if context.report.fatal {
                return;
            }
            let mut policy =
                FunctionPolicy::new(root.directives(base.0), &context.options, module_opt_out);
            let opted_out = policy.opted_out();
            let (mut function, mut private) = match root {
                Root::Declaration(f, _) => (f.ctxt, None),
                Root::Arrow(a) => (a.ctxt, None),
                Root::Expression(f) => (f.function.ctxt, f.ident.as_ref().map(|i| i.ctxt)),
            };
            if policy.gated() {
                function = super::gating::fresh(top);
                private = private.map(|_| super::gating::fresh(top));
            }
            let sibling = matches!(root, Root::Declaration(..));
            let helper_scope = match root {
                Root::Declaration(_, Some(id)) => id.ctxt,
                _ => top,
            };
            ctx.env.allow_outer_lexical_outlining = sibling;

            let result = policy.run(|| {
                suppressions.check(super::syntax::span(&root.span(), base.0))?;
                let hir = result?;
                if (explicit && hir.is_async) || hir.generator {
                    return Ok(FunctionResult::Skipped("async or generator component"));
                }
                if explicit && opted_out {
                    return Ok(FunctionResult::Skipped("opt-out directive"));
                }
                scopes.index_type_queries(ctx);
                file.run(
                    hir,
                    &mut ctx.env,
                    scopes,
                    &names,
                    &mut context,
                    Target { function, private, helper_scope },
                )
            });
            match policy.finish(
                result,
                Some(super::syntax::span(&root.span(), base.0)),
                || root.diagnostic_span(base.0),
                &mut context.report.diagnostics,
                outcomes.as_deref_mut(),
                |f| f.output.slots,
            ) {
                Ok(Some(Compiled {
                    output: Emission { mut output, mut outlined, components },
                    gate,
                })) => {
                    for helper in &outlined {
                        names.0.insert(helper.ident.sym.clone());
                    }
                    if !components.is_empty() {
                        match file.recompile(
                            &mut outlined,
                            components,
                            scopes,
                            &mut names,
                            &mut context,
                        ) {
                            Ok(cache) => outlined_cache |= cache,
                            Err(errors) => {
                                react_compiler_core::diagnostics::log_error(
                                    &errors,
                                    None,
                                    &mut context.report.diagnostics,
                                );
                                context.report.skipped += 1;
                                context.report.fatal = true;
                                return;
                            }
                        }
                    }
                    if !outlined.is_empty() {
                        let stmts = outlined.into_iter().map(|f| js::Stmt::Decl(js::Decl::Fn(f)));
                        if sibling {
                            // Repeated insertAfter calls anchor to the same declaration.
                            edits.siblings.insert(root.key(), stmts.rev().collect());
                        } else {
                            helpers.extend(stmts);
                        }
                    }
                    context.report.compiled += 1;
                    context.report.memo_slots += output.slots;
                    if let Some(gate) = gate {
                        let types = match root {
                            Root::Declaration(f, _) => &f.type_params,
                            Root::Expression(f) => &f.function.type_params,
                            Root::Arrow(a) => &a.type_params,
                        };
                        if let Some(types) = types {
                            super::typescript::erase_generics(&mut output.body, types, unresolved);
                        }
                        let local =
                            imports.reserve(&mut names, &gate.source, &gate.import_specifier_name);
                        gates.insert(
                            root,
                            js::Ident::new(local.into(), SP, top),
                            (function, private),
                            output,
                            &mut names,
                            &references,
                        );
                    } else {
                        if comments.is_some() && !root.span().is_dummy() {
                            rewritten.push((root.span(), root.key()));
                        }
                        edits.functions.insert(root.key(), output);
                    }
                }
                Ok(None) => context.report.skipped += 1,
                Err(_) => {
                    context.report.fatal = true;
                    context.report.skipped += 1;
                }
            }
        },
    )?;
    if context.report.fatal {
        context.report.skipped += context.report.compiled;
        context.report.compiled = 0;
        context.report.memo_slots = 0;
    } else if context.report.compiled != 0 {
        let Input::Transform(program) = input else { unreachable!("lint cannot produce edits") };
        if let Some(comments) = comments {
            rewritten.sort_unstable_by_key(|(s, _)| s.lo);
            super::comments::reattach(comments, &rewritten, &edits.functions);
        }
        if !edits.functions.is_empty() || !edits.siblings.is_empty() {
            program.visit_mut_with(&mut edits);
        }
        gates.apply(program);
        debug_assert!(
            edits.functions.is_empty() && edits.siblings.is_empty() && edits.pending.is_empty()
        );
        imports.apply(
            program,
            prefix,
            top,
            unresolved,
            (outlined_cache || context.report.memo_slots > 0)
                .then(|| (context.options.target.runtime_module(), runtime.as_str())),
        );
        match program {
            js::Program::Module(m) => m.body.extend(helpers.into_iter().map(js::ModuleItem::Stmt)),
            js::Program::Script(s) => s.body.extend(helpers),
        }
    }
    Ok(context.report)
}

struct File<'a> {
    emit: bool,
    base: BytePos,
    source: &'a str,
    top: SyntaxContext,
    unresolved: SyntaxContext,
    features: &'a super::imports::Runtime,
    runtime: &'a str,
    template: &'a CompiledEnvironmentTemplate<'a>,
    output_mode: OutputMode,
}
struct Target {
    function: SyntaxContext,
    private: Option<SyntaxContext>,
    helper_scope: SyntaxContext,
}
struct Emission {
    output: Output,
    outlined: Vec<js::FnDecl>,
    components: Vec<(usize, ReactFunctionType)>,
}

impl File<'_> {
    fn run<'a>(
        &self,
        hir: HirFunction<'a>,
        env: &mut Environment<'a>,
        scopes: &mut SwcScopes<'_>,
        names: &Names,
        context: &mut Context,
        target: Target,
    ) -> Result<FunctionResult<Emission>, Diagnostics> {
        let File { base, top, unresolved, features, runtime, .. } = *self;
        let Target { function, private, helper_scope } = target;
        env.memo_cache_name = Some(Ident::from_str_in(runtime, &env.allocator));
        if !self.emit || env.output_mode == OutputMode::Lint {
            return pipeline::run::<false, _>(
                hir,
                env,
                names,
                context,
                |_, _, _, _, _| unreachable!(),
            );
        }
        env.set_uid_table(UidTable {
            next_counters: std::mem::take(&mut context.next_counters),
            ..UidTable::default()
        });
        let result = pipeline::run::<true, _>(
            hir,
            env,
            names,
            context,
            |func, env, identifiers, fbt, opts| {
                let entries = env.take_outlined_functions();
                for entry in &entries {
                    if let Some(name) = entry.func.id {
                        scopes.external.insert(name.as_str().into(), helper_scope);
                    }
                }
                let bindings = codegen::Bindings {
                    base,
                    features,
                    top,
                    unresolved,
                    helper_scope,
                    scopes,
                    names,
                    fbt: &fbt,
                    options: opts,
                    locals: vec![
                        std::cell::Cell::new(SyntaxContext::empty());
                        env.identifiers.len()
                    ],
                };
                let mut output = codegen::generate(
                    func,
                    env,
                    identifiers,
                    Some(runtime),
                    &bindings,
                    function,
                    private,
                )?;
                let mut outlined = Vec::with_capacity(entries.len());
                let mut components = Vec::new();
                for entry in entries {
                    if let Some(kind) = entry.fn_type {
                        components.push((outlined.len(), kind));
                    }
                    bindings.outlined(&entry.func, env, &mut outlined)?;
                }
                outlined.append(&mut output.factories);
                Ok(Emission { output, outlined, components })
            },
        );
        context.next_counters = env.take_uid_table().unwrap().next_counters;
        result
    }

    // Match OXC's compile_outlined_functions. Re-lower only extracted JSX
    // components. Their SWC bindings are already resolved, so no extra
    // resolver or parser pass is needed. Visit children using a worklist.
    fn recompile(
        &self,
        helpers: &mut Vec<js::FnDecl>,
        components: Vec<(usize, ReactFunctionType)>,
        scopes: &mut SwcScopes<'_>,
        names: &mut Names,
        context: &mut Context,
    ) -> Result<bool, Diagnostics> {
        use super::functions::{self, Root};
        let mut queue = std::collections::VecDeque::from(components);
        let mut children = FxHashMap::default();
        let roots = 0..helpers.len();
        let mut cache = false;
        // The parent root still holds the file workspace during this queue.
        let mut workspace = CompilerWorkspace::new();
        while let Some((index, kind)) = queue.pop_front() {
            let helper = &mut helpers[index];
            let result = workspace.with_scratch(|arena, buffers| {
                let mut ctx = react_compiler_core::frontend::Context::from_template_and_buffers(
                    arena,
                    self.template,
                    buffers,
                );
                ctx.env.fn_type = kind;
                ctx.env.output_mode = self.output_mode;
                let mut local = SwcScopes::new(self.source);
                // Outlined components are lowered again in a fresh symbol table.
                // Their free references already carry the original resolver contexts.
                local.outlined_unresolved = Some(self.unresolved);
                local.external = std::mem::take(&mut scopes.external);
                let target = Target {
                    function: helper.function.ctxt,
                    private: None,
                    helper_scope: helper.ident.ctxt,
                };
                let result = (|| {
                    local
                        .index_captures(
                            Root::Declaration(&helper.function, Some(&helper.ident)),
                            self.base.0,
                            &mut ctx,
                        )
                        .map_err(frontend_invariant)?;
                    let function = functions::regular(
                        &local,
                        &helper.function,
                        Some(&helper.ident),
                        self.base.0,
                    )?;
                    let hir = ctx.lower(&local, function)?;
                    local.index_type_queries(&ctx);
                    self.run(hir, &mut ctx.env, &mut local, names, context, target)
                })();
                scopes.external = local.external;
                ctx.env.recycle_buffers(buffers);
                result
            });
            match result {
                Ok(FunctionResult::Compiled(Emission { output, outlined, components })) => {
                    cache |= output.slots != 0;
                    helper.function.params = output.params.into_iter().map(Into::into).collect();
                    helper.function.body = Some(output.body);
                    if !outlined.is_empty() {
                        let first = helpers.len();
                        for nested in &outlined {
                            names.0.insert(nested.ident.sym.clone());
                            scopes.external.insert(nested.ident.sym.clone(), nested.ident.ctxt);
                        }
                        helpers.extend(outlined);
                        children.insert(index, first..helpers.len());
                        queue.extend(components.into_iter().map(|(i, k)| (first + i, k)));
                    }
                }
                Err(errors) if should_panic(&errors, context.options.panic_threshold) => {
                    return Err(errors);
                }
                Err(errors) => react_compiler_core::diagnostics::log_error(
                    &errors,
                    None,
                    &mut context.report.diagnostics,
                ),
                Ok(_) => {}
            }
        }
        if !children.is_empty() {
            let mut nodes: Vec<_> = helpers.drain(..).map(Some).collect();
            let mut stack = roots.rev().collect::<Vec<_>>();
            while let Some(i) = stack.pop() {
                helpers.push(nodes[i].take().unwrap());
                if let Some(range) = children.remove(&i) {
                    stack.extend(range.rev());
                }
            }
        }
        Ok(cache)
    }
}

#[derive(Default)]
struct Replacements {
    unresolved: SyntaxContext,
    functions: FxHashMap<FunctionKey, Output>,
    siblings: FxHashMap<FunctionKey, Vec<js::Stmt>>,
    pending: Vec<js::Stmt>,
}

impl Replacements {
    // A declaration's helpers must stay in its lexical scope. Drain them
    // after the containing statement (including export wrappers). Expression
    // roots cannot have siblings and append their helpers at module scope.
    fn statements<T: VisitMutWith<Self> + From<js::Stmt>>(&mut self, items: &mut Vec<T>) {
        let mut insertions = Vec::new();
        for (index, item) in items.iter_mut().enumerate() {
            item.visit_mut_with(self);
            if !self.pending.is_empty() {
                insertions.push((index, std::mem::take(&mut self.pending)));
            }
        }
        if !insertions.is_empty() {
            let mut insertions = insertions.into_iter().peekable();
            let original = std::mem::take(items);
            items.reserve(original.len() + insertions.len());
            for (index, item) in original.into_iter().enumerate() {
                items.push(item);
                if let Some((_, helpers)) = insertions.next_if(|(i, _)| *i == index) {
                    items.extend(helpers.into_iter().map(T::from));
                }
            }
        }
    }
}

// Match the root walk in ModuleRoots. Nested functions belong to the
// replacement, and skipped functions keep every original syntax context.
impl VisitMut for Replacements {
    fn visit_mut_module_items(&mut self, items: &mut Vec<js::ModuleItem>) {
        self.statements(items);
    }
    fn visit_mut_stmts(&mut self, items: &mut Vec<js::Stmt>) {
        self.statements(items);
    }
    fn visit_mut_class(&mut self, _: &mut js::Class) {}
    fn visit_mut_ts_module_decl(&mut self, _: &mut js::TsModuleDecl) {}

    fn visit_mut_function(&mut self, f: &mut js::Function) {
        if let Some(mut out) = self.functions.remove(&FunctionKey::function(f)) {
            if out.slots > 0
                && let Some(types) = &f.type_params
            {
                super::typescript::erase_generics(&mut out.body, types, self.unresolved);
            }
            super::typescript::replace_params(f, out.params, out.slots == 0);
            f.body = Some(out.body);
        } else {
            f.visit_mut_children_with(self);
        }
        if let Some(helpers) = self.siblings.remove(&FunctionKey::function(f)) {
            self.pending = helpers;
        }
    }

    fn visit_mut_arrow_expr(&mut self, f: &mut js::ArrowExpr) {
        if let Some(mut out) = self.functions.remove(&FunctionKey::arrow(f)) {
            if out.slots > 0
                && let Some(types) = &f.type_params
            {
                super::typescript::erase_generics(&mut out.body, types, self.unresolved);
            }
            super::typescript::replace_arrow_params(f, out.params, out.slots == 0);
            *f.body = js::ArrowFunctionBody::FunctionBody(out.body);
        } else {
            f.visit_mut_children_with(self);
        }
    }
}
