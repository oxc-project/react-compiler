//! Apply native output only after a root and all its outlined functions succeed.
use super::codegen::{self, Output};
use oxc_diagnostics::{Diagnostics, OxcDiagnostic};
use oxc_str::Ident;
use react_compiler_core::{
    codegen::nested_function,
    options::{PluginOptions, find_directive_disabling_memoization},
    pipeline::{self, FunctionResult, PipelineContext},
    react_compiler_hir::environment::UidTable,
    react_compiler_reactive_scopes::rename_variables,
    scope::SymbolNames,
};
use rustc_hash::{FxHashMap, FxHashSet};
use swc_common::{BytePos, DUMMY_SP as SP, SyntaxContext};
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
    pub diagnostics: Diagnostics,
}

#[derive(Default)]
struct Names(FxHashSet<swc_atoms::Atom>);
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

fn runtime_import(local: &str) -> js::ModuleItem {
    let spec = js::ImportNamedSpecifier {
        span: SP,
        local: js::Ident::new_no_ctxt(local.into(), SP),
        imported: Some(js::ModuleExportName::Ident(js::Ident::new_no_ctxt("c".into(), SP))),
        is_type_only: false,
    };
    js::ModuleItem::ModuleDecl(js::ModuleDecl::Import(js::ImportDecl {
        span: SP,
        specifiers: vec![js::ImportSpecifier::Named(spec)],
        src: Box::new("react/compiler-runtime".into()),
        type_only: false,
        with: None,
        phase: Default::default(),
    }))
}

/// Compile caller-selected component roots with default React 19 settings.
/// Pass a freshly parsed and resolved JavaScript or JSX module. The predicate receives the same
/// byte offsets as `lower_program`. It is the caller's responsibility to select
/// components, since adding a cache hook to an ordinary function is unsafe.
///
/// A successful rewrite invalidates scope information. Run the SWC resolver
/// again before downstream transforms and apply the usual fixer before printing.
pub fn compile_components(
    program: &mut js::Program,
    base: BytePos,
    source: &str,
    select: impl FnMut(u32) -> bool,
) -> Result<CompileReport, OxcDiagnostic> {
    let js::Program::Module(module) = program else {
        return Err(OxcDiagnostic::error("SWC emission requires an ES module"));
    };
    let prefix = module.body.iter().take_while(|i| directive(i).is_some()).count();
    if find_directive_disabling_memoization(
        module.body[..prefix].iter().filter_map(directive),
        None,
    )
    .is_some()
    {
        return Ok(CompileReport::default());
    }
    let mut names = Names::default();
    program.visit_with(&mut names);
    let mut runtime = String::from("_c");
    let mut suffix = 2;
    while names.has_symbol_name(&runtime) {
        runtime = format!("_c{suffix}");
        suffix += 1;
    }
    names.0.insert(runtime.as_str().into());
    let mut context = Context::default();
    let mut edits = Replacements::default();
    let mut helpers = Vec::new();
    super::lower_selected(program, base, source, select, |offset, mut ctx, result| {
        let compile = || {
            let hir = result?;
            if hir.is_async || hir.generator {
                return Ok(FunctionResult::Skipped("async or generator component"));
            }
            let directives = hir.directives.iter().filter_map(|d| d.value.as_str());
            if find_directive_disabling_memoization(directives, None).is_some() {
                return Ok(FunctionResult::Skipped("opt-out directive"));
            }
            ctx.env.set_uid_table(UidTable::default());
            ctx.env.memo_cache_name = Some(Ident::from_str_in(&runtime, &ctx.env.allocator));
            pipeline::run::<true, _>(
                hir,
                &mut ctx.env,
                &names,
                &mut context,
                |func, env, identifiers, fbt, _| {
                    if !fbt.is_empty() {
                        return Err(OxcDiagnostic::error("SWC FBT emission is unsupported"));
                    }
                    let output = codegen::generate(func, env, identifiers, &runtime)?;
                    let mut outlined = Vec::new();
                    for entry in env.take_outlined_functions() {
                        let mut func = nested_function(&entry.func, env)?;
                        let identifiers = rename_variables(&mut func, env);
                        let name = func.id.ok_or_else(|| {
                            OxcDiagnostic::error("Missing outlined function name")
                        })?;
                        let inner = codegen::generate(&func, env, identifiers, &runtime)?;
                        if inner.slots != 0 {
                            return Err(OxcDiagnostic::error("Unsupported outlined memo cache"));
                        }
                        outlined.push(js::FnDecl {
                            ident: js::Ident::new_no_ctxt(name.as_str().into(), SP),
                            declare: false,
                            function: Box::new(js::Function {
                                params: inner.params.into_iter().map(Into::into).collect(),
                                body: Some(inner.body),
                                is_async: func.is_async,
                                is_generator: func.generator,
                                ..Default::default()
                            }),
                        });
                    }
                    Ok((output, outlined))
                },
            )
        };
        match compile() {
            Ok(FunctionResult::Compiled((output, outlined))) => {
                for helper in outlined {
                    names.0.insert(helper.ident.sym.clone());
                    helpers.push(js::ModuleItem::Stmt(js::Stmt::Decl(js::Decl::Fn(helper))));
                }
                context.report.compiled += 1;
                context.report.memo_slots += output.slots;
                edits.0.insert(base.0 + offset, output);
            }
            Ok(_) => context.report.skipped += 1,
            Err(errors) => {
                context.report.diagnostics.extend(errors);
                context.report.skipped += 1;
            }
        }
    })?;
    if !edits.0.is_empty() {
        program.visit_mut_with(&mut edits);
        debug_assert!(edits.0.is_empty());
        let js::Program::Module(module) = program else { unreachable!() };
        if context.report.memo_slots > 0 {
            module.body.insert(prefix, runtime_import(&runtime));
        }
        module.body.extend(helpers);
    }
    Ok(context.report)
}

#[derive(Default)]
struct Replacements(FxHashMap<u32, Output>);
impl VisitMut for Replacements {
    fn visit_mut_syntax_context(&mut self, ctxt: &mut SyntaxContext) {
        *ctxt = SyntaxContext::empty();
    }

    fn visit_mut_function(&mut self, f: &mut js::Function) {
        if let Some(out) = self.0.remove(&f.span.lo.0) {
            f.params = out.params.into_iter().map(Into::into).collect();
            f.body = Some(out.body);
        }
        f.visit_mut_children_with(self);
    }

    fn visit_mut_arrow_expr(&mut self, f: &mut js::ArrowExpr) {
        if let Some(out) = self.0.remove(&f.span.lo.0) {
            f.params = out.params;
            *f.body = js::ArrowFunctionBody::FunctionBody(out.body);
        }
        f.visit_mut_children_with(self);
    }
}
