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
