//! Native SWC lowering and experimental component emission.
mod aggregates;
mod codegen;
mod comments;
mod compile;
mod discovery;
mod functions;
mod gating;
mod imports;
mod jsx;
mod patterns;
mod scopes;
mod statements;
mod syntax;
mod typescript;

pub use compile::{CompileReport, compile, compile_with_outcomes, lint};
pub use options::*;
pub use react_compiler_core::config as options;

#[cfg(test)]
#[path = "../tests/parity/internal.rs"]
mod parity;

use react_compiler_core::diagnostics::frontend_invariant;
use react_compiler_core::react_compiler_hir::{
    ReactFunctionType,
    environment::{CompiledEnvironmentTemplate, CompilerWorkspace, OutputMode},
};
pub use react_compiler_core::{
    diagnostics::{ErrorCategory, LintDiagnostic, LintResult},
    pipeline::{FunctionCompilationOutcome, FunctionCompilationOutcomeKind},
};

#[cfg(test)]
use oxc_allocator::Allocator;
use oxc_diagnostics::OxcDiagnostic;
use react_compiler_core::frontend::LowerInnerResult;
use react_compiler_core::frontend::{BindingKind, Context};
use swc_ecma_ast as swc;
use swc_ecma_visit::{Visit, VisitWith};

use functions::Root;
use scopes::{ROOT, SwcScopes};
use std::ops::ControlFlow;

// The resolver's syntax contexts already distinguish shadowed names.
// Index runtime bindings outside the selected functions before lowering any
// root, including declarations inside top-level branches and loop heads.
#[derive(Clone, Copy)]
enum Region {
    Module,
    Block,
    Function,
}

struct OuterBindings<'s, 'a> {
    region: Region,
    scopes: &'s mut SwcScopes<'a>,
    error: Option<&'static str>,
}

impl OuterBindings<'_, '_> {
    fn enclosing(&mut self, root: Root<'_>) {
        let function = match root {
            Root::Arrow(a) => {
                for pat in &a.params {
                    self.pattern(pat, BindingKind::Param);
                }
                a.body.visit_with(self);
                return;
            }
            Root::Expression(f) => {
                if let Some(id) = &f.ident {
                    self.bind(id, BindingKind::Local);
                }
                &f.function
            }
            Root::Declaration(f, _) => f,
        };
        for p in &function.params {
            self.pattern(&p.pat, BindingKind::Param);
        }
        function.body.visit_with(self);
    }

    fn bind(&mut self, id: &swc::Ident, kind: BindingKind) {
        if matches!(self.region, Region::Function)
            || (matches!(self.region, Region::Block) && kind != BindingKind::Var)
        {
            self.scopes.enclosing.insert(id.to_id());
        } else if let Err(error) = self.scopes.bind(id, ROOT, kind) {
            self.error = Some(error);
        }
    }
    fn variables(&mut self, decls: &[swc::VarDeclarator], kind: BindingKind) {
        for d in decls {
            self.pattern(&d.name, kind);
        }
    }
    fn pattern(&mut self, pat: &swc::Pat, kind: BindingKind) {
        pat.visit_with(&mut scopes::Bindings(|id: &swc::Ident| self.bind(id, kind)));
    }
}

impl Visit for OuterBindings<'_, '_> {
    // Nested statements can declare block-scoped bindings, but var still
    // belongs to the enclosing function or module. Index before discovery
    // so references to later declarations also keep their resolver identity.
    fn visit_stmt(&mut self, stmt: &swc::Stmt) {
        let parent = self.region;
        if matches!(parent, Region::Module) && !matches!(stmt, swc::Stmt::Decl(_)) {
            self.region = Region::Block;
        }
        stmt.visit_children_with(self);
        self.region = parent;
    }
    fn visit_expr(&mut self, _: &swc::Expr) {}
    fn visit_ts_module_decl(&mut self, module: &swc::TsModuleDecl) {
        if let swc::TsModuleName::Ident(id) = &module.id
            && !module.declare
            && !self.scopes.has_binding(id)
        {
            self.bind(id, BindingKind::Local);
        }
    }
    fn visit_ts_enum_decl(&mut self, decl: &swc::TsEnumDecl) {
        if !decl.declare && !self.scopes.has_binding(&decl.id) {
            self.bind(&decl.id, BindingKind::Local);
        }
    }
    fn visit_class_decl(&mut self, c: &swc::ClassDecl) {
        if !c.declare {
            self.bind(&c.ident, BindingKind::Local);
        }
    }
    fn visit_fn_decl(&mut self, f: &swc::FnDecl) {
        if f.function.body.is_some() {
            self.bind(&f.ident, BindingKind::Hoisted);
        }
    }
    fn visit_export_default_decl(&mut self, d: &swc::ExportDefaultDecl) {
        match &d.decl {
            swc::DefaultDecl::Fn(f) if let Some(id) = &f.ident => {
                self.bind(id, BindingKind::Hoisted)
            }
            swc::DefaultDecl::Class(c) if let Some(id) = &c.ident => {
                self.bind(id, BindingKind::Local)
            }
            _ => {}
        }
    }
    fn visit_var_decl(&mut self, v: &swc::VarDecl) {
        if !v.declare {
            self.variables(
                &v.decls,
                match v.kind {
                    swc::VarDeclKind::Const => BindingKind::Const,
                    swc::VarDeclKind::Let => BindingKind::Let,
                    swc::VarDeclKind::Var => BindingKind::Var,
                },
            );
        }
    }
    fn visit_using_decl(&mut self, v: &swc::UsingDecl) {
        self.variables(&v.decls, BindingKind::Const);
    }
    fn visit_catch_clause(&mut self, c: &swc::CatchClause) {
        if let Some(p) = &c.param {
            self.pattern(p, BindingKind::Let);
        }
        c.body.visit_with(self);
    }
}

struct Settings<'a> {
    mode: Option<CompilationMode>,
    dynamic: Option<options::DynamicGatingConfig>,
    output: OutputMode,
    template: &'a CompiledEnvironmentTemplate<'a>,
}

enum RootEvent {
    Enclosing,
    Selected(u32, ReactFunctionType),
}

// Reuse the same visitor for SWC's fast check and for lowering. The probe
// stops at the first selected root and needs no binding or capture tables.
struct ModuleRoots<'a, F, S> {
    base: u32,
    mode: Option<CompilationMode>,
    dynamic: Option<&'a options::DynamicGatingConfig>,
    done: bool,
    visit: F,
    select: S,
}

impl<F: FnMut(Root<'_>, RootEvent) -> ControlFlow<()>, S: FnMut(u32) -> bool>
    ModuleRoots<'_, F, S>
{
    fn direct(&mut self, init: &swc::Expr, name: Option<&str>, wrapper: bool) -> bool {
        let init = if wrapper { typescript::unwrap_expression(init) } else { init.unwrap_parens() };
        match init {
            swc::Expr::Arrow(a) => self.candidate(Root::Arrow(a), name, wrapper),
            swc::Expr::Fn(f) => self.candidate(Root::Expression(f), name, wrapper),
            _ => return false,
        }
        true
    }
    fn root(&mut self, root: Root<'_>) {
        self.candidate(root, None, false);
    }
    fn nested(&mut self, root: Root<'_>) {
        if self.done {
            return;
        }
        if (self.visit)(root, RootEvent::Enclosing).is_break() {
            self.done = true;
            return;
        }
        match root {
            Root::Arrow(a) => a.visit_children_with(self),
            Root::Expression(f) => f.function.visit_children_with(self),
            Root::Declaration(f, _) => f.visit_children_with(self),
        }
    }

    fn method(&mut self, key: &swc::PropName, f: &swc::Function) {
        if self.mode.is_some_and(|m| m != CompilationMode::All) {
            key.visit_with(self);
            self.nested(Root::Declaration(f, None));
        }
    }
    fn candidate(&mut self, root: Root<'_>, name: Option<&str>, wrapper: bool) {
        if self.done {
            return;
        }
        let offset = syntax::span(&root.span(), self.base).start;
        if !(self.select)(offset) {
            return;
        }
        let kind = if let Some(mode) = self.mode {
            let name = match root {
                Root::Declaration(_, id) => id.map(|i| i.sym.as_ref()),
                _ => name,
            };
            let Some(kind) = react_compiler_core::program::select_function(
                mode,
                react_compiler_core::program::has_opt_in(self.dynamic, root.directives(self.base)),
                name,
                wrapper,
                || discovery::valid_params(root),
                |_| discovery::inspect_candidate(root),
            ) else {
                // An unselected function may still contain a component or hook.
                self.nested(root);
                return;
            };
            kind
        } else {
            ReactFunctionType::Component
        };
        self.done = (self.visit)(root, RootEvent::Selected(offset, kind)).is_break();
    }
}

// A top-level statement can contain a root in its condition, initializer
// or body. Stop at each function, including callbacks and IIFEs.
impl<F: FnMut(Root<'_>, RootEvent) -> ControlFlow<()>, S: FnMut(u32) -> bool> Visit
    for ModuleRoots<'_, F, S>
{
    fn visit_class(&mut self, _: &swc::Class) {}
    fn visit_ts_module_decl(&mut self, _: &swc::TsModuleDecl) {}
    fn visit_method_prop(&mut self, method: &swc::MethodProp) {
        self.method(&method.key, &method.function);
    }
    fn visit_setter_prop(&mut self, prop: &swc::SetterProp) {
        self.method(&prop.key, &prop.function);
    }
    fn visit_getter_prop(&mut self, prop: &swc::GetterProp) {
        self.method(&prop.key, &prop.function);
    }
    // All-functions mode follows OXC's program-scope restriction. The
    // explicit selector and the HIR runner keep their wider traversal.
    fn visit_module_items(&mut self, items: &[swc::ModuleItem]) {
        for item in items {
            if self.done {
                break;
            }
            item.visit_with(self);
        }
    }
    fn visit_stmts(&mut self, stmts: &[swc::Stmt]) {
        for stmt in stmts {
            if self.done {
                break;
            }
            stmt.visit_with(self);
        }
    }
    fn visit_stmt(&mut self, stmt: &swc::Stmt) {
        if self.mode == Some(CompilationMode::All)
            && matches!(
                stmt,
                swc::Stmt::Block(_)
                    | swc::Stmt::For(_)
                    | swc::Stmt::ForIn(_)
                    | swc::Stmt::ForOf(_)
                    | swc::Stmt::While(_)
                    | swc::Stmt::DoWhile(_)
                    | swc::Stmt::Switch(_)
            )
        {
            return;
        }
        stmt.visit_children_with(self);
    }
    fn visit_assign_expr(&mut self, expr: &swc::AssignExpr) {
        // The all-mode discovery walk only checks the RHS for candidates.
        if self.mode.is_some() {
            expr.right.visit_with(self);
        } else {
            expr.visit_children_with(self);
        }
    }
    fn visit_assign_pat_prop(&mut self, prop: &swc::AssignPatProp) {
        if self.mode != Some(CompilationMode::All) {
            prop.visit_children_with(self);
        }
    }
    fn visit_var_declarator(&mut self, var: &swc::VarDeclarator) {
        if self.mode.is_none() {
            var.visit_children_with(self);
            return;
        }
        // Like OXC's discovery walk, only inspect the initializer, not
        // functions inside a destructuring pattern's default values.
        if let Some(init) = &var.init {
            if let swc::Pat::Ident(id) = &var.name
                && self.direct(init, Some(&id.sym), false)
            {
                return;
            }
            init.visit_with(self);
        }
    }
    fn visit_call_expr(&mut self, call: &swc::CallExpr) {
        if self.mode.is_some() && discovery::wrapper(call) {
            for arg in &call.args {
                if !self.direct(&arg.expr, None, true) {
                    arg.visit_with(self);
                }
            }
        } else {
            call.visit_children_with(self);
        }
    }
    fn visit_arrow_expr(&mut self, a: &swc::ArrowExpr) {
        self.root(Root::Arrow(a));
    }
    fn visit_fn_expr(&mut self, f: &swc::FnExpr) {
        self.root(Root::Expression(f));
    }
    fn visit_fn_decl(&mut self, f: &swc::FnDecl) {
        if f.function.body.is_some() {
            self.root(Root::Declaration(&f.function, Some(&f.ident)));
        }
    }
    fn visit_export_default_decl(&mut self, d: &swc::ExportDefaultDecl) {
        if let swc::DefaultDecl::Fn(f) = &d.decl
            && f.function.body.is_some()
        {
            self.root(Root::Declaration(&f.function, f.ident.as_ref()));
        }
    }
}

/// Like SWC's react_compiler::fast_check, inspect the host AST. A prior
/// transform may have inserted hooks or JSX absent from the source text.
fn is_required(program: &swc::Program, base: u32, options: &PluginOptions) -> bool {
    let mut probe = ModuleRoots {
        base,
        mode: Some(options.compilation_mode),
        dynamic: options.dynamic_gating.as_ref(),
        done: false,
        select: |_| true,
        visit: |_: Root<'_>, event| match event {
            RootEvent::Enclosing => ControlFlow::Continue(()),
            RootEvent::Selected(..) => ControlFlow::Break(()),
        },
    };
    program.visit_with(&mut probe);
    probe.done
}

/// Visit each outer function root in a program after SWC's resolver has run.
/// Supply the original source and its `SourceFile::start_pos`. The callback
/// receives the file-relative start offset, lowering environment and HIR
/// (or a per-function bailout). Nested functions live in the same environment.
/// The arena is reset after each callback. A file can have zero roots.
#[cfg(test)]
fn lower_program(
    program: &swc::Program,
    base: swc_common::BytePos,
    source: &str,
    mut visit: impl for<'a> FnMut(u32, &mut Context<'a>, LowerInnerResult<'a>),
) -> Result<(), OxcDiagnostic> {
    let allocator = Allocator::default();
    lower_selected(
        program,
        base,
        source,
        Settings {
            mode: None,
            dynamic: None,
            output: OutputMode::Client,
            template: &CompiledEnvironmentTemplate::for_file(Default::default(), &allocator, false),
        },
        |_| true,
        |offset, _, _, ctx, hir| visit(offset, ctx, hir),
    )
}

fn lower_selected(
    program: &swc::Program,
    base: swc_common::BytePos,
    source: &str,
    settings: Settings<'_>,
    select: impl FnMut(u32) -> bool,
    mut visit: impl for<'a> FnMut(
        u32,
        Root<'_>,
        &mut SwcScopes<'_>,
        &mut Context<'a>,
        LowerInnerResult<'a>,
    ),
) -> Result<(), OxcDiagnostic> {
    use swc::{ModuleDecl as M, ModuleItem};
    let mut scopes = SwcScopes::new(source);
    if let swc::Program::Module(module) = program {
        for item in &module.body {
            match item {
                ModuleItem::ModuleDecl(M::Import(i)) => {
                    scopes.import(i).map_err(OxcDiagnostic::error)?
                }
                ModuleItem::ModuleDecl(M::TsImportEquals(i)) if !i.is_type_only => {
                    scopes.bind(&i.id, ROOT, BindingKind::Module).map_err(OxcDiagnostic::error)?;
                }
                _ => {}
            }
        }
    }
    let mut bindings = OuterBindings { region: Region::Module, scopes: &mut scopes, error: None };
    program.visit_with(&mut bindings);
    if let Some(error) = bindings.error {
        return Err(OxcDiagnostic::error(error));
    }

    let base = base.0;
    CompilerWorkspace::with(|workspace| {
        program.visit_with(&mut ModuleRoots {
            base,
            mode: settings.mode,
            dynamic: settings.dynamic.as_ref(),
            done: false,
            select,
            visit: |root: Root<'_>, event| {
                let scopes = &mut scopes;
                let RootEvent::Selected(offset, kind) = event else {
                    OuterBindings { scopes, region: Region::Function, error: None }.enclosing(root);
                    return ControlFlow::Continue(());
                };
                workspace.with_scratch(|arena, buffers| {
                    let mut ctx =
                        Context::from_template_and_buffers(arena, settings.template, buffers);
                    ctx.env.fn_type = kind;
                    ctx.env.output_mode = settings.output;
                    let hir = (|| {
                        scopes.index_captures(root, base, &mut ctx).map_err(frontend_invariant)?;
                        match root {
                            Root::Arrow(a) => ctx.lower(scopes, functions::arrow(scopes, a, base)),
                            Root::Declaration(f, id) => {
                                ctx.lower(scopes, functions::regular(scopes, f, id, base)?)
                            }
                            Root::Expression(f) => ctx.lower(
                                scopes,
                                functions::regular(scopes, &f.function, f.ident.as_ref(), base)?,
                            ),
                        }
                    })();
                    visit(offset, root, scopes, &mut ctx, hir);
                    ctx.env.recycle_buffers(buffers);
                });
                scopes.clear_function();
                ControlFlow::Continue(())
            },
        })
    });
    Ok(())
}
