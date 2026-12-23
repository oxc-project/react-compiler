/// Known SWC TSX parser errors. The boolean records whether OXC accepted
/// that input. The snapshot test checks both sides of every exception.
pub fn parser_errors() -> std::collections::BTreeMap<&'static str, bool> {
    std::collections::BTreeMap::from([
        ("error.todo-hir_fn_type_mismatch.js", false),
        ("error.todo-hir_fn_type_mismatch_1.js", false),
        ("error.todo-hir_fn_type_mismatch_2.js", false),
        ("error.todo-hir_jsxtext_nbsp.js", false),
        ("error.todo-hir_loc_diff_1.js", false),
        ("error.todo-hir_silent_rust_fail.js", true),
        ("error.todo-pattern2_type_to_object.js", false),
        ("error.todo-pattern3_type_to_poly.js", false),
        ("error.todo-round2_float_precision.js", false),
        ("error.todo-round2_fn_type_component_to_other.js", false),
        ("error.todo-round2_id_numbering.js", false),
        ("error.todo-round2_identifier_diff.js", true),
        ("error.todo-round2_severity_diff.js", false),
    ])
}

/// Files with JS extensions rejected when parsed as ECMAScript modules
/// with JSX. Many contain type syntax accepted in the TSX snapshot run.
/// All files with TypeScript extensions must parse in their native mode.
pub const JS_MODULE_ERRORS: &[&str] = &[
    "allow-ref-type-cast-in-render.js",
    "effect-derived-computations/effect-with-cleanup-function-depending-on-derived-computation-value.js",
    "error.bug-hir_loc_diff_2.js",
    "error.todo-hir_fn_type_mismatch.js",
    "error.todo-hir_fn_type_mismatch_1.js",
    "error.todo-hir_fn_type_mismatch_2.js",
    "error.todo-hir_jsxtext_nbsp.js",
    "error.todo-hir_loc_diff_1.js",
    "error.todo-hir_silent_rust_fail.js",
    "error.todo-hir_unsupported_node_format.js",
    "error.todo-pattern2_type_to_object.js",
    "error.todo-pattern3_type_to_poly.js",
    "error.todo-round2_float_precision.js",
    "error.todo-round2_fn_type_component_to_other.js",
    "error.todo-round2_id_numbering.js",
    "error.todo-round2_identifier_diff.js",
    "error.todo-round2_severity_diff.js",
    "hir_id_numbering.js",
    "hir_loc_diff.js",
    "new-mutability/nullable-objects-assume-invoked-direct-call.js",
    "new-mutability/repro-mutate-new-set-of-frozen-items-in-callback.js",
    "pattern1a_type_to_primitive.js",
    "pattern4_bare_type.js",
    "repro-propagate-type-of-ternary-jsx.js",
    "repro-propagate-type-of-ternary-nested.js",
    "round2_loc_diff.js",
    "todo-hir_identifier_diff.js",
    "todo-pattern1b_type_to_primitive.js",
    "update-expression-context-identifier-in-map.js",
    "update-expression-context-variable-via-type-annotation.js",
];
