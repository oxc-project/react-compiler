use oxc_allocator::Allocator;

use oxc_str::{Ident, Str};
pub use oxc_syntax::reference::ReferenceId;
pub use oxc_syntax::scope::ScopeId;
pub use oxc_syntax::symbol::SymbolId;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScopeKind {
    Program,
    Function,
    Block,
    For,
    Class,
    Switch,
    Catch,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BindingKind {
    Var,
    Let,
    Const,
    Param,
    /// Import bindings (import declarations).
    Module,
    /// Function declarations (hoisted).
    Hoisted,
    /// Other local bindings (class declarations, etc.).
    Local,
    /// Binding kind not recognized by the serializer.
    Unknown,
}

/// The kind of a binding's declaration AST node, using Babel's node type
/// names. Interfaces and other unlisted declarations are `Unknown`, matching
/// the old string conversion.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeclKind {
    BindingIdentifier,
    VariableDeclarator,
    FunctionDeclaration,
    FunctionExpression,
    ClassDeclaration,
    ClassExpression,
    FormalParameter,
    ImportSpecifier,
    ImportDefaultSpecifier,
    ImportNamespaceSpecifier,
    CatchClause,
    TSTypeAliasDeclaration,
    TSEnumDeclaration,
    TSModuleDeclaration,
    Unknown,
}

impl DeclKind {
    /// The Babel-style node type name; appears verbatim in diagnostics.
    pub fn as_str(self) -> &'static str {
        match self {
            DeclKind::BindingIdentifier => "BindingIdentifier",
            DeclKind::VariableDeclarator => "VariableDeclarator",
            DeclKind::FunctionDeclaration => "FunctionDeclaration",
            DeclKind::FunctionExpression => "FunctionExpression",
            DeclKind::ClassDeclaration => "ClassDeclaration",
            DeclKind::ClassExpression => "ClassExpression",
            DeclKind::FormalParameter => "FormalParameter",
            DeclKind::ImportSpecifier => "ImportSpecifier",
            DeclKind::ImportDefaultSpecifier => "ImportDefaultSpecifier",
            DeclKind::ImportNamespaceSpecifier => "ImportNamespaceSpecifier",
            DeclKind::CatchClause => "CatchClause",
            DeclKind::TSTypeAliasDeclaration => "TSTypeAliasDeclaration",
            DeclKind::TSEnumDeclaration => "TSEnumDeclaration",
            DeclKind::TSModuleDeclaration => "TSModuleDeclaration",
            DeclKind::Unknown => "Unknown",
        }
    }
}

#[derive(Debug, Clone)]
pub struct ImportBindingData<'a> {
    /// The module specifier string (e.g., "react" in `import {useState} from 'react'`).
    pub source: Str<'a>,
    pub kind: ImportBindingKind,
    /// For named imports: the imported name (e.g., "bar" in `import {bar as baz} from 'foo'`).
    /// None for default and namespace imports.
    pub imported: Option<Ident<'a>>,
}

#[derive(Debug, Clone)]
pub enum ImportBindingKind {
    Default,
    Named,
    Namespace,
}

/// Semantic queries used while building HIR. Each frontend resolves its own
/// reference tokens to dense, file-local symbol IDs. A missing symbol denotes
/// a global. Reference IDs are only needed when renaming preserved syntax.
pub trait Scopes {
    /// Per-root syntax retained by the emitter. Use () for range-based lookup.
    type Preserved<'a>: Default;
    type Reference: Copy;

    fn resolve(&self, reference: Self::Reference) -> Option<SymbolId>;
    // Synthetic OXC bindings can lack a symbol on the declaration node.
    fn find_binding_in_descendants(&self, _name: &str, _ancestor: ScopeId) -> Option<SymbolId> {
        None
    }
    fn scope_parent(&self, scope: ScopeId) -> Option<ScopeId>;
    fn bindings_in(&self, scope: ScopeId) -> impl Iterator<Item = SymbolId> + '_;
    fn get_binding(&self, scope: ScopeId, name: &str) -> Option<SymbolId>;
    fn program_scope(&self) -> ScopeId;
    fn symbol_scope(&self, symbol: SymbolId) -> ScopeId;
    fn symbol_ident_in<'a>(&self, symbol: SymbolId, allocator: &'a Allocator) -> Ident<'a>;
    fn is_within(&self, scope: ScopeId, ancestor: ScopeId) -> bool;
    fn binding_kind(&self, symbol: SymbolId) -> BindingKind;
    fn is_global(&self, symbol: SymbolId) -> bool;
    fn import_data_in<'a>(
        &self,
        symbol: SymbolId,
        allocator: &'a Allocator,
    ) -> Option<ImportBindingData<'a>>;
    fn reference_ids(&self, symbol: SymbolId) -> &[ReferenceId];
}

/// Program-level name lookup for outlined functions and code generation.
pub trait SymbolNames {
    fn has_symbol_name(&self, name: &str) -> bool;
}
