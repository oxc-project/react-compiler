//! Count inlined reads for native code generation. Both frontends can move a
//! single-use expression directly into its consumer.
use crate::react_compiler_hir::{environment::Environment, *};
use smallvec::SmallVec;

pub(super) fn single_use(counts: &[u8], id: DeclarationId) -> bool {
    matches!(
        counts.get(id.index()).copied(),
        Some(TEMP_SINGLE_DEF_ZERO_USE | TEMP_SINGLE_DEF_ONE_USE)
    )
}

const TEMP_DEF_MASK: u8 = 0b0000_0011;
const TEMP_USE_SHIFT: u8 = 2;
const TEMP_USE_MASK: u8 = 0b0000_1100;
const TEMP_SINGLE_DEF_ZERO_USE: u8 = 1;
const TEMP_SINGLE_DEF_ONE_USE: u8 = 1 | (1 << TEMP_USE_SHIFT);

#[inline]
fn record_temp_def(counts: &mut Vec<u8>, decl_id: DeclarationId) {
    let idx = decl_id.index();
    if idx >= counts.len() {
        counts.resize(idx + 1, 0);
    }
    let slot = &mut counts[idx];
    let defs = *slot & TEMP_DEF_MASK;
    if defs < 2 {
        *slot = (*slot & !TEMP_DEF_MASK) | (defs + 1);
    }
}

#[inline]
fn record_temp_use(counts: &mut Vec<u8>, decl_id: DeclarationId) {
    let idx = decl_id.index();
    if idx >= counts.len() {
        counts.resize(idx + 1, 0);
    }
    let slot = &mut counts[idx];
    let uses = (*slot & TEMP_USE_MASK) >> TEMP_USE_SHIFT;
    if uses < 2 {
        *slot = (*slot & !TEMP_USE_MASK) | ((uses + 1) << TEMP_USE_SHIFT);
    }
}

#[inline]
fn mark_outer_temp_multi_use(counts: &mut [u8], decl_id: DeclarationId) {
    let idx = decl_id.index();
    if let Some(slot) = counts.get_mut(idx)
        && (*slot & TEMP_DEF_MASK) != 0
    {
        *slot = (*slot & !TEMP_USE_MASK) | (2 << TEMP_USE_SHIFT);
    }
}

/// Count codegen definitions and emitted reads per `DeclarationId` so single-def,
/// single-use temporaries can be moved directly out of `cx.temp` instead of cloned.
/// Any declaration defined in `func` and also referenced by a nested `HirFunction`
/// is marked multi-use so inner functions never consume an outer `Owned` entry.
pub(super) fn count_codegen_temp_def_uses(
    func: &ReactiveFunction<'_>,
    env: &Environment<'_>,
    counts: &mut Vec<u8>,
) {
    let mut nested_fns: SmallVec<[FunctionId; 4]> = SmallVec::new();

    if let Some(place) = &func.self_binding {
        record_temp_def(counts, env.identifiers[place.identifier].declaration_id);
    }
    for param in &func.params {
        let place = match param {
            ParamPattern::Place(p) => p,
            ParamPattern::Spread(sp) => &sp.place,
        };
        record_temp_def(counts, env.identifiers[place.identifier].declaration_id);
    }
    count_reactive_block(&func.body, env, counts, &mut nested_fns);

    // Step 2: conservatively mark any temp defined in `func` that is referenced
    // anywhere inside a nested `HirFunction` as multi-use (`Shared`).
    while let Some(fn_id) = nested_fns.pop() {
        let hir = &env.functions[fn_id];
        for place in &hir.context {
            mark_outer_temp_multi_use(counts, env.identifiers[place.identifier].declaration_id);
        }
        for block in hir.body.blocks.values() {
            for phi in &block.phis {
                mark_outer_temp_multi_use(
                    counts,
                    env.identifiers[phi.place.identifier].declaration_id,
                );
                for op in phi.operands.values() {
                    mark_outer_temp_multi_use(
                        counts,
                        env.identifiers[op.identifier].declaration_id,
                    );
                }
            }
            for &instr_id in &block.instructions {
                let instr = &hir.instructions[instr_id.index()];
                for_each_codegen_instruction_value_operand(
                    &instr.value,
                    &mut |place| {
                        mark_outer_temp_multi_use(
                            counts,
                            env.identifiers[place.identifier].declaration_id,
                        );
                    },
                    &mut |nested_id| nested_fns.push(nested_id),
                );
            }
            for_each_hir_terminal_operand(&block.terminal, &mut |place| {
                mark_outer_temp_multi_use(counts, env.identifiers[place.identifier].declaration_id);
            });
        }
    }
}

fn count_reactive_block(
    block: &ReactiveBlock<'_>,
    env: &Environment<'_>,
    counts: &mut Vec<u8>,
    nested_fns: &mut SmallVec<[FunctionId; 4]>,
) {
    for stmt in block {
        match stmt {
            ReactiveStatement::Instruction(instr) => {
                count_reactive_instruction(instr, env, counts, nested_fns);
            }
            ReactiveStatement::Scope(ReactiveScopeBlock { instructions, .. })
            | ReactiveStatement::PrunedScope(PrunedReactiveScopeBlock { instructions, .. }) => {
                count_reactive_block(instructions, env, counts, nested_fns);
            }
            ReactiveStatement::Terminal(term_stmt) => {
                count_reactive_terminal(&term_stmt.terminal, env, counts, nested_fns);
            }
        }
    }
}

fn count_reactive_instruction(
    instr: &ReactiveInstruction<'_>,
    env: &Environment<'_>,
    counts: &mut Vec<u8>,
    nested_fns: &mut SmallVec<[FunctionId; 4]>,
) {
    if let Some(lvalue) = &instr.lvalue {
        record_temp_def(counts, env.identifiers[lvalue.identifier].declaration_id);
    }
    if let ReactiveValue::Instruction(iv) = &instr.value {
        match iv {
            InstructionValue::LoadContext { is_compound_assignment_result: true, .. }
                if instr.lvalue.is_none() =>
            {
                return;
            }
            InstructionValue::StartMemoize { .. } | InstructionValue::FinishMemoize { .. } => {
                return;
            }
            InstructionValue::Destructure { lvalue, .. }
                if lvalue.kind != InstructionKind::Reassign =>
            {
                for place in
                    crate::react_compiler_hir::visitors::each_pattern_operand(&lvalue.pattern)
                {
                    let ident = &env.identifiers[place.identifier];
                    if ident.name.is_none() {
                        record_temp_def(counts, ident.declaration_id);
                    }
                }
            }
            _ => {}
        }
    }
    count_reactive_value(&instr.value, env, counts, nested_fns);
}

fn count_reactive_value(
    value: &ReactiveValue<'_>,
    env: &Environment<'_>,
    counts: &mut Vec<u8>,
    nested_fns: &mut SmallVec<[FunctionId; 4]>,
) {
    match value {
        ReactiveValue::Instruction(iv) => {
            for_each_codegen_instruction_value_operand(
                iv,
                &mut |place| {
                    record_temp_use(counts, env.identifiers[place.identifier].declaration_id);
                },
                &mut |fn_id| nested_fns.push(fn_id),
            );
        }
        ReactiveValue::LogicalExpression { left, right, .. } => {
            count_reactive_value(left, env, counts, nested_fns);
            count_reactive_value(right, env, counts, nested_fns);
        }
        ReactiveValue::ConditionalExpression { test, consequent, alternate, .. } => {
            count_reactive_value(test, env, counts, nested_fns);
            count_reactive_value(consequent, env, counts, nested_fns);
            count_reactive_value(alternate, env, counts, nested_fns);
        }
        ReactiveValue::SequenceExpression { instructions, value, .. } => {
            for instr in instructions {
                count_reactive_instruction(instr, env, counts, nested_fns);
            }
            count_reactive_value(value, env, counts, nested_fns);
        }
        ReactiveValue::OptionalExpression { value, .. } => {
            count_reactive_value(value, env, counts, nested_fns);
        }
    }
}

fn count_reactive_terminal(
    terminal: &ReactiveTerminal<'_>,
    env: &Environment<'_>,
    counts: &mut Vec<u8>,
    nested_fns: &mut SmallVec<[FunctionId; 4]>,
) {
    match terminal {
        ReactiveTerminal::Break { .. } | ReactiveTerminal::Continue { .. } => {}
        ReactiveTerminal::Return { value, .. } | ReactiveTerminal::Throw { value, .. } => {
            record_temp_use(counts, env.identifiers[value.identifier].declaration_id);
        }
        ReactiveTerminal::If { test, consequent, alternate, .. } => {
            record_temp_use(counts, env.identifiers[test.identifier].declaration_id);
            count_reactive_block(consequent, env, counts, nested_fns);
            if let Some(alt) = alternate {
                count_reactive_block(alt, env, counts, nested_fns);
            }
        }
        ReactiveTerminal::Switch { test, cases, .. } => {
            record_temp_use(counts, env.identifiers[test.identifier].declaration_id);
            for case in cases {
                if let Some(case_test) = &case.test {
                    record_temp_use(counts, env.identifiers[case_test.identifier].declaration_id);
                }
                if let Some(block) = &case.block {
                    count_reactive_block(block, env, counts, nested_fns);
                }
            }
        }
        ReactiveTerminal::DoWhile { loop_block, test, .. }
        | ReactiveTerminal::While { test, loop_block, .. } => {
            count_reactive_value(test, env, counts, nested_fns);
            count_reactive_block(loop_block, env, counts, nested_fns);
        }
        ReactiveTerminal::For { init, test, update, loop_block, .. } => {
            count_reactive_value(init, env, counts, nested_fns);
            count_reactive_value(test, env, counts, nested_fns);
            if let Some(u) = update {
                count_reactive_value(u, env, counts, nested_fns);
            }
            count_reactive_block(loop_block, env, counts, nested_fns);
        }
        ReactiveTerminal::ForIn { init, loop_block, .. } => {
            count_reactive_value(init, env, counts, nested_fns);
            count_reactive_block(loop_block, env, counts, nested_fns);
        }
        ReactiveTerminal::ForOf { init, test, loop_block, .. } => {
            count_reactive_value(init, env, counts, nested_fns);
            count_reactive_value(test, env, counts, nested_fns);
            count_reactive_block(loop_block, env, counts, nested_fns);
        }
        ReactiveTerminal::Label { block, .. } => {
            count_reactive_block(block, env, counts, nested_fns);
        }
        ReactiveTerminal::Try { block, handler_binding, handler, .. } => {
            if let Some(binding) = handler_binding {
                record_temp_def(counts, env.identifiers[binding.identifier].declaration_id);
            }
            count_reactive_block(block, env, counts, nested_fns);
            count_reactive_block(handler, env, counts, nested_fns);
        }
    }
}

/// Visit every `Place` that `ox_codegen_place` may read when emitting `iv`,
/// excluding non-emitted operands (`MethodCall.receiver`, `IteratorNext.collection`,
/// update `value`, `ObjectPropertyType::Method.place`, `FinishMemoize.decl`).
fn for_each_codegen_instruction_value_operand(
    iv: &InstructionValue<'_>,
    on_place: &mut impl FnMut(Place),
    on_nested_fn: &mut impl FnMut(FunctionId),
) {
    match iv {
        InstructionValue::LoadLocal { place, .. } | InstructionValue::LoadContext { place, .. } => {
            on_place(*place);
        }
        InstructionValue::StoreLocal { value, .. }
        | InstructionValue::StoreContext { value, .. }
        | InstructionValue::StoreGlobal { value, .. }
        | InstructionValue::UnaryExpression { value, .. }
        | InstructionValue::TypeCastExpression { value, .. }
        | InstructionValue::Await { value, .. }
        | InstructionValue::NextPropertyOf { value, .. } => {
            on_place(*value);
        }
        InstructionValue::Destructure { lvalue, value, .. } => {
            on_place(*value);
            if let Pattern::Object(obj) = &lvalue.pattern {
                for prop in &obj.properties {
                    if let ObjectPropertyOrSpread::Property(p) = prop
                        && let ObjectPropertyKey::Computed { name, .. } = &p.key
                    {
                        on_place(*name);
                    }
                }
            }
        }
        InstructionValue::BinaryExpression { left, right, .. } => {
            on_place(*left);
            on_place(*right);
        }
        InstructionValue::CallExpression { callee, args, .. }
        | InstructionValue::NewExpression { callee, args, .. } => {
            on_place(*callee);
            for arg in args {
                match arg {
                    PlaceOrSpread::Place(p) => on_place(*p),
                    PlaceOrSpread::Spread(s) => on_place(s.place),
                }
            }
        }
        InstructionValue::MethodCall { property, args, .. } => {
            // `receiver` is not emitted by codegen (it is already embedded in `property`).
            on_place(*property);
            for arg in args {
                match arg {
                    PlaceOrSpread::Place(p) => on_place(*p),
                    PlaceOrSpread::Spread(s) => on_place(s.place),
                }
            }
        }
        InstructionValue::JsxExpression { tag, props, children, .. } => {
            if let JsxTag::Place(p) = tag {
                on_place(*p);
            }
            for attr in props {
                match attr {
                    JsxAttribute::Attribute { place, .. } => on_place(*place),
                    JsxAttribute::SpreadAttribute { argument, .. } => on_place(*argument),
                }
            }
            if let Some(children) = children {
                for child in children {
                    on_place(*child);
                }
            }
        }
        InstructionValue::JsxFragment { children, .. } => {
            for child in children {
                on_place(*child);
            }
        }
        InstructionValue::ObjectExpression { properties, .. } => {
            for prop in properties {
                match prop {
                    ObjectPropertyOrSpread::Property(obj_prop) => {
                        if let ObjectPropertyKey::Computed { name, .. } = &obj_prop.key {
                            on_place(*name);
                        }
                        if obj_prop.property_type == ObjectPropertyType::Property {
                            on_place(obj_prop.place);
                        }
                    }
                    ObjectPropertyOrSpread::Spread(s) => on_place(s.place),
                }
            }
        }
        InstructionValue::ArrayExpression { elements, .. } => {
            for elem in elements {
                match elem {
                    ArrayElement::Place(p) => on_place(*p),
                    ArrayElement::Spread(s) => on_place(s.place),
                    ArrayElement::Hole => {}
                }
            }
        }
        InstructionValue::PropertyLoad { object, .. }
        | InstructionValue::PropertyDelete { object, .. } => {
            on_place(*object);
        }
        InstructionValue::PropertyStore { object, value, .. } => {
            on_place(*object);
            on_place(*value);
        }
        InstructionValue::ComputedLoad { object, property, .. }
        | InstructionValue::ComputedDelete { object, property, .. } => {
            on_place(*object);
            on_place(*property);
        }
        InstructionValue::ComputedStore { object, property, value, .. } => {
            on_place(*object);
            on_place(*property);
            on_place(*value);
        }
        InstructionValue::TaggedTemplateExpression { tag, subexprs, .. } => {
            on_place(*tag);
            for p in subexprs {
                on_place(*p);
            }
        }
        InstructionValue::TemplateLiteral { subexprs, .. } => {
            for p in subexprs {
                on_place(*p);
            }
        }
        InstructionValue::GetIterator { collection, .. } => {
            on_place(*collection);
        }
        InstructionValue::IteratorNext { iterator, .. } => {
            on_place(*iterator);
        }
        InstructionValue::PrefixUpdateLocal { lvalue, .. }
        | InstructionValue::PrefixUpdateContext { lvalue, .. }
        | InstructionValue::PostfixUpdateLocal { lvalue, .. }
        | InstructionValue::PostfixUpdateContext { lvalue, .. } => {
            on_place(*lvalue);
        }
        InstructionValue::FunctionExpression { lowered_func, .. }
        | InstructionValue::ObjectMethod { lowered_func, .. } => {
            on_nested_fn(lowered_func.func);
        }
        InstructionValue::DeclareLocal { .. }
        | InstructionValue::DeclareContext { .. }
        | InstructionValue::Primitive { .. }
        | InstructionValue::JSXText { .. }
        | InstructionValue::RegExpLiteral { .. }
        | InstructionValue::MetaProperty { .. }
        | InstructionValue::LoadGlobal { .. }
        | InstructionValue::Debugger { .. }
        | InstructionValue::TSEnumDeclaration { .. }
        | InstructionValue::StartMemoize { .. }
        | InstructionValue::FinishMemoize { .. } => {}
    }
}

fn for_each_hir_terminal_operand(
    terminal: &crate::react_compiler_hir::Terminal<'_>,
    on_place: &mut impl FnMut(Place),
) {
    use crate::react_compiler_hir::Terminal;
    match terminal {
        Terminal::If { test, .. } | Terminal::Branch { test, .. } => on_place(*test),
        Terminal::Switch { test, cases, .. } => {
            on_place(*test);
            for case in cases {
                if let Some(case_test) = &case.test {
                    on_place(*case_test);
                }
            }
        }
        Terminal::Return { value, .. } | Terminal::Throw { value, .. } => on_place(*value),
        Terminal::Try { handler_binding: Some(binding), .. } => on_place(*binding),
        _ => {}
    }
}
