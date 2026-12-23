/**
 * Copyright (c) Meta Platforms, Inc. and affiliates.
 *
 * This source code is licensed under the MIT license found in the
 * LICENSE file in the root directory of this source tree.
 */
use rustc_hash::FxHashMap;

use oxc_allocator::Allocator;
use oxc_ast::ast::{ImportDeclarationSpecifier, Program, Statement};
use oxc_diagnostics::Diagnostics;
use oxc_str::{CompactStr, Ident, format_ident};
use react_compiler_core::suppression::Suppressions;

use crate::{
    options::PluginOptions, react_compiler_hir::environment::UidTable, scope::ScopeResolver,
};

/// An import specifier tracked by ProgramContext.
/// Corresponds to NonLocalImportSpecifier in the TS compiler.
#[derive(Debug, Clone, Copy)]
pub struct NonLocalImportSpecifier<'a> {
    pub name: Ident<'a>,
    pub imported: Ident<'a>,
}

/// Context for the program being compiled.
/// Tracks compiled functions, generated names, and import requirements.
/// Equivalent to ProgramContext class in Imports.ts.
pub struct ProgramContext<'a> {
    allocator: &'a Allocator,
    pub source_text: &'a str,
    pub source_hash: Option<&'a str>,
    pub opts: PluginOptions,

    pub suppressions: Suppressions<&'a str>,
    pub has_module_scope_opt_out: bool,
    /// Diagnostics (errors/warnings) accumulated during compilation. Fatality is
    /// decided separately by `panicThreshold`.
    pub diagnostics: Diagnostics,
    // Pre-resolved import local names for codegen
    pub instrument_fn_name: Option<Ident<'a>>,
    pub instrument_gating_name: Option<Ident<'a>>,
    pub hook_guard_name: Option<Ident<'a>>,
    pub memo_cache_name: Option<Ident<'a>>,

    // Internal state
    uid_table: UidTable,
    scope_seeded: bool,
    imports: FxHashMap<String, FxHashMap<String, NonLocalImportSpecifier<'a>>>,
}

impl<'a> ProgramContext<'a> {
    pub fn new(
        allocator: &'a Allocator,
        source_text: &'a str,
        opts: PluginOptions,
        suppressions: Suppressions<&'a str>,
        has_module_scope_opt_out: bool,
    ) -> Self {
        Self {
            allocator,
            source_text,
            source_hash: None,
            opts,

            suppressions,
            has_module_scope_opt_out,
            diagnostics: Diagnostics::new(),
            instrument_fn_name: None,
            instrument_gating_name: None,
            hook_guard_name: None,
            memo_cache_name: None,
            uid_table: UidTable::default(),
            scope_seeded: false,
            imports: FxHashMap::default(),
        }
    }

    /// Materialize all file symbols into `known_referenced_names` lazily.
    /// Only needed before paths that call `new_uid` after `Semantic` is dropped
    /// (gated transforms) or build a fresh recursive `Semantic` (outlined components)
    /// or register custom instrumentation/hook-guard imports.
    pub fn init_from_scope(&mut self, scope: &ScopeResolver<'_>) {
        if self.scope_seeded {
            return;
        }
        self.scope_seeded = true;
        // Register ALL bindings (not just program-scope) so that UID generation
        // avoids name conflicts with any binding in the file. This matches
        // Babel's generateUid() which checks all scopes.
        for symbol_id in scope.symbols() {
            self.uid_table
                .known_referenced_names
                .insert(CompactStr::from(scope.symbol_name(symbol_id)));
        }
    }

    /// The arena the compiled nodes were allocated in.
    pub fn allocator(&self) -> &'a Allocator {
        self.allocator
    }

    /// Check if a name conflicts with known references.
    pub fn has_reference(&self, name: &str) -> bool {
        self.uid_table.known_referenced_names.contains(name)
    }

    /// Generate a unique identifier name that doesn't conflict with existing bindings.
    ///
    /// For hook names (use*), preserves the original name to avoid breaking
    /// hook-name-based type inference. For other names, prefixes with underscore
    /// similar to Babel's generateUid.
    pub fn new_uid(&mut self, name: &str) -> Ident<'a> {
        if is_hook_name(name) {
            // Don't prefix hooks with underscore, since InferTypes might
            // type HookKind based on callee naming convention.
            let mut uid = Ident::from_str_in(name, &self.allocator);
            let mut i = 0;
            while self.has_reference(&uid) {
                uid = format_ident!(self.allocator, "{name}_{i}");
                i += 1;
            }
            self.uid_table.known_referenced_names.insert(CompactStr::from(uid.as_str()));
            uid
        } else if !self.has_reference(name) {
            let uid = Ident::from_str_in(name, &self.allocator);
            self.uid_table.known_referenced_names.insert(CompactStr::from(uid.as_str()));
            uid
        } else {
            // Generate unique name with underscore prefix (similar to Babel's generateUid).
            // Babel strips leading underscores before prefixing, so:
            //   generateUid("_c") → strips to "c" → generates "_c", "_c2", "_c3", ...
            //   generateUid("foo") → generates "_foo", "_foo2", "_foo3", ...
            let base = name.trim_start_matches('_');
            let mut uid = format_ident!(self.allocator, "_{base}");
            let mut i = 2;
            while self.has_reference(&uid) {
                uid = format_ident!(self.allocator, "_{base}{i}");
                i += 1;
            }
            self.uid_table.known_referenced_names.insert(CompactStr::from(uid.as_str()));
            uid
        }
    }

    /// Reserve the memo cache import's local name (`_c`, `_c2`, ...) before compilation
    /// so codegen can emit it directly. Uses a zero-allocation one-shot symbol scan
    /// when file symbols have not been materialized yet.
    pub fn reserve_memo_cache_name(&mut self, scope: &ScopeResolver<'_>) {
        let mut name = Ident::from("_c");
        let mut i = 2;
        while self.has_reference(&name)
            || (!self.scope_seeded && scope.has_symbol_name_one_shot(&name))
            || scope.has_unresolved_reference(&name)
        {
            name = format_ident!(self.allocator, "_c{i}");
            i += 1;
        }
        self.uid_table.known_referenced_names.insert(CompactStr::from(name.as_str()));
        self.memo_cache_name = Some(name);
    }

    /// Register the memo cache import (the `c` function from the compiler runtime) under
    /// the local name reserved by [`Self::reserve_memo_cache_name`].
    pub fn add_memo_cache_import(&mut self) {
        let name = self.memo_cache_name.expect("memo cache name reserved in compile_program");
        let binding = NonLocalImportSpecifier { name, imported: Ident::from("c") };
        self.imports
            .entry(self.opts.target.runtime_module().to_string())
            .or_default()
            .insert("c".to_string(), binding);
    }

    /// Add an import specifier, reusing an existing one if it was already added.
    ///
    /// If `name_hint` is provided, it will be used as the basis for the local
    /// name; otherwise `specifier` is used.
    pub fn add_import_specifier(
        &mut self,
        module: &str,
        specifier: &str,
        name_hint: Option<&str>,
    ) -> NonLocalImportSpecifier<'a> {
        // Check if already imported
        if let Some(module_imports) = self.imports.get(module)
            && let Some(existing) = module_imports.get(specifier)
        {
            return *existing;
        }

        let name = self.new_uid(name_hint.unwrap_or(specifier));
        let binding = NonLocalImportSpecifier {
            name,
            imported: Ident::from_str_in(specifier, &self.allocator),
        };

        self.imports.entry(module.to_string()).or_default().insert(specifier.to_string(), binding);

        binding
    }

    /// Register a name as referenced so future uid generation avoids it.
    pub fn add_new_reference_str(&mut self, name: &str) {
        if !self.uid_table.known_referenced_names.contains(name) {
            self.uid_table.known_referenced_names.insert(CompactStr::from(name));
        }
    }

    /// Move the UID table out in O(1) so `compile_fn` can use it in the scratch
    /// `Environment` while mutating `context.diagnostics`. Must be paired with
    /// [`Self::put_uid_table`].
    pub(crate) fn take_uid_table(&mut self) -> UidTable {
        std::mem::take(&mut self.uid_table)
    }

    /// Restore the UID table after `compile_fn`, merging any references registered
    /// on `self` while it was checked out as well as any newly generated UIDs and
    /// monotonic counters from `Environment`.
    pub(crate) fn put_uid_table(&mut self, table: UidTable) {
        // Merge any references recorded via `add_new_reference_str` while `table` was checked out.
        let extra = std::mem::take(&mut self.uid_table.known_referenced_names);
        self.uid_table = table;
        self.uid_table.known_referenced_names.extend(extra);
    }

    /// Check if there are any pending imports to add to the program.
    pub fn has_pending_imports(&self) -> bool {
        !self.imports.is_empty()
    }

    /// Get an immutable view of the generated imports.
    pub fn imports(&self) -> &FxHashMap<String, FxHashMap<String, NonLocalImportSpecifier<'a>>> {
        &self.imports
    }
}

/// Check for blocklisted import modules.
/// Returns diagnostics if any blocklisted imports are found.
pub fn validate_restricted_imports(
    program: &Program,
    blocklisted: &Option<Vec<String>>,
) -> Option<Diagnostics> {
    crate::options::validate_imports(
        blocklisted.as_deref(),
        program.body.iter().filter_map(|stmt| {
            if let Statement::ImportDeclaration(import) = stmt {
                Some((import.source.value.as_str()?, import.source.span))
            } else {
                None
            }
        }),
    )
}

/// Whether the program already imports the `c` memo-cache helper from `module_name`
/// — i.e. the file has already been compiled and must be skipped.
pub fn has_memo_cache_function_import(program: &Program, module_name: &str) -> bool {
    for stmt in &program.body {
        if let Statement::ImportDeclaration(import) = stmt
            && import.source.value == module_name
            && import.import_kind.is_value()
            && let Some(specifiers) = &import.specifiers
        {
            for specifier in specifiers {
                if let ImportDeclarationSpecifier::ImportSpecifier(data) = specifier
                    && data.import_kind.is_value()
                    && data.imported.name() == "c"
                {
                    return true;
                }
            }
        }
    }
    false
}

/// Check if a name follows the React hook naming convention (use[A-Z0-9]...).
fn is_hook_name(name: &str) -> bool {
    let bytes = name.as_bytes();
    bytes.len() >= 4
        && bytes[0] == b'u'
        && bytes[1] == b's'
        && bytes[2] == b'e'
        && bytes.get(3).is_some_and(|c| c.is_ascii_uppercase() || c.is_ascii_digit())
}
