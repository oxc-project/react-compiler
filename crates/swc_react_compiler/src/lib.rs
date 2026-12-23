//! Native SWC lowering and experimental component emission.
mod aggregates;
mod codegen;
mod compile;
mod discovery;
mod functions;
mod jsx;
mod patterns;
mod scopes;
mod statements;
mod syntax;
mod typescript;

pub use compile::{CompileReport, compile_all, compile_components};

use oxc_allocator::Allocator;
use oxc_diagnostics::OxcDiagnostic;
use react_compiler_core::frontend::{BindingKind, Context};
use react_compiler_core::react_compiler_lowering::build_hir::LowerInnerResult;
use swc_ecma_ast as swc;
use swc_ecma_visit::{Visit, VisitWith};

use functions::Root;
use scopes::{ROOT, SwcScopes};

// The resolver's syntax contexts already distinguish shadowed names.
// Index runtime bindings outside the selected functions before lowering any
// root, including declarations inside top-level branches and loop heads.
struct ModuleBindings<'s, 'a> {
    scopes: &'s mut SwcScopes<'a>,
    error: Option<&'static str>,
}

impl ModuleBindings<'_, '_> {
    fn bind(&mut self, id: &swc::Ident, kind: BindingKind) {
        if let Err(error) = self.scopes.bind(id, ROOT, kind) {
            self.error = Some(error);
        }
    }
    fn variables(&mut self, decls: &[swc::VarDeclarator], kind: BindingKind) {
        for d in decls {
            if let Err(error) = self.scopes.bind_pattern(&d.name, ROOT, kind, None) {
                self.error = Some(error);
            }
        }
    }
}

impl Visit for ModuleBindings<'_, '_> {
    fn visit_expr(&mut self, _: &swc::Expr) {}
    fn visit_ts_module_decl(&mut self, _: &swc::TsModuleDecl) {}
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
        if let Some(p) = &c.param
            && let Err(error) = self.scopes.bind_pattern(p, ROOT, BindingKind::Let, None)
        {
            self.error = Some(error);
        }
        c.body.visit_with(self);
    }
}

struct ModuleRoots<'a, F, S> {
    scopes: SwcScopes<'a>,
    base: u32,
    visit: F,
    select: S,
    all: bool,
}

impl<
    F: for<'a> FnMut(u32, Root<'_>, &mut SwcScopes<'_>, Context<'a>, LowerInnerResult<'a>),
    S: FnMut(u32) -> bool,
> ModuleRoots<'_, F, S>
{
    fn direct(&mut self, init: &swc::Expr, name: Option<&str>, wrapper: bool) -> bool {
        match init.unwrap_parens() {
            swc::Expr::Arrow(a) => self.candidate(Root::Arrow(a), a.span.lo.0, name, wrapper),
            swc::Expr::Fn(f) => {
                self.candidate(Root::Expression(f), f.function.span.lo.0, name, wrapper)
            }
            _ => return false,
        }
        true
    }
    fn root(&mut self, root: Root<'_>, start: u32) {
        self.candidate(root, start, None, false);
    }
    fn candidate(&mut self, root: Root<'_>, start: u32, name: Option<&str>, wrapper: bool) {
        if !(self.select)(start - self.base) {
            return;
        }
        let (scopes, base) = (&mut self.scopes, self.base);
        let allocator = Allocator::default();
        let mut ctx = Context::new(&allocator);
        if self.all {
            ctx.env.fn_type = discovery::kind(root, name, wrapper);
        }
        let hir = (|| {
            scopes.index_captures(root, base, &mut ctx).map_err(OxcDiagnostic::error)?;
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
        (self.visit)(start - base, root, scopes, ctx, hir);
        scopes.clear_function();
    }
}

// A top-level statement can contain a root in its condition, initializer
// or body. Stop at each function, including callbacks and IIFEs.
impl<
    F: for<'a> FnMut(u32, Root<'_>, &mut SwcScopes<'_>, Context<'a>, LowerInnerResult<'a>),
    S: FnMut(u32) -> bool,
> Visit for ModuleRoots<'_, F, S>
{
    fn visit_class(&mut self, _: &swc::Class) {}
    fn visit_ts_module_decl(&mut self, _: &swc::TsModuleDecl) {}
    fn visit_method_prop(&mut self, _: &swc::MethodProp) {}
    fn visit_setter_prop(&mut self, _: &swc::SetterProp) {}
    fn visit_getter_prop(&mut self, _: &swc::GetterProp) {}
    // All-functions mode follows OXC's program-scope restriction. The
    // explicit selector and the HIR runner keep their wider traversal.
    fn visit_stmt(&mut self, stmt: &swc::Stmt) {
        if self.all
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
        if self.all {
            expr.right.visit_with(self);
        } else {
            expr.visit_children_with(self);
        }
    }
    fn visit_assign_pat_prop(&mut self, prop: &swc::AssignPatProp) {
        if !self.all {
            prop.visit_children_with(self);
        }
    }
    fn visit_var_declarator(&mut self, var: &swc::VarDeclarator) {
        if self.all
            && let (swc::Pat::Ident(id), Some(init)) = (&var.name, &var.init)
            && self.direct(init, Some(&id.sym), false)
        {
            return;
        }
        var.visit_children_with(self);
    }
    fn visit_call_expr(&mut self, call: &swc::CallExpr) {
        if self.all && discovery::wrapper(call) {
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
        self.root(Root::Arrow(a), a.span.lo.0);
    }
    fn visit_fn_expr(&mut self, f: &swc::FnExpr) {
        self.root(Root::Expression(f), f.function.span.lo.0);
    }
    fn visit_fn_decl(&mut self, f: &swc::FnDecl) {
        if f.function.body.is_some() {
            self.root(Root::Declaration(&f.function, Some(&f.ident)), f.function.span.lo.0);
        }
    }
    fn visit_export_default_decl(&mut self, d: &swc::ExportDefaultDecl) {
        if let swc::DefaultDecl::Fn(f) = &d.decl
            && f.function.body.is_some()
        {
            self.root(Root::Declaration(&f.function, f.ident.as_ref()), f.function.span.lo.0);
        }
    }
}

/// Visit each outer function root in a program after SWC's resolver has run.
/// Supply the original source and its `SourceFile::start_pos`. The callback
/// receives the file-relative start offset, lowering environment and HIR
/// (or a per-function bailout). Nested functions live in the same environment.
/// The arena is released after each callback. A file can have zero roots.
pub fn lower_program(
    program: &swc::Program,
    base: swc_common::BytePos,
    source: &str,
    mut visit: impl for<'a> FnMut(u32, Context<'a>, LowerInnerResult<'a>),
) -> Result<(), OxcDiagnostic> {
    lower_selected(
        program,
        base,
        source,
        false,
        |_| true,
        |offset, _, _, ctx, hir| visit(offset, ctx, hir),
    )
}

fn lower_selected(
    program: &swc::Program,
    base: swc_common::BytePos,
    source: &str,
    all: bool,
    select: impl FnMut(u32) -> bool,
    visit: impl for<'a> FnMut(u32, Root<'_>, &mut SwcScopes<'_>, Context<'a>, LowerInnerResult<'a>),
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
    let mut bindings = ModuleBindings { scopes: &mut scopes, error: None };
    program.visit_with(&mut bindings);
    if let Some(error) = bindings.error {
        return Err(OxcDiagnostic::error(error));
    }

    program.visit_with(&mut ModuleRoots { scopes, base: base.0, select, visit, all });
    Ok(())
}
