use oxc_allocator::Allocator;
use oxc_span::Span;
use oxc_str::{Ident, Str};
use react_compiler_core::FxIndexMap;
use react_compiler_core::frontend::Context;
use react_compiler_core::frontend::{
    BindingKind, ImportBindingData, ImportBindingKind, ReferenceId, ScopeId, Scopes, SymbolId,
};
use swc_ecma_ast as swc;
use swc_ecma_visit::{Visit, VisitWith};

use super::{
    functions::{FunctionKey, Root},
    syntax::span,
};

struct Symbol<'a> {
    scope: ScopeId,
    kind: BindingKind,
    declaration: Option<u32>,
    hoisted: bool,
    referenced: bool,
    written: bool,
    import: Option<(&'a str, &'a swc::ImportSpecifier)>,
}

#[derive(Default)]
pub struct SwcScopes<'a> {
    // Resolved declarations outside a root which are not visible at module
    // scope. The resolver gives distinct IDs to names in disjoint scopes.
    pub enclosing: rustc_hash::FxHashSet<swc::Id>,
    // Re-lowering an outlined component starts with an empty module scope.
    pub outlined_unresolved: Option<swc_common::SyntaxContext>,
    // Only synthetic helpers and opaque enum declarations lack HIR symbol IDs.
    pub external: rustc_hash::FxHashMap<swc_atoms::Atom, swc_common::SyntaxContext>,
    pub source: &'a str,
    // Id is an interned atom plus the resolver's syntax context.
    symbols: FxIndexMap<swc::Id, Symbol<'a>>,
    parents: Vec<ScopeId>,
    bindings: Vec<Vec<SymbolId>>,
    functions: FxIndexMap<FunctionKey, ScopeId>,
    // SWC leaves lowercase JSX tag names unresolved. Remember only the
    // scopes needed for fbt/fbs validation, including forward declarations.
    pub fbt_scopes: FxIndexMap<u32, ScopeId>,
    pub types: std::cell::RefCell<super::typescript::Preserved>,
    pub unsafe_enums: Vec<u32>,
    pub hoists: FxIndexMap<u32, Vec<(SymbolId, Span)>>,
}

pub const ROOT: ScopeId = ScopeId::new(0);

impl<'a> SwcScopes<'a> {
    pub fn new(source: &'a str) -> Self {
        Self { source, parents: vec![ROOT], bindings: vec![Vec::new()], ..Self::default() }
    }
    pub fn context(&self, symbol: SymbolId) -> swc_common::SyntaxContext {
        self.symbols.get_index(symbol.index()).unwrap().0.1
    }
    pub fn has_binding(&self, id: &swc::Ident) -> bool {
        self.symbols.contains_key(&id.to_id())
    }

    pub fn index_type_queries(&mut self, ctx: &Context<'_>) {
        let types = self.types.get_mut();
        if !types.casts.is_empty() {
            for (&symbol, &identifier) in ctx.bindings() {
                let (id, _) = self.symbols.get_index(symbol.index()).unwrap();
                types.bindings.insert(id.clone(), identifier);
            }
        }
    }

    pub fn bind(
        &mut self,
        id: &swc::Ident,
        scope: ScopeId,
        kind: BindingKind,
    ) -> Result<SymbolId, &'static str> {
        if let Some(index) = self.symbols.get_index_of(&id.to_id()) {
            // A repeated function declaration and a function-scoped var
            // redeclaration reuse the first symbol in the same scope.
            let prior = &mut self.symbols[index];
            if prior.scope == scope
                && prior.kind == BindingKind::Var
                && kind == BindingKind::Hoisted
            {
                prior.kind = BindingKind::Hoisted;
                return Ok(SymbolId::new(index));
            }
            if prior.scope == scope
                && matches!(
                    (prior.kind, kind),
                    (BindingKind::Hoisted, BindingKind::Hoisted)
                        | (
                            BindingKind::Var | BindingKind::Param | BindingKind::Hoisted,
                            BindingKind::Var
                        )
                )
            {
                return Ok(SymbolId::new(index));
            }
            return Err("duplicate binding");
        }
        let (index, _) = self.symbols.insert_full(
            id.to_id(),
            Symbol {
                scope,
                kind,
                declaration: None,
                hoisted: false,
                referenced: false,
                written: false,
                import: None,
            },
        );
        let symbol = SymbolId::new(index);
        self.bindings[scope.index()].push(symbol);
        Ok(symbol)
    }

    pub fn bind_pattern(
        &mut self,
        pat: &swc::Pat,
        scope: ScopeId,
        kind: BindingKind,
        declaration: Option<u32>,
    ) -> Result<(), &'static str> {
        let mut result = Ok(());
        pat.visit_with(&mut Bindings(|id: &swc::Ident| match self.bind(id, scope, kind) {
            Ok(symbol) => self.symbols[symbol.index()].declaration = declaration,
            Err(error) => result = Err(error),
        }));
        result
    }

    pub fn function_scope(&self, key: FunctionKey) -> ScopeId {
        self.functions[&key]
    }

    pub fn self_binding(&self, id: &swc::Ident, scope: ScopeId) -> Option<SymbolId> {
        let index = self.symbols.get_index_of(&id.to_id())?;
        let binding = &self.symbols[index];
        (binding.scope == scope && binding.referenced).then(|| SymbolId::new(index))
    }

    pub fn index_captures(
        &mut self,
        root: Root,
        base: u32,
        ctx: &mut Context<'_>,
    ) -> Result<(), &'static str> {
        let mut visitor = Captures {
            scopes: self,
            base,
            current: ROOT,
            outer: None,
            declarations: Vec::new(),
            captures: FxIndexMap::default(),
            frames: vec![Frame::new(ROOT)],
            error: None,
        };
        match root {
            Root::Arrow(a) => a.visit_with(&mut visitor),
            Root::Declaration(f, _) => visitor.function(f, None, None),
            Root::Expression(f) => f.visit_with(&mut visitor),
        }
        if let Some(error) = visitor.error {
            return Err(error);
        }
        for (symbol, span) in visitor.declarations {
            ctx.declaration(symbol, span);
        }
        for ((scope, symbol), span) in visitor.captures {
            ctx.capture(scope, symbol, span, visitor.scopes.symbols[symbol.index()].written);
        }
        Ok(())
    }

    // Each root has an independent HIR environment. Keep module bindings
    // and discard only the previous root's local scope information.
    pub fn clear_function(&mut self) {
        self.external.clear();
        self.parents.truncate(1);
        self.bindings.truncate(1);
        self.symbols.truncate(self.bindings[0].len());
        self.functions.clear();
        self.unsafe_enums.clear();
        self.types.get_mut().clear();
        self.fbt_scopes.clear();
        self.hoists.clear();
    }

    pub fn import(&mut self, decl: &'a swc::ImportDecl) -> Result<(), &'static str> {
        if decl.type_only {
            return Ok(());
        }
        let source = decl.src.value.as_str().ok_or("non-UTF8 import")?;
        for spec in decl.specifiers.iter().filter(|s| !s.is_type_only()) {
            let binding = self.bind(spec.local(), ROOT, BindingKind::Module)?;
            self.symbols[binding.index()].import = Some((source, spec));
        }
        Ok(())
    }
}

impl<'a> Scopes for SwcScopes<'a> {
    type Preserved<'b> = ();
    type Reference = &'a swc::Ident;
    fn resolve(&self, id: Self::Reference) -> Option<SymbolId> {
        self.symbols.get_index_of(&id.to_id()).map(SymbolId::new)
    }
    fn scope_parent(&self, scope: ScopeId) -> Option<ScopeId> {
        (scope != ROOT).then(|| self.parents[scope.index()])
    }
    fn bindings_in(&self, scope: ScopeId) -> impl Iterator<Item = SymbolId> + '_ {
        self.bindings[scope.index()].iter().copied()
    }
    fn get_binding(&self, scope: ScopeId, name: &str) -> Option<SymbolId> {
        self.bindings_in(scope).find(|id| self.symbols.get_index(id.index()).unwrap().0.0 == name)
    }
    fn program_scope(&self) -> ScopeId {
        ROOT
    }
    fn symbol_scope(&self, id: SymbolId) -> ScopeId {
        self.symbols[id.index()].scope
    }
    fn is_within(&self, scope: ScopeId, ancestor: ScopeId) -> bool {
        let mut current = scope;
        while current != ancestor {
            if current == ROOT {
                return false;
            }
            current = self.parents[current.index()];
        }
        true
    }
    fn symbol_ident_in<'b>(&self, id: SymbolId, allocator: &'b Allocator) -> Ident<'b> {
        let ((name, _), _) = self.symbols.get_index(id.index()).unwrap();
        Ident::from_str_in(name, &allocator)
    }
    fn binding_kind(&self, id: SymbolId) -> BindingKind {
        self.symbols[id.index()].kind
    }
    // Ambient names are omitted from the runtime binding table.
    fn is_global(&self, _: SymbolId) -> bool {
        false
    }
    fn reference_ids(&self, _: SymbolId) -> &[ReferenceId] {
        &[]
    }
    fn import_data_in<'b>(
        &self,
        id: SymbolId,
        allocator: &'b Allocator,
    ) -> Option<ImportBindingData<'b>> {
        let (source, spec) = self.symbols[id.index()].import?;
        let (kind, imported) = match spec {
            swc::ImportSpecifier::Named(named) => (
                ImportBindingKind::Named,
                named.imported.as_ref().map(|n| Ident::from_str_in(&n.atom(), &allocator)),
            ),
            swc::ImportSpecifier::Namespace(_) => (ImportBindingKind::Namespace, None),
            swc::ImportSpecifier::Default(_) => (ImportBindingKind::Default, None),
        };
        Some(ImportBindingData { source: Str::from_str_in(source, &allocator), kind, imported })
    }
}

// Keep the first use of each free binding in every intervening function.
// Only captured bindings that are also written need shared mutable storage.
struct Frame {
    parameters: bool,
    function: ScopeId,
    statement: Option<u32>,
}

impl Frame {
    fn new(function: ScopeId) -> Self {
        Self { function, statement: None, parameters: false }
    }
}

struct Captures<'s, 'a> {
    scopes: &'s mut SwcScopes<'a>,
    base: u32,
    current: ScopeId,
    outer: Option<ScopeId>,
    declarations: Vec<(SymbolId, Span)>,
    captures: FxIndexMap<(ScopeId, SymbolId), Span>,
    frames: Vec<Frame>,
    error: Option<&'static str>,
}

impl Captures<'_, '_> {
    fn enter(&mut self, function: bool) -> ScopeId {
        let parent = self.current;
        self.current = ScopeId::new(self.scopes.parents.len());
        self.scopes.parents.push(parent);
        self.scopes.bindings.push(Vec::new());
        self.frames.push(Frame::new(if function {
            self.current
        } else {
            self.frames[parent.index()].function
        }));
        parent
    }

    fn iteration_head(&mut self, head: &swc::ForHead) {
        match head {
            swc::ForHead::VarDecl(v) => self.bind_variables(v),
            swc::ForHead::UsingDecl(u) => {
                self.bind_declarators(&u.decls, BindingKind::Const, span(u, self.base).start)
            }
            // Match OXC's context index. Only assignment and update
            // expressions mark bindings as reassigned. The loop itself
            // still stores through its target in the shared HIR builder.
            swc::ForHead::Pat(_) => {}
        }
    }

    fn bind_variables(&mut self, v: &swc::VarDecl) {
        if v.declare || v.kind == swc::VarDeclKind::Var {
            return;
        }
        let kind =
            if v.kind == swc::VarDeclKind::Let { BindingKind::Let } else { BindingKind::Const };
        self.bind_declarators(&v.decls, kind, span(v, self.base).start);
    }

    fn bind_declarators(&mut self, decls: &[swc::VarDeclarator], kind: BindingKind, start: u32) {
        for decl in decls {
            decl.name.visit_with(&mut Bindings(|id: &swc::Ident| {
                match self.scopes.bind(id, self.current, kind) {
                    Ok(symbol) => {
                        self.scopes.symbols[symbol.index()].declaration.get_or_insert(start);
                        self.declarations.push((
                            symbol,
                            super::typescript::identifier_span(
                                span(id, self.base),
                                self.scopes.source,
                            ),
                        ));
                    }
                    Err(error) => self.error = Some(error),
                }
            }));
        }
    }

    fn function(
        &mut self,
        f: &swc::Function,
        private_name: Option<&swc::Ident>,
        key: Option<&swc::PropName>,
    ) {
        let parent = self.enter(true);
        // OXC includes a computed key in the method capture window.
        if let Some(swc::PropName::Computed(k)) = key {
            k.expr.visit_with(self);
        }
        if let Some(id) = private_name
            && let Err(e) = self.scopes.bind(id, self.current, BindingKind::Local)
        {
            self.error = Some(e);
        }
        self.scopes.functions.insert(FunctionKey::function(f), self.current);
        for param in &f.params {
            if let Err(e) =
                self.scopes.bind_pattern(&param.pat, self.current, BindingKind::Param, None)
            {
                self.current = parent;
                self.error = Some(e);
                return;
            }
        }
        self.frames[self.current.index()].parameters = true;
        f.params.visit_with(self);
        self.frames[self.current.index()].parameters = false;
        f.body.visit_with(self);
        self.current = parent;
    }

    fn index_statement(&mut self, stmt: &swc::Stmt) {
        match stmt {
            swc::Stmt::Decl(swc::Decl::Var(v)) => self.bind_variables(v),
            swc::Stmt::Decl(swc::Decl::Class(c)) => {
                match self.scopes.bind(&c.ident, self.current, BindingKind::Local) {
                    Ok(id) => self.declarations.push((id, span(&c.ident, self.base))),
                    Err(error) => self.error = Some(error),
                }
            }
            swc::Stmt::Decl(swc::Decl::Using(u)) => {
                self.bind_declarators(&u.decls, BindingKind::Const, span(u, self.base).start)
            }
            swc::Stmt::Decl(swc::Decl::Fn(f)) if f.function.body.is_none() => {}
            swc::Stmt::Decl(swc::Decl::Fn(f)) => {
                match self.scopes.bind(&f.ident, self.current, BindingKind::Hoisted) {
                    Ok(id) => {
                        self.declarations.push((id, span(&f.ident, self.base)));
                        self.scopes.symbols[id.index()].declaration =
                            Some(span(stmt, self.base).start)
                    }
                    Err(error) => self.error = Some(error),
                }
            }
            _ => {}
        }
    }

    fn visit_list(&mut self, stmts: &[swc::Stmt]) {
        // Index the entire list first so a closure can read later declarations.
        for stmt in stmts {
            self.index_statement(stmt);
        }
        for stmt in stmts {
            self.frames[self.current.index()].statement = Some(span(stmt, self.base).start);
            stmt.visit_with(self);
        }
        self.frames[self.current.index()].statement = None;
    }

    fn reference(&mut self, id: &swc::Ident, loc: Span, jsx_tag: bool) {
        let Some(index) = self.scopes.symbols.get_index_of(&id.to_id()) else {
            // An inferred root can be nested inside an uncompiled function.
            // Its enclosing bindings already have their resolver contexts.
            if self.scopes.enclosing.contains(&id.to_id()) {
                let outer = *self.outer.get_or_insert_with(|| {
                    let scope = ScopeId::new(self.scopes.parents.len());
                    self.scopes.parents.push(ROOT);
                    self.scopes.bindings.push(Vec::new());
                    self.frames.push(Frame::new(scope));
                    scope
                });
                if let Err(err) = self.scopes.bind(id, outer, BindingKind::Local) {
                    self.error = Some(err);
                }
            } else if let Some(unresolved) = self.scopes.outlined_unresolved
                && id.ctxt != unresolved
                && id.ctxt != swc_common::SyntaxContext::empty()
                && let Err(err) = self.scopes.bind(id, ROOT, BindingKind::Local)
            {
                self.error = Some(err);
            }
            return;
        };
        let symbol = SymbolId::new(index);
        let owner = self.scopes.symbol_scope(symbol);
        if owner == ROOT || self.outer == Some(owner) {
            return;
        }
        let nested =
            self.frames[owner.index()].function != self.frames[self.current.index()].function;
        // A nested use before the binding's declaration needs a context
        // cell before the enclosing statement. OXC excludes JSX tag names
        // from this check, while still including them in the capture list.
        let binding = &mut self.scopes.symbols[index];
        binding.referenced = true;
        if (nested || binding.kind == BindingKind::Hoisted)
            && !jsx_tag
            && !binding.hoisted
            && let Some(decl) = binding.declaration
            && let Some(stmt) = self.frames[owner.index()].statement
            && stmt <= decl
        {
            self.scopes.hoists.entry(stmt).or_default().push((symbol, loc));
            binding.hoisted = true;
        }
        // Cross only function boundaries. Ordinary nested blocks share the
        // same HIR builder, even though they have different lexical scopes.
        let mut scope = self.frames[self.current.index()].function;
        while scope != self.frames[owner.index()].function && scope != ROOT {
            self.captures.entry((scope, symbol)).or_insert(loc);
            scope = self.frames[self.scopes.parents[scope.index()].index()].function;
        }
    }
}

impl Visit for Captures<'_, '_> {
    // Type references (including typeof queries) do not read runtime bindings.
    fn visit_ts_enum_decl(&mut self, declaration: &swc::TsEnumDecl) {
        self.scopes.external.insert(declaration.id.sym.clone(), declaration.id.ctxt);
        // Opaque enums cannot safely lose a block scope or hide reads of
        // local bindings from the optimizer. Do not emit captures for them.
        struct LocalUse<'a, 'b> {
            scopes: &'a SwcScopes<'b>,
            found: bool,
        }
        impl Visit for LocalUse<'_, '_> {
            fn visit_ident(&mut self, id: &swc::Ident) {
                self.found |= self.scopes.symbols.get(&id.to_id()).is_some_and(|s| s.scope != ROOT);
            }
            fn visit_ts_type(&mut self, _: &swc::TsType) {}
        }
        let mut reads = LocalUse { scopes: self.scopes, found: false };
        for member in &declaration.members {
            member.init.visit_with(&mut reads);
        }
        if reads.found || self.current != self.frames[self.current.index()].function {
            self.scopes.unsafe_enums.push(span(declaration, self.base).start);
        }
    }
    fn visit_ts_type(&mut self, _: &swc::TsType) {}
    fn visit_ts_interface_decl(&mut self, _: &swc::TsInterfaceDecl) {}
    fn visit_ts_type_alias_decl(&mut self, _: &swc::TsTypeAliasDecl) {}
    fn visit_ts_type_param_decl(&mut self, _: &swc::TsTypeParamDecl) {}

    fn visit_arrow_expr(&mut self, arrow: &swc::ArrowExpr) {
        let parent = self.enter(true);
        self.scopes.functions.insert(FunctionKey::arrow(arrow), self.current);
        for param in &arrow.params {
            if let Err(e) = self.scopes.bind_pattern(param, self.current, BindingKind::Param, None)
            {
                self.current = parent;
                self.error = Some(e);
                return;
            }
        }
        self.frames[self.current.index()].parameters = true;
        arrow.params.visit_with(self);
        self.frames[self.current.index()].parameters = false;
        arrow.body.visit_with(self);
        self.current = parent;
    }

    fn visit_getter_prop(&mut self, prop: &swc::GetterProp) {
        self.function(&prop.function, None, Some(&prop.key));
    }
    fn visit_setter_prop(&mut self, prop: &swc::SetterProp) {
        self.function(&prop.function, None, Some(&prop.key));
    }

    fn visit_method_prop(&mut self, method: &swc::MethodProp) {
        self.function(&method.function, None, Some(&method.key));
    }

    fn visit_fn_expr(&mut self, f: &swc::FnExpr) {
        self.function(&f.function, f.ident.as_ref(), None);
    }

    fn visit_fn_decl(&mut self, f: &swc::FnDecl) {
        self.function(&f.function, None, None);
    }

    fn visit_function_body(&mut self, body: &swc::FunctionBody) {
        // A var inside a nested block can be captured before the block.
        // Walk statement positions only, stopping at function boundaries.
        struct Vars<'b, 's, 'a>(&'b mut Captures<'s, 'a>);
        impl Visit for Vars<'_, '_, '_> {
            fn visit_expr(&mut self, _: &swc::Expr) {}
            fn visit_function(&mut self, _: &swc::Function) {}
            fn visit_class(&mut self, _: &swc::Class) {}
            fn visit_var_decl(&mut self, v: &swc::VarDecl) {
                if v.kind == swc::VarDeclKind::Var && !v.declare {
                    self.0.bind_declarators(&v.decls, BindingKind::Var, span(v, self.0.base).start);
                }
            }
        }
        body.stmts.visit_with(&mut Vars(self));
        self.visit_list(&body.stmts);
    }

    fn visit_block_stmt(&mut self, block: &swc::BlockStmt) {
        let parent = self.enter(false);
        self.visit_list(&block.stmts);
        self.current = parent;
    }

    fn visit_catch_clause(&mut self, clause: &swc::CatchClause) {
        let parent = self.enter(false);
        if let Some(pat) = &clause.param
            && let Err(error) = self.scopes.bind_pattern(pat, self.current, BindingKind::Let, None)
        {
            self.error = Some(error);
        }
        self.visit_list(&clause.body.stmts);
        self.current = parent;
    }

    fn visit_for_stmt(&mut self, s: &swc::ForStmt) {
        let parent = self.enter(false);
        if let Some(swc::VarDeclOrExpr::VarDecl(v)) = &s.init {
            self.bind_variables(v);
        }
        s.visit_children_with(self);
        self.current = parent;
    }

    fn visit_for_in_stmt(&mut self, s: &swc::ForInStmt) {
        let parent = self.enter(false);
        self.iteration_head(&s.left);
        s.visit_children_with(self);
        self.current = parent;
    }

    fn visit_for_of_stmt(&mut self, s: &swc::ForOfStmt) {
        let parent = self.enter(false);
        self.iteration_head(&s.left);
        s.visit_children_with(self);
        self.current = parent;
    }

    fn visit_switch_stmt(&mut self, s: &swc::SwitchStmt) {
        s.discriminant.visit_with(self);
        let parent = self.enter(false);
        for case in &s.cases {
            for stmt in &case.cons {
                self.index_statement(stmt);
            }
        }
        s.cases.visit_with(self);
        self.current = parent;
    }

    fn visit_update_expr(&mut self, update: &swc::UpdateExpr) {
        if let swc::Expr::Ident(id) = super::typescript::unwrap_expression(&update.arg)
            && let Some(index) = self.scopes.symbols.get_index_of(&id.to_id())
        {
            self.scopes.symbols[index].written = true;
        }
        update.visit_children_with(self);
    }

    fn visit_ident(&mut self, id: &swc::Ident) {
        self.reference(id, span(id, self.base), false);
    }

    fn visit_assign_expr(&mut self, assign: &swc::AssignExpr) {
        if let swc::AssignTarget::Simple(left) = &assign.left
            && let Some(super::typescript::Destination::Ident(id)) =
                super::typescript::destination(left, self.base)
            && let Some(index) = self.scopes.symbols.get_index_of(&id.to_id())
        {
            // Logical assignments may short-circuit. OXC reports a Todo
            // at the conditional store instead of rejecting the declaration.
            let binding = &mut self.scopes.symbols[index];
            use swc::AssignOp as A;
            if binding.kind != BindingKind::Const
                || !matches!(assign.op, A::AndAssign | A::OrAssign | A::NullishAssign)
            {
                binding.written = true;
            }
        }
        if let swc::AssignTarget::Pat(pat) = &assign.left {
            pat.visit_with(&mut Bindings(|id: &swc::Ident| {
                if let Some(index) = self.scopes.symbols.get_index_of(&id.to_id()) {
                    self.scopes.symbols[index].written = true;
                }
            }));
        }
        assign.visit_children_with(self);
    }

    fn visit_jsx_element(&mut self, element: &swc::JSXElement) {
        let opening = &element.opening;
        let id = match &opening.name {
            swc::JSXElementName::Ident(id) if matches!(id.sym.as_ref(), "fbt" | "fbs") => {
                // The default parameter environment cannot see declarations in
                // the function body. All parameters have already been indexed.
                let mut scope = self.current;
                while self.frames[scope.index()].parameters
                    && self.scopes.get_binding(scope, &id.sym).is_none()
                {
                    scope = self.scopes.parents[scope.index()];
                }
                self.scopes.fbt_scopes.insert(span(id, self.base).start, scope);
                None
            }
            swc::JSXElementName::Ident(id) if !super::jsx::builtin(&id.sym) => Some(id),
            swc::JSXElementName::JSXMemberExpr(m) => {
                let mut obj = &m.obj;
                loop {
                    match obj {
                        swc::JSXObject::Ident(id) => break Some(id),
                        swc::JSXObject::JSXMemberExpr(next) => obj = &next.obj,
                    }
                }
            }
            _ => None,
        };
        if let Some(id) = id {
            self.reference(id, span(opening, self.base), true);
        }
        opening.attrs.visit_with(self);
        element.children.visit_with(self);
    }
}

// Collect only binding positions. Expressions in computed keys and defaults
// are visited separately as reads, after all declarations have been indexed.
pub(super) struct Bindings<F>(pub F);

impl<F: FnMut(&swc::Ident)> Visit for Bindings<F> {
    fn visit_ts_type(&mut self, _: &swc::TsType) {}

    // SWC stores typed assignment targets in expression patterns.
    // Only the destination identifier is a write, never a member receiver.
    fn visit_pat(&mut self, pat: &swc::Pat) {
        if let swc::Pat::Expr(e) = pat
            && let swc::Expr::Ident(id) = super::typescript::unwrap_expression(e)
        {
            (self.0)(id);
        } else {
            pat.visit_children_with(self);
        }
    }

    fn visit_binding_ident(&mut self, id: &swc::BindingIdent) {
        (self.0)(&id.id);
    }

    fn visit_expr(&mut self, _: &swc::Expr) {}
}
