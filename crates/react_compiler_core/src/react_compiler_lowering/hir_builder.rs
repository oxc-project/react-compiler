use crate::diagnostics;
use crate::react_compiler_hir::environment::Environment;
use crate::react_compiler_hir::visitors::each_terminal_successor;
use crate::react_compiler_hir::visitors::terminal_fallthrough;
use crate::react_compiler_hir::*;
use crate::react_compiler_utils::FxIndexMap;
use crate::react_compiler_utils::IdentIndexMap;
use crate::react_compiler_utils::OrderedMap;
use crate::react_compiler_utils::ordered_map::ArenaOrderedSet;
use crate::scope::ImportBindingKind;
use crate::scope::ScopeId;
use crate::scope::Scopes;
use crate::scope::SymbolId;
use rustc_hash::FxHashSet;
use smallvec::SmallVec;

use oxc_allocator::{Allocator, ArenaVec};
use oxc_diagnostics::OxcDiagnostic;
use oxc_span::Span;
use oxc_str::{Ident, IdentHashMap, format_ident};

use crate::react_compiler_lowering::identifier_loc_index::IdentifierLocIndex;

type BuildResult<'a, 'b> =
    Result<(HIR<'a>, Vec<Instruction<'a>>, &'b mut Environment<'a>), OxcDiagnostic>;

/// State shared mutably across the outer compiled function and all nested
/// closures lowered within it, eliminating O(closures * bindings) map clones
/// and merges.
pub struct LowerSharedState<'a, T = ()> {
    pub preserved: T,
    pub bindings: FxIndexMap<SymbolId, IdentifierId>,
    pub used_names: IdentIndexMap<'a, SymbolId>,
    pub used_name_counters: IdentHashMap<'a, u32>,
    pub context_identifiers: FxHashSet<SymbolId>,
}

impl<'a, T: Default> LowerSharedState<'a, T> {
    pub fn new(context_identifiers: FxHashSet<SymbolId>) -> Self {
        Self {
            bindings: FxIndexMap::default(),
            used_names: IdentIndexMap::default(),
            used_name_counters: IdentHashMap::default(),
            context_identifiers,
            preserved: T::default(),
        }
    }
}

// ---------------------------------------------------------------------------
// Reserved word check (matches TS isReservedWord)
// ---------------------------------------------------------------------------

pub fn is_always_reserved_word(s: &str) -> bool {
    matches!(
        s,
        "break"
            | "case"
            | "catch"
            | "continue"
            | "debugger"
            | "default"
            | "do"
            | "else"
            | "finally"
            | "for"
            | "function"
            | "if"
            | "in"
            | "instanceof"
            | "new"
            | "return"
            | "switch"
            | "this"
            | "throw"
            | "try"
            | "typeof"
            | "var"
            | "void"
            | "while"
            | "with"
            | "class"
            | "const"
            | "enum"
            | "export"
            | "extends"
            | "import"
            | "super"
            | "null"
            | "true"
            | "false"
            | "delete"
    )
}

// ---------------------------------------------------------------------------
// Scope types for tracking break/continue targets
// ---------------------------------------------------------------------------

enum Scope<'a> {
    Loop { label: Option<Ident<'a>>, continue_block: BlockId, break_block: BlockId },
    Label { label: Ident<'a>, break_block: BlockId },
    Switch { label: Option<Ident<'a>>, break_block: BlockId },
}

impl Scope<'_> {
    fn label(&self) -> Option<&str> {
        match self {
            Scope::Loop { label, .. } => label.as_deref(),
            Scope::Label { label, .. } => Some(label.as_str()),
            Scope::Switch { label, .. } => label.as_deref(),
        }
    }

    fn break_block(&self) -> BlockId {
        match self {
            Scope::Loop { break_block, .. } => *break_block,
            Scope::Label { break_block, .. } => *break_block,
            Scope::Switch { break_block, .. } => *break_block,
        }
    }
}

// ---------------------------------------------------------------------------
// WipBlock: a block under construction that does not yet have a terminal
// ---------------------------------------------------------------------------

pub struct WipBlock {
    pub id: BlockId,
    pub instructions: SmallVec<[InstructionId; 8]>,
    pub kind: BlockKind,
}

fn new_block(id: BlockId, kind: BlockKind) -> WipBlock {
    WipBlock { id, kind, instructions: SmallVec::new() }
}

// ---------------------------------------------------------------------------
// HirBuilder: helper struct for constructing a CFG
// ---------------------------------------------------------------------------

pub struct HirBuilder<'a, 'b, S: Scopes> {
    completed: OrderedMap<BlockId, BasicBlock<'a>>,
    current: WipBlock,
    entry: BlockId,
    scopes: Vec<Scope<'a>>,
    /// Context identifiers: variables captured from an outer scope.
    /// Maps the outer scope's symbol to the source location where it was referenced.
    context: FxIndexMap<SymbolId, Option<Span>>,
    /// Shared binding / used-name / context-identifier state across parent & nested closures.
    shared: &'b mut LowerSharedState<'a, S::Preserved<'a>>,
    /// Undo log of context identifiers inserted by hoisting inside this builder,
    /// reverted when this builder finishes so nested hoisting never leaks to parent.
    added_context_ids: SmallVec<[SymbolId; 4]>,
    env: &'b mut Environment<'a>,
    scope: &'b S,
    exception_handler_stack: Vec<BlockId>,
    /// Flat instruction table being built up (kept in a heap `Vec` and copied
    /// once into the scratch arena at final size to avoid bump-arena doubling waste).
    instruction_table: Vec<Instruction<'a>>,
    /// Traversal context: counts the number of `fbt` tag parents
    /// of the current babel node.
    pub fbt_depth: u32,
    /// The scope of the function being compiled (for context identifier checks).
    function_scope: ScopeId,
    /// The scope of the outermost component/hook function (for gather_captured_context).
    component_scope: ScopeId,
    /// Index mapping identifier byte offsets to source locations and JSX status.
    identifier_spans: &'b IdentifierLocIndex,
    /// Whether this function references a binding in an enclosing function
    /// outside the compiled-function boundary. Such a function cannot be
    /// safely outlined to module scope.
    has_outer_lexical_reference: bool,
}

impl<'a, 'b, S: Scopes> HirBuilder<'a, 'b, S> {
    // -----------------------------------------------------------------------
    // M2: Core methods
    // -----------------------------------------------------------------------

    #[allow(clippy::too_many_arguments)]
    pub fn new(
        env: &'b mut Environment<'a>,
        scope: &'b S,
        shared: &'b mut LowerSharedState<'a, S::Preserved<'a>>,
        function_scope: ScopeId,
        component_scope: ScopeId,
        context: FxIndexMap<SymbolId, Option<Span>>,
        entry_block_kind: Option<BlockKind>,
        identifier_spans: &'b IdentifierLocIndex,
    ) -> Self {
        let entry = env.next_block_id();
        let kind = entry_block_kind.unwrap_or(BlockKind::Block);
        HirBuilder {
            completed: OrderedMap::default(),
            current: new_block(entry, kind),
            entry,
            scopes: Vec::new(),
            context,
            shared,
            added_context_ids: SmallVec::new(),
            env,
            scope,
            exception_handler_stack: Vec::new(),
            // Small callbacks often cross the first Vec growth boundary.
            // Start the table and entry block with room for eight instructions.
            instruction_table: Vec::with_capacity(8),
            fbt_depth: 0,
            function_scope,
            component_scope,
            identifier_spans,
            has_outer_lexical_reference: false,
        }
    }

    /// Check if a scope is the component scope or a descendant of it.
    /// Used to determine whether a binding is local to the compiled function
    /// or belongs to an ancestor function scope (e.g., a factory function
    /// wrapping a nested component declaration).
    /// Uses component_scope (the outermost compiled function's scope) rather
    /// than function_scope because inner function expressions within the
    /// compiled function have their own function_scope but still consider
    /// the outer component's variables as local.
    fn is_scope_within_compiled_function(&self, scope_id: ScopeId) -> bool {
        self.scope.is_within(scope_id, self.component_scope)
    }

    /// Access the environment.
    pub fn environment(&self) -> &Environment<'a> {
        self.env
    }

    /// Access the environment mutably.
    pub fn environment_mut(&mut self) -> &mut Environment<'a> {
        self.env
    }

    /// Create a new unique TypeVar type, allocated from the environment's type arena
    /// so that TypeIds are consistent with identifier type slots.
    pub fn make_type(&mut self) -> Type<'a> {
        let type_id = self.env.make_type();
        Type::Var { id: type_id }
    }

    /// Access the scope resolver.
    /// Returns the 'b reference to avoid conflicts with mutable borrows on self.
    pub fn preserved(&mut self) -> &mut S::Preserved<'a> {
        &mut self.shared.preserved
    }

    pub fn scope(&self) -> &'b S {
        self.scope
    }

    /// The declaration identifier's span, when the declaration was recorded
    /// in the compiled function's identifier index.
    pub fn declaration_span(&self, symbol_id: SymbolId) -> Option<Span> {
        self.identifier_spans.declaration_span(symbol_id)
    }

    /// Access the function scope (the scope of the function being compiled).
    pub fn function_scope(&self) -> ScopeId {
        self.function_scope
    }

    /// Access the component scope.
    pub fn component_scope(&self) -> ScopeId {
        self.component_scope
    }

    /// Access the context map.
    pub fn context(&self) -> &FxIndexMap<SymbolId, Option<Span>> {
        &self.context
    }

    /// Add a binding to the context identifiers set (used by hoisting).
    pub fn add_context_identifier(&mut self, symbol_id: SymbolId) {
        if self.shared.context_identifiers.insert(symbol_id) {
            self.added_context_ids.push(symbol_id);
        }
    }

    /// Borrow the disjoint environment and shared lowering state for lowering a
    /// nested closure without cloning maps.
    pub fn split_for_nested(
        &mut self,
    ) -> (&mut Environment<'a>, &mut LowerSharedState<'a, S::Preserved<'a>>) {
        (&mut *self.env, &mut *self.shared)
    }

    /// Access the identifier location index.
    /// Returns the 'b reference to avoid conflicts with mutable borrows on self.
    pub fn identifier_spans(&self) -> &'b IdentifierLocIndex {
        self.identifier_spans
    }

    /// Mark this function as depending on an enclosing lexical binding that is
    /// outside the compiled-function boundary.
    pub fn note_outer_lexical_reference(&mut self) {
        self.has_outer_lexical_reference = true;
    }

    /// Whether this function depends on an enclosing lexical binding outside
    /// the compiled-function boundary.
    pub fn has_outer_lexical_reference(&self) -> bool {
        self.has_outer_lexical_reference
    }

    /// Push an instruction onto the current block.
    ///
    /// Adds the instruction to the flat instruction table and records
    /// its InstructionId in the current block's instruction list.
    ///
    /// If an exception handler is active, also emits a MaybeThrow terminal
    /// after the instruction to model potential control flow to the handler,
    /// then continues in a new block.
    pub fn push(&mut self, instruction: Instruction<'a>) {
        let span = instruction.span;
        let instr_id = InstructionId::from_usize(self.instruction_table.len());
        self.instruction_table.push(instruction);
        self.current.instructions.push(instr_id);

        if let Some(&handler) = self.exception_handler_stack.last() {
            let continuation = self.reserve(self.current_block_kind());
            self.terminate_with_continuation(
                Terminal::MaybeThrow {
                    continuation: continuation.id,
                    handler: Some(handler),
                    id: EvaluationOrder::UNSET,
                    span,
                    effects: None,
                },
                continuation,
            );
        }
    }

    /// Insert `wip` into `completed` as a finished block terminated by `terminal`.
    ///
    /// Kept non-generic (and out-of-line) so the block-completion machinery compiles
    /// once instead of being duplicated into every generic `try_enter*` instantiation.
    #[inline(never)]
    fn complete_block(&mut self, wip: WipBlock, terminal: Terminal<'a>) {
        let alloc = self.env.allocator;
        self.completed.insert(
            wip.id,
            BasicBlock {
                kind: wip.kind,
                id: wip.id,
                instructions: ArenaVec::from_iter_in(wip.instructions, &alloc),
                terminal,
                preds: ArenaOrderedSet::new_in(alloc),
                phis: ArenaVec::new_in(&alloc),
            },
        );
    }

    /// Finish the function immediately after emitting its synthetic undefined.
    pub fn terminate_with_void_return(&mut self, value: Place) {
        // A return (including an expression-bodied arrow) or throw already
        // ended the entry block. If only the synthetic undefined follows, skip
        // materializing the unreachable block so build() can take its single-
        // block path. Keep the instruction and its ID in the table as usual.
        if self.completed.len() == 1
            && self.current.instructions.len() == 1
            && let Some(entry) = self.completed.get(&self.entry)
            && matches!(entry.terminal, Terminal::Return { .. } | Terminal::Throw { .. })
        {
            return;
        }
        let wip =
            std::mem::replace(&mut self.current, new_block(BlockId::PLACEHOLDER, BlockKind::Block));
        self.complete_block(
            wip,
            Terminal::Return {
                value,
                return_variant: ReturnVariant::Void,
                id: EvaluationOrder::UNSET,
                span: None,
                effects: None,
            },
        );
    }

    /// Terminate the current block with the given terminal, and set
    /// a previously reserved block as the new current block.
    pub fn terminate_with_continuation(&mut self, terminal: Terminal<'a>, continuation: WipBlock) {
        let wip = std::mem::replace(&mut self.current, continuation);
        self.complete_block(wip, terminal);
    }

    /// Reserve a new block so it can be referenced before construction.
    /// Use `terminate_with_continuation()` to make it current, or `complete()` to
    /// save it directly.
    pub fn reserve(&mut self, kind: BlockKind) -> WipBlock {
        let id = self.env.next_block_id();
        new_block(id, kind)
    }

    /// Like `enter_reserved`, but the closure returns a `Result<Terminal, OxcDiagnostic>`.
    pub fn try_enter_reserved(
        &mut self,
        wip: WipBlock,
        f: impl FnOnce(&mut Self) -> Result<Terminal<'a>, OxcDiagnostic>,
    ) -> Result<(), OxcDiagnostic> {
        let prev = std::mem::replace(&mut self.current, wip);
        let terminal = f(self)?;
        let completed_wip = std::mem::replace(&mut self.current, prev);
        self.complete_block(completed_wip, terminal);
        Ok(())
    }

    /// Like `enter`, but the closure returns a `Result<Terminal, OxcDiagnostic>`.
    pub fn try_enter(
        &mut self,
        kind: BlockKind,
        f: impl FnOnce(&mut Self, BlockId) -> Result<Terminal<'a>, OxcDiagnostic>,
    ) -> Result<BlockId, OxcDiagnostic> {
        let wip = self.reserve(kind);
        let wip_id = wip.id;
        self.try_enter_reserved(wip, |this| f(this, wip_id))?;
        Ok(wip_id)
    }

    /// Like `enter_try_catch`, but the closure returns a `Result`.
    pub fn try_enter_try_catch(
        &mut self,
        handler: BlockId,
        f: impl FnOnce(&mut Self) -> Result<(), OxcDiagnostic>,
    ) -> Result<(), OxcDiagnostic> {
        self.exception_handler_stack.push(handler);
        let result = f(self);
        self.exception_handler_stack.pop();
        result
    }

    /// Return the top of the exception handler stack, or None.
    pub fn resolve_throw_handler(&self) -> Option<BlockId> {
        self.exception_handler_stack.last().copied()
    }

    /// Push a Loop scope, run the closure, pop and verify.
    pub fn loop_scope<T>(
        &mut self,
        label: Option<Ident<'a>>,
        continue_block: BlockId,
        break_block: BlockId,
        f: impl FnOnce(&mut Self) -> Result<T, OxcDiagnostic>,
    ) -> Result<T, OxcDiagnostic> {
        self.scopes.push(Scope::Loop { label, continue_block, break_block });
        let value = f(self)?;
        let last = self.scopes.pop().expect("Mismatched loop scope: stack empty");
        match &last {
            Scope::Loop { label: l, continue_block: c, break_block: b } => {
                assert!(
                    *l == label && *c == continue_block && *b == break_block,
                    "Mismatched loop scope"
                );
            }
            _ => {
                return Err(diagnostics::invariant_mismatched_loop_scope_expected_loop_got_other());
            }
        }
        Ok(value)
    }

    /// Push a Label scope, run the closure, pop and verify.
    pub fn label_scope<T>(
        &mut self,
        label: Ident<'a>,
        break_block: BlockId,
        f: impl FnOnce(&mut Self) -> Result<T, OxcDiagnostic>,
    ) -> Result<T, OxcDiagnostic> {
        self.scopes.push(Scope::Label { label, break_block });
        let value = f(self)?;
        let last = self.scopes.pop().expect("Mismatched label scope: stack empty");
        match &last {
            Scope::Label { label: l, break_block: b } => {
                assert!(*l == label && *b == break_block, "Mismatched label scope");
            }
            _ => {
                return Err(
                    diagnostics::invariant_mismatched_label_scope_expected_label_got_other(),
                );
            }
        }
        Ok(value)
    }

    /// Push a Switch scope, run the closure, pop and verify.
    pub fn switch_scope<T>(
        &mut self,
        label: Option<Ident<'a>>,
        break_block: BlockId,
        f: impl FnOnce(&mut Self) -> Result<T, OxcDiagnostic>,
    ) -> Result<T, OxcDiagnostic> {
        self.scopes.push(Scope::Switch { label, break_block });
        let value = f(self)?;
        let last = self.scopes.pop().expect("Mismatched switch scope: stack empty");
        match &last {
            Scope::Switch { label: l, break_block: b } => {
                assert!(*l == label && *b == break_block, "Mismatched switch scope");
            }
            _ => {
                return Err(
                    diagnostics::invariant_mismatched_switch_scope_expected_switch_got_other(),
                );
            }
        }
        Ok(value)
    }

    /// Look up the break target for the given label (or the innermost
    /// loop/switch if label is None).
    pub fn lookup_break(&self, label: Option<&str>) -> Result<BlockId, OxcDiagnostic> {
        for scope in self.scopes.iter().rev() {
            match scope {
                Scope::Loop { .. } | Scope::Switch { .. } if label.is_none() => {
                    return Ok(scope.break_block());
                }
                _ if label.is_some() && scope.label() == label => {
                    return Ok(scope.break_block());
                }
                _ => continue,
            }
        }
        Err(diagnostics::invariant_expected_loop_or_switch_scope_break())
    }

    /// Look up the continue target for the given label (or the innermost
    /// loop if label is None). Only loops support continue.
    pub fn lookup_continue(&self, label: Option<&str>) -> Result<BlockId, OxcDiagnostic> {
        for scope in self.scopes.iter().rev() {
            match scope {
                Scope::Loop { label: scope_label, continue_block, .. } => {
                    if label.is_none() || label == scope_label.as_deref() {
                        return Ok(*continue_block);
                    }
                }
                _ => {
                    if label.is_some() && scope.label() == label {
                        return Err(diagnostics::invariant_continue_may_only_refer_labeled_loop());
                    }
                }
            }
        }
        Err(diagnostics::invariant_expected_loop_scope_continue())
    }

    /// Create a temporary identifier with a fresh id, returning its IdentifierId.
    pub fn make_temporary(&mut self, span: Option<Span>) -> IdentifierId {
        let id = self.env.next_identifier_id();
        // Update the span on the allocated identifier
        self.env.identifiers[id].span = span;
        id
    }

    /// Record an error on the environment.
    /// Returns `Err` for Invariant errors (matching TS throw behavior).
    pub fn record_error(&mut self, error: OxcDiagnostic) -> Result<(), OxcDiagnostic> {
        self.env.record_error(error)
    }

    /// Record a diagnostic on the environment.
    pub fn record_diagnostic(&mut self, diagnostic: OxcDiagnostic) {
        self.env.record_diagnostic(diagnostic);
    }

    /// Return the kind of the current block.
    pub fn current_block_kind(&self) -> BlockKind {
        self.current.kind
    }

    /// Construct the final HIR and instruction table from the completed blocks.
    ///
    /// Performs these post-build passes:
    /// 1. Reverse-postorder sort + unreachable block removal
    /// 2. Check for unreachable blocks containing FunctionExpression instructions
    /// 3. Remove unreachable for-loop updates
    /// 4. Remove dead do-while statements
    /// 5. Remove unnecessary try-catch
    /// 6. Number all instructions and terminals
    /// 7. Mark predecessor blocks
    pub fn build(mut self) -> BuildResult<'a, 'b> {
        // Revert context identifiers added only for hoisting within this builder so
        // nested closures never leak hoisted symbols back to their parent.
        for sid in self.added_context_ids.drain(..) {
            self.shared.context_identifiers.remove(&sid);
        }

        let mut hir = HIR { blocks: std::mem::take(&mut self.completed), entry: self.entry };
        let mut instructions = std::mem::take(&mut self.instruction_table);

        // Fast path for single-block functions without branching/loop/try terminals
        // (the common case for ~70%+ of components and closures).
        if hir.blocks.len() == 1
            && let Some(entry_block) = hir.blocks.get(&hir.entry)
            && matches!(
                entry_block.terminal,
                Terminal::Return { .. } | Terminal::Throw { .. } | Terminal::Unreachable { .. }
            )
        {
            mark_instruction_ids(&mut hir, &mut instructions);
            return Ok((hir, instructions, self.env));
        }

        let unreachable_blocks = reorder_blocks(&mut hir, self.env.allocator);

        // Check for unreachable blocks that contain FunctionExpression instructions.
        // These could contain hoisted declarations that we can't safely remove.
        for block in &unreachable_blocks {
            let has_function_expr = block.instructions.iter().any(|&instr_id| {
                matches!(
                    instructions[instr_id.index()].value,
                    InstructionValue::FunctionExpression { .. }
                )
            });
            if has_function_expr {
                let span = block
                    .instructions
                    .iter()
                    .find_map(|&instruction_id| {
                        let instruction = &instructions[instruction_id.index()];
                        if let InstructionValue::FunctionExpression {
                            name_span,
                            lowered_func,
                            span,
                            ..
                        } = &instruction.value
                        {
                            name_span
                                .or(self.env.functions[lowered_func.func].diagnostic_span())
                                .or(*span)
                        } else {
                            None
                        }
                    })
                    .or_else(|| block.terminal.span().copied());
                self.env.record_error(
                    diagnostics::todo_support_functions_unreachable_code_that_may_contain_hoisted_declarations(span),
                )?;
            }
        }

        remove_unreachable_targets(&mut hir);
        mark_instruction_ids(&mut hir, &mut instructions);
        mark_predecessors(&mut hir);

        Ok((hir, instructions, self.env))
    }

    // -----------------------------------------------------------------------
    // M3: Binding resolution methods
    // -----------------------------------------------------------------------

    /// Map a symbol to an HIR IdentifierId.
    ///
    /// On first encounter, creates a new Identifier with the given name and a fresh id.
    /// On subsequent encounters, returns the cached IdentifierId.
    /// Handles name collisions by appending `_0`, `_1`, etc.
    ///
    /// Records errors for variables named 'fbt' or 'this'.
    pub fn resolve_binding(
        &mut self,
        name: Ident<'a>,
        symbol_id: SymbolId,
    ) -> Result<IdentifierId, OxcDiagnostic> {
        self.resolve_binding_with_span(name, symbol_id, None)
    }

    /// Map a symbol to an HIR IdentifierId, with an optional source location.
    pub fn resolve_binding_with_span(
        &mut self,
        name: Ident<'a>,
        symbol_id: SymbolId,
        span: Option<Span>,
    ) -> Result<IdentifierId, OxcDiagnostic> {
        // If we've already resolved this binding, return the cached IdentifierId
        if let Some(&identifier_id) = self.shared.bindings.get(&symbol_id) {
            return Ok(identifier_id);
        }

        if let Some(error) = self.local_fbt_error(name, symbol_id, span) {
            self.env.record_error(error)?;
        }

        if is_always_reserved_word(name.as_str()) {
            // Match TS behavior: makeIdentifierName throws for reserved words.
            return Err(diagnostics::reserved_identifier(name.as_str(), span));
        }

        // Find a unique name: start with the original name, then try name_0, name_1, ...
        // Resuming from `used_name_counters` keeps repeated shadowing O(1) amortized.
        let mut candidate = name;
        let mut index = self.shared.used_name_counters.get(&name).copied().unwrap_or(0);
        let mut used_suffix = false;
        while let Some(&existing_symbol_id) = self.shared.used_names.get(&candidate) {
            if existing_symbol_id == symbol_id {
                // Same binding, use this name
                break;
            }
            // Name collision with a different binding, try the next suffix
            candidate = format_ident!(self.env.allocator, "{name}_{index}");
            index += 1;
            used_suffix = true;
        }
        if used_suffix {
            self.shared.used_name_counters.insert(name, index);
        }

        // Record the rename on each resolved reference of the binding, so codegen
        // can rename matching identifiers inside preserved TS type annotations.
        if candidate != name {
            for &reference_id in self.scope.reference_ids(symbol_id) {
                self.env.renames.insert(reference_id, candidate);
            }
        }

        // Allocate identifier in the arena
        let id = self.env.next_identifier_id();
        // Update the name and span on the allocated identifier
        self.env.identifiers[id].name = Some(IdentifierName::Named(candidate));
        // Prefer the binding's declaration span over the reference span.
        // This matches TS behavior where Babel's resolveBinding returns the
        // binding identifier's original span (the declaration site).
        let decl_span = self.declaration_span(symbol_id);
        if let Some(ref dl) = decl_span {
            self.env.identifiers[id].span = Some(*dl);
        } else if let Some(ref span) = span {
            self.env.identifiers[id].span = Some(*span);
        }

        self.shared.used_names.insert(candidate, symbol_id);
        self.shared.bindings.insert(symbol_id, id);
        Ok(id)
    }

    /// Build the diagnostic for a local `fbt` binding that has not been renamed.
    ///
    /// Babel renames the AST binding after a collision. Once Oxc has recorded
    /// the equivalent rename, do not report the diagnostic again.
    fn local_fbt_error(
        &self,
        name: Ident<'a>,
        symbol_id: SymbolId,
        span: Option<Span>,
    ) -> Option<OxcDiagnostic> {
        if name != "fbt" {
            return None;
        }
        let should_report = self.shared.bindings.get(&symbol_id).is_none_or(|&identifier_id| {
            matches!(
                &self.env.identifiers[identifier_id].name,
                Some(IdentifierName::Named(resolved_name)) if resolved_name == "fbt"
            )
        });
        should_report
            .then(|| diagnostics::local_fbt_variable(self.declaration_span(symbol_id).or(span)))
    }

    /// Set the span on an identifier to the declaration-site span.
    /// This overrides any previously-set span (which may have come from a reference site).
    pub fn set_identifier_declaration_span(&mut self, id: IdentifierId, span: Span) {
        self.env.identifiers[id].span = Some(span);
    }

    /// Resolve an identifier reference to a VariableBinding.
    ///
    /// Uses the scope resolver to determine whether the reference is:
    /// - Global (no binding found)
    /// - ImportDefault, ImportSpecifier, ImportNamespace (program-scope import binding)
    /// - ModuleLocal (program-scope non-import binding)
    /// - Identifier (local binding, resolved via resolve_binding)
    pub fn resolve_identifier(
        &mut self,
        name: Ident<'a>,
        span: Span,
        symbol: Option<SymbolId>,
    ) -> Result<VariableBinding<'a>, OxcDiagnostic> {
        let Some(symbol_id) = symbol else {
            // No binding found: this is a global
            return Ok(VariableBinding::Global { name });
        };
        if self.scope.is_global(symbol_id) {
            return Ok(VariableBinding::Global { name });
        }
        let symbol_scope = self.scope.symbol_scope(symbol_id);
        if symbol_scope == self.scope.program_scope() {
            // Module-level binding: check import info
            Ok(match self.scope.import_data_in(symbol_id, self.env.allocator) {
                Some(import_info) => match import_info.kind {
                    ImportBindingKind::Default => {
                        VariableBinding::ImportDefault { name, module: import_info.source }
                    }
                    ImportBindingKind::Named => VariableBinding::ImportSpecifier {
                        name,
                        module: import_info.source,
                        imported: import_info.imported.unwrap_or(name),
                    },
                    ImportBindingKind::Namespace => {
                        VariableBinding::ImportNamespace { name, module: import_info.source }
                    }
                },
                None => VariableBinding::ModuleLocal { name },
            })
        } else if !self.is_scope_within_compiled_function(symbol_scope) {
            self.has_outer_lexical_reference = true;
            Ok(VariableBinding::ModuleLocal { name })
        } else {
            let binding_kind = crate::react_compiler_lowering::convert_binding_kind(
                &self.scope.binding_kind(symbol_id),
            );
            let identifier_id = self.resolve_binding_with_span(name, symbol_id, Some(span))?;
            Ok(VariableBinding::Identifier { identifier: identifier_id, binding_kind })
        }
    }

    /// Check if an identifier reference resolves to a context identifier.
    ///
    /// A context identifier is a variable declared in an ancestor scope of the
    /// current function's scope, but NOT in the program scope itself and NOT
    /// in the function's own scope. These are "captured" variables from an
    /// enclosing function.
    pub fn is_context_identifier(&self, symbol: Option<SymbolId>) -> bool {
        symbol.is_some_and(|id| self.is_context_binding(id))
    }

    pub fn is_context_binding(&self, symbol_id: SymbolId) -> bool {
        // Most functions capture nothing. Avoid a second scope lookup on
        // every ordinary identifier read after resolve_identifier.
        self.shared.context_identifiers.contains(&symbol_id)
            && self.scope.symbol_scope(symbol_id) != self.scope.program_scope()
    }
}

impl<S: Scopes> HirBuilder<'_, '_, S> {
    /// Resolve the binding for a function declaration's id the way TS does:
    /// Babel's `path.scope.getBinding(name)` starts at the function's OWN
    /// scope, so a body-level local (or parameter) that shadows the function's
    /// name resolves to that inner binding rather than to the function's
    /// hoisted binding in the parent scope.
    ///
    /// Babel's `scope.rename` re-keys a scope's bindings when the TS builder
    /// renames a shadowed binding (e.g. `init` -> `init_0`), so a binding only
    /// matches if its *current* name — the resolved HIR identifier name once
    /// resolved — still equals `name`. A binding renamed *to* `name` overwrites
    /// the original key in Babel and takes precedence over an unresolved
    /// binding with that original name.
    ///
    /// Returns None when the walk resolves outside the compiled function
    /// (degraded scope info); callers should fall back to node-based
    /// resolution in that case.
    pub fn get_function_declaration_binding(
        &self,
        function_scope: ScopeId,
        name: &str,
    ) -> Option<SymbolId> {
        // None = unresolved binding; Some(matches) = resolved, current name comparison
        let resolved_name_matches = |sid: SymbolId| -> Option<bool> {
            let &identifier_id = self.shared.bindings.get(&sid)?;
            match &self.env.identifiers[identifier_id].name {
                Some(IdentifierName::Named(n)) => Some(n == name),
                _ => Some(false),
            }
        };
        let mut current = Some(function_scope);
        while let Some(id) = current {
            let mut found =
                self.scope.bindings_in(id).find(|&sid| resolved_name_matches(sid) == Some(true));
            if found.is_none()
                && let Some(sid) = self.scope.get_binding(id, name)
            {
                // Skip bindings that were renamed away from `name`.
                if resolved_name_matches(sid) != Some(false) {
                    found = Some(sid);
                }
            }
            if let Some(sid) = found {
                if !self.is_scope_within_compiled_function(self.scope.symbol_scope(sid)) {
                    return None;
                }
                return Some(sid);
            }
            current = self.scope.scope_parent(id);
        }
        None
    }
}

// ---------------------------------------------------------------------------
// Post-build helper functions
// ---------------------------------------------------------------------------

/// Traverse by insertion position. Block IDs can be sparse across nested
/// functions, but the existing ordered map gives every block a dense slot.
fn reverse_postorder(
    entry: BlockId,
    blocks: &OrderedMap<BlockId, BasicBlock<'_>>,
) -> impl Iterator<Item = (usize, bool)> + use<> {
    #[derive(Clone, Copy, Default)]
    struct State {
        visited: bool,
        used: bool,
        used_fallthrough: bool,
    }
    enum Visit {
        Enter { slot: usize, used: bool },
        Exit(usize),
    }

    let index = |id| {
        blocks
            .get_index_of(&id)
            .unwrap_or_else(|| panic!("[HIRBuilder] expected block {:?} to exist", id))
    };
    let mut states = vec![State::default(); blocks.len()];
    let mut postorder = Vec::with_capacity(blocks.len());
    // Iterative DFS also handles generated inputs with very deep chains.
    let mut stack = smallvec::SmallVec::<[Visit; 8]>::new();
    stack.push(Visit::Enter { slot: index(entry), used: true });
    while let Some(visit) = stack.pop() {
        let (slot, used) = match visit {
            Visit::Enter { slot, used } => (slot, used),
            Visit::Exit(slot) => {
                postorder.push(slot);
                continue;
            }
        };
        // Revisit a fallthrough reached later via a real edge, but emit it once.
        let state = &mut states[slot];
        if state.visited {
            if state.used || !used {
                continue;
            }
        } else {
            state.visited = true;
            stack.push(Visit::Exit(slot));
        }
        state.used = used;
        let block = blocks.value_at(slot);
        // LIFO visits fallthrough first, then successors in reverse order.
        for successor in each_terminal_successor(&block.terminal) {
            stack.push(Visit::Enter { slot: index(successor), used });
        }
        if let Some(ft) = terminal_fallthrough(&block.terminal) {
            let slot = index(ft);
            states[slot].used_fallthrough |= used;
            stack.push(Visit::Enter { slot, used: false });
        }
    }
    postorder.into_iter().rev().filter_map(move |slot| {
        let state = states[slot];
        (state.used || state.used_fallthrough).then_some((slot, state.used))
    })
}

/// Move reachable blocks into reverse postorder without cloning their
/// arena data. Return unreachable blocks in completion order for hoisting
/// checks in the builder. Subsequent optimization passes discard them.
pub fn reorder_blocks<'a>(hir: &mut HIR<'a>, alloc: &'a Allocator) -> Vec<BasicBlock<'a>> {
    let blocks = &mut hir.blocks;
    if blocks.len() == 1
        && blocks.value_at(0).id == hir.entry
        && matches!(
            blocks.value_at(0).terminal,
            Terminal::Return { .. } | Terminal::Throw { .. } | Terminal::Unreachable { .. }
        )
    {
        return Vec::new();
    }
    let order = reverse_postorder(hir.entry, blocks);
    // Draining preserves completion order for the unreachable blocks and
    // lets us reuse the map's allocations for the reordered blocks.
    let mut slots: Vec<_> = blocks.drain(..).map(|(_, block)| Some(block)).collect();
    for (slot, used) in order {
        let block = slots[slot].take().unwrap();
        let block_id = block.id;
        if used {
            blocks.insert(block_id, block);
        } else {
            blocks.insert(
                block_id,
                BasicBlock {
                    kind: block.kind,
                    id: block_id,
                    instructions: ArenaVec::new_in(&alloc),
                    terminal: Terminal::Unreachable {
                        id: block.terminal.evaluation_order(),
                        span: block.terminal.span().copied(),
                    },
                    preds: block.preds,
                    phis: ArenaVec::new_in(&alloc),
                },
            );
        }
    }

    slots.into_iter().flatten().collect()
}

/// Repair terminals after unreachable blocks are removed. Look up targets
/// in the existing block index. Defer try cleanup because it can remove
/// fallthrough blocks and must see the original set of reachable handlers.
pub fn remove_unreachable_targets(hir: &mut HIR) {
    let mut replacements = Vec::new();
    for slot in 0..hir.blocks.len() {
        let block = hir.blocks.value_at(slot);
        let block_id = block.id;
        match &block.terminal {
            Terminal::For { update: Some(update), .. } if !hir.blocks.contains_key(update) => {
                if let Terminal::For { update, .. } =
                    &mut hir.blocks.get_mut(&block_id).unwrap().terminal
                {
                    *update = None;
                }
            }
            Terminal::DoWhile { test, loop_block, id, span, .. }
                if !hir.blocks.contains_key(test) =>
            {
                hir.blocks.get_mut(&block_id).unwrap().terminal = Terminal::Goto {
                    block: *loop_block,
                    variant: GotoVariant::Break,
                    id: *id,
                    span: *span,
                };
            }
            Terminal::Try { block: try_block, handler, fallthrough, span, .. }
                if !hir.blocks.contains_key(handler) =>
            {
                replacements.push((block_id, *try_block, *handler, *fallthrough, *span));
            }
            _ => {}
        }
    }

    for (block_id, try_block, handler_id, fallthrough_id, span) in replacements {
        // Replace the terminal
        if let Some(block) = hir.blocks.get_mut(&block_id) {
            block.terminal = Terminal::Goto {
                block: try_block,
                id: EvaluationOrder::UNSET,
                span,
                variant: GotoVariant::Break,
            };
        }

        // Clean up fallthrough predecessor info
        if let Some(fallthrough) = hir.blocks.get_mut(&fallthrough_id) {
            if fallthrough.preds.len() == 1 && fallthrough.preds.contains(&handler_id) {
                // The handler was the only predecessor: remove the fallthrough block
                hir.blocks.shift_remove(&fallthrough_id);
            } else {
                fallthrough.preds.shift_remove(&handler_id);
            }
        }
    }
}

/// Sequentially number all instructions and terminals starting from 1.
pub fn mark_instruction_ids(hir: &mut HIR, instructions: &mut [Instruction]) {
    let mut order: u32 = 0;
    for block in hir.blocks.values_mut() {
        for &instr_id in &block.instructions {
            order += 1;
            instructions[instr_id.index()].id = EvaluationOrder::from_usize(order as usize);
        }
        order += 1;
        block.terminal.set_evaluation_order(EvaluationOrder::from_usize(order as usize));
    }
}

/// DFS from entry, for each successor add the predecessor's id to
/// the successor's preds set.
///
/// Note: This only visits direct successors (via `each_terminal_successor`),
/// not fallthrough blocks. Fallthrough blocks are reached indirectly via
/// Goto terminals from within branching blocks, matching the TypeScript
/// `markPredecessors` behavior.
pub fn mark_predecessors(hir: &mut HIR) {
    // Clear all preds first
    for block in hir.blocks.values_mut() {
        block.preds.clear();
    }

    // After clearing preds, the first incoming edge marks a block visited.
    // The entry is visited without an incoming edge, even in a loop.
    let mut stack = SmallVec::<[_; 8]>::new();
    stack.push((hir.entry, None));
    while let Some((block_id, prev_block_id)) = stack.pop() {
        let Some(block) = hir.blocks.get_mut(&block_id) else { continue };
        if let Some(prev_id) = prev_block_id {
            let seen = block_id == hir.entry || !block.preds.is_empty();
            block.preds.insert(prev_id);
            if seen {
                continue;
            }
        }
        let successors = each_terminal_successor(&block.terminal);
        // Preserve the recursive DFS's predecessor insertion order, including
        // edges to already-visited blocks. Phi operand order depends on it.
        for successor in successors.into_iter().rev() {
            stack.push((successor, Some(block_id)));
        }
    }
}

// ---------------------------------------------------------------------------
// Public helper functions
// ---------------------------------------------------------------------------

/// Create a temporary Place with a fresh identifier allocated in the arena.
pub fn create_temporary_place(env: &mut Environment<'_>, span: Option<Span>) -> Place {
    let id = env.next_identifier_id();
    // Update the span on the allocated identifier
    env.identifiers[id].span = span;
    Place { identifier: id, reactive: false, effect: Effect::Unknown, span: None }
}
