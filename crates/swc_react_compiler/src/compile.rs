//! Apply native output only after a root and all its outlined functions succeed.
use super::codegen::{self, Output};
use super::{Settings, comments::Suppressions};
use oxc_diagnostics::{Diagnostics, OxcDiagnostic};
use oxc_str::Ident;
use react_compiler_core::{
    diagnostics::should_panic,
    options::{
        CompilationMode, CompilerOutputMode, CompilerTarget, PluginOptions,
        find_directive_disabling_memoization,
    },
    pipeline::{self, FunctionResult, PipelineContext},
    react_compiler_hir::environment::{CompiledEnvironmentTemplate, OutputMode, UidTable},
    scope::SymbolNames,
};
use rustc_hash::{FxHashMap, FxHashSet};
use swc_common::comments::SingleThreadedComments;
use swc_common::{BytePos, DUMMY_SP as SP, Mark, SyntaxContext};
use swc_ecma_ast as js;
use swc_ecma_visit::{Visit, VisitMut, VisitMutWith, VisitWith};

/// Outcomes for selected component roots. Unselected roots and modules
/// with a file-level opt-out do not contribute to these counts.
#[derive(Default)]
pub struct CompileReport {
    /// Successful rewrites, including functions with no cache slots.
    pub compiled: usize,
    /// Opt-outs, unsupported roots, and functions with compilation errors.
    pub skipped: usize,
    /// Total slots across all rewritten roots.
    pub memo_slots: u32,
    /// Fatal diagnostics discard all pending edits for this file.
    pub fatal: bool,
    pub diagnostics: Diagnostics,
}

#[derive(Default)]
pub(super) struct Names(FxHashSet<swc_atoms::Atom>);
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

fn directive(item: &js::ModuleItem) -> Option<&str> {
    if let js::ModuleItem::Stmt(js::Stmt::Expr(e)) = item
        && let js::Expr::Lit(js::Lit::Str(s)) = &*e.expr
    {
        return s.value.as_str();
    }
    None
}

fn runtime_module(target: &CompilerTarget) -> &str {
    match target {
        CompilerTarget::Version(v) if matches!(v.as_str(), "17" | "18") => "react-compiler-runtime",
        CompilerTarget::MetaInternal { runtime_module, .. } => runtime_module,
        _ => "react/compiler-runtime",
    }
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

fn add_runtime(
    module: &mut js::Module,
    prefix: usize,
    runtime: &str,
    local: &str,
    top: SyntaxContext,
) {
    let spec = js::ImportSpecifier::Named(js::ImportNamedSpecifier {
        span: SP,
        local: js::Ident::new(local.into(), SP, top),
        imported: Some(js::ModuleExportName::Ident(js::Ident::new_no_ctxt("c".into(), SP))),
        is_type_only: false,
    });
    for item in &mut module.body {
        if let js::ModuleItem::ModuleDecl(js::ModuleDecl::Import(import)) = item
            && !import.type_only
            && import.src.value == runtime
            && import.with.is_none()
            && !import.specifiers.iter().any(|s| matches!(s, js::ImportSpecifier::Namespace(_)))
        {
            import.specifiers.push(spec);
            return;
        }
    }
    // SWC resolves a namespace export immediately following an import
    // as a top-level binding, even with no local value declaration.
    if let Some(js::ModuleItem::ModuleDecl(js::ModuleDecl::TsNamespaceExport(export))) =
        module.body.get_mut(prefix)
    {
        export.id.ctxt = top;
    }
    module.body.insert(
        prefix,
        js::ModuleItem::ModuleDecl(js::ModuleDecl::Import(js::ImportDecl {
            span: SP,
            specifiers: vec![spec],
            src: Box::new(runtime.into()),
            type_only: false,
            with: None,
            phase: Default::default(),
        })),
    );
}

/// Compile caller-selected component roots with default React 19 settings.
/// Pass a freshly parsed and resolved module. The predicate receives the same
/// byte offsets as `lower_program`. It is the caller's responsibility to select
/// components, since adding a cache hook to an ordinary function is unsafe.
///
/// Supply the same marks used to resolve the input and run in the same SWC
/// GLOBALS context. Output is resolved and ready for downstream transforms.
pub fn compile_components(
    program: &mut js::Program,
    base: BytePos,
    source: &str,
    unresolved_mark: Mark,
    top_level_mark: Mark,
    select: impl FnMut(u32) -> bool,
) -> Result<CompileReport, OxcDiagnostic> {
    compile_selected(
        program,
        base,
        source,
        unresolved_mark,
        top_level_mark,
        PluginOptions::default(),
        None,
        Some(select),
    )
}

/// Experimental equivalent of OXC's all-functions mode for resolved modules.
/// Only use on inputs where compiling every program-scope function is intended.
/// The resolver and source requirements are the same as for [`compile_components`].
pub fn compile_all(
    program: &mut js::Program,
    base: BytePos,
    source: &str,
    unresolved_mark: Mark,
    top_level_mark: Mark,
) -> Result<CompileReport, OxcDiagnostic> {
    compile_selected(
        program,
        base,
        source,
        unresolved_mark,
        top_level_mark,
        PluginOptions { compilation_mode: CompilationMode::All, ..Default::default() },
        None,
        None::<fn(u32) -> bool>,
    )
}

/// Compile a resolved JS, JSX, TS or TSX module. Pass the parser's comment
/// store for suppression handling and printing. On a fatal report neither
/// the program nor its comments have been modified.
pub fn compile(
    program: &mut js::Program,
    file: &swc_common::SourceFile,
    unresolved_mark: Mark,
    top_level_mark: Mark,
    options: PluginOptions,
    comments: Option<&SingleThreadedComments>,
) -> Result<CompileReport, OxcDiagnostic> {
    compile_selected(
        program,
        file.start_pos,
        &file.src,
        unresolved_mark,
        top_level_mark,
        options,
        comments,
        None::<fn(u32) -> bool>,
    )
}

#[allow(clippy::too_many_arguments)]
fn compile_selected(
    program: &mut js::Program,
    base: BytePos,
    source: &str,
    unresolved_mark: Mark,
    top_level_mark: Mark,
    mut options: PluginOptions,
    comments: Option<&SingleThreadedComments>,
    mut select: Option<impl FnMut(u32) -> bool>,
) -> Result<CompileReport, OxcDiagnostic> {
    let js::Program::Module(module) = program else {
        return Err(OxcDiagnostic::error("SWC emission requires an ES module"));
    };
    if options.gating.is_some()
        || options.dynamic_gating.is_some()
        || options.environment.enable_emit_hook_guards.is_some()
        || options.environment.enable_emit_instrument_forget.is_some()
        || options.environment.enable_reset_cache_on_source_file_changes == Some(true)
    {
        return Err(OxcDiagnostic::error(
            "SWC output does not support gating, hook guards, instrumentation or source hash resets",
        ));
    }
    if module
        .body
        .iter()
        .filter_map(|i| runtime_import(i, runtime_module(&options.target)))
        .any(imports_cache)
    {
        return Ok(CompileReport::default());
    }
    let prefix = module.body.iter().take_while(|i| directive(i).is_some()).count();
    if find_directive_disabling_memoization(
        module.body[..prefix].iter().filter_map(directive),
        options.custom_opt_out_directives.as_deref(),
    )
    .is_some()
    {
        return Ok(CompileReport::default());
    }
    if unresolved_mark == top_level_mark
        || [unresolved_mark, top_level_mark].contains(&Mark::root())
    {
        return Err(OxcDiagnostic::error("Expected distinct, non-root SWC resolver marks"));
    }
    let top = SyntaxContext::empty().apply_mark(top_level_mark);
    let unresolved = SyntaxContext::empty().apply_mark(unresolved_mark);
    let mut names = Names::default();
    program.visit_with(&mut names);
    let mut runtime = String::from("_c");
    let mut suffix = 2;
    while names.has_symbol_name(&runtime) {
        runtime = format!("_c{suffix}");
        suffix += 1;
    }
    names.0.insert(runtime.as_str().into());
    let suppressions = Suppressions::collect(comments, base, source.len(), &options);
    let explicit = select.is_some();
    let allocator = oxc_allocator::Allocator::default();
    let settings = Settings {
        mode: (!explicit).then_some(options.compilation_mode),
        output: match CompilerOutputMode::from_opts(&options) {
            CompilerOutputMode::Lint => OutputMode::Lint,
            CompilerOutputMode::Client => OutputMode::Client,
            CompilerOutputMode::Ssr => OutputMode::Ssr,
        },
        template: CompiledEnvironmentTemplate::for_file(
            std::mem::take(&mut options.environment),
            &allocator,
            false,
        ),
    };
    let mut context = Context { options, ..Default::default() };
    let mut edits = Replacements { unresolved, ..Default::default() };
    let mut helpers = Vec::new();
    let mut rewritten = Vec::new();
    super::lower_selected(
        program,
        base,
        source,
        settings,
        |offset| select.as_mut().is_none_or(|s| s(offset)),
        |offset, root, scopes, mut ctx, result| {
            use super::functions::Root;
            if context.report.fatal {
                return;
            }
            let opt_out = find_directive_disabling_memoization(
                root.directives(),
                context.options.custom_opt_out_directives.as_deref(),
            )
            .is_some();
            let opted_out = opt_out && !context.options.ignore_use_no_forget;
            let (function, private) = match root {
                Root::Declaration(f, _) => (f.ctxt, None),
                Root::Arrow(a) => (a.ctxt, None),
                Root::Expression(f) => (f.function.ctxt, f.ident.as_ref().map(|i| i.ctxt)),
            };
            let sibling = matches!(root, Root::Declaration(..));
            let helper_scope = match root {
                Root::Declaration(_, Some(id)) => id.ctxt,
                _ => top,
            };
            ctx.env.allow_outer_lexical_outlining = sibling;

            let compile = || {
                suppressions.check(root.span(), base)?;
                let hir = result?;
                if (explicit && hir.is_async) || hir.generator {
                    return Ok(FunctionResult::Skipped("async or generator component"));
                }
                if explicit && opted_out {
                    return Ok(FunctionResult::Skipped("opt-out directive"));
                }
                ctx.env.set_uid_table(UidTable::default());
                ctx.env.memo_cache_name = Some(Ident::from_str_in(&runtime, &ctx.env.allocator));
                if ctx.env.output_mode == OutputMode::Lint {
                    return pipeline::run::<false, _>(
                        hir,
                        &mut ctx.env,
                        &names,
                        &mut context,
                        |_, _, _, _, _| unreachable!(),
                    );
                }
                pipeline::run::<true, _>(
                    hir,
                    &mut ctx.env,
                    &names,
                    &mut context,
                    |func, env, identifiers, fbt, opts| {
                        let entries = env.take_outlined_functions();
                        for entry in &entries {
                            if let Some(name) = entry.func.id {
                                scopes.external.insert(name.as_str().into(), helper_scope);
                            }
                        }
                        let bindings = codegen::Bindings {
                            base,
                            types: &scopes.types,
                            source,
                            top,
                            unresolved,
                            helper_scope,
                            external: &scopes.external,
                            names: &names,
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
                            &runtime,
                            &bindings,
                            function,
                            private,
                        )?;
                        let mut outlined = Vec::with_capacity(entries.len());
                        for entry in entries {
                            bindings.outlined(&entry.func, env, &runtime, &mut outlined)?;
                        }
                        outlined.append(&mut output.factories);
                        Ok((output, outlined))
                    },
                )
            };
            match compile() {
                Ok(FunctionResult::Compiled((output, outlined))) if !opted_out => {
                    for helper in &outlined {
                        names.0.insert(helper.ident.sym.clone());
                    }
                    if !outlined.is_empty() {
                        let stmts = outlined.into_iter().map(|f| js::Stmt::Decl(js::Decl::Fn(f)));
                        if sibling {
                            // Repeated insertAfter calls anchor to the same declaration.
                            edits.siblings.insert(base.0 + offset, stmts.rev().collect());
                        } else {
                            helpers.extend(stmts.map(js::ModuleItem::Stmt));
                        }
                    }
                    context.report.compiled += 1;
                    context.report.memo_slots += output.slots;
                    if comments.is_some() {
                        rewritten.push(root.span());
                    }
                    edits.functions.insert(base.0 + offset, output);
                }
                Ok(_) => context.report.skipped += 1,
                Err(errors) => {
                    context.report.fatal =
                        !opt_out && should_panic(&errors, context.options.panic_threshold);
                    context.report.diagnostics.extend(errors);
                    context.report.skipped += 1;
                }
            }
        },
    )?;
    if context.report.fatal {
        context.report.compiled = 0;
        context.report.memo_slots = 0;
    } else if !edits.functions.is_empty() {
        if let Some(comments) = comments {
            rewritten.sort_unstable_by_key(|s| s.lo);
            super::comments::reattach(comments, &rewritten, &edits.functions);
        }
        program.visit_mut_with(&mut edits);
        debug_assert!(
            edits.functions.is_empty() && edits.siblings.is_empty() && edits.pending.is_empty()
        );
        let js::Program::Module(module) = program else { unreachable!() };
        if context.report.memo_slots > 0 {
            add_runtime(module, prefix, runtime_module(&context.options.target), &runtime, top);
        }
        module.body.extend(helpers);
    }
    Ok(context.report)
}

#[derive(Default)]
struct Replacements {
    unresolved: SyntaxContext,
    functions: FxHashMap<u32, Output>,
    siblings: FxHashMap<u32, Vec<js::Stmt>>,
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
        if let Some(mut out) = self.functions.remove(&f.span.lo.0) {
            if out.slots > 0
                && let Some(types) = &f.type_params
            {
                super::typescript::erase_generics(&mut out.body, types, self.unresolved);
            }
            super::typescript::replace_params(f, out.params, out.slots == 0);
            f.body = Some(out.body);
            if let Some(helpers) = self.siblings.remove(&f.span.lo.0) {
                self.pending = helpers;
            }
        } else {
            f.visit_mut_children_with(self);
        }
    }

    fn visit_mut_arrow_expr(&mut self, f: &mut js::ArrowExpr) {
        if let Some(mut out) = self.functions.remove(&f.span.lo.0) {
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
