use super::diff::unified;

#[test]
fn large_preview_retains_changes_without_a_quadratic_matrix() {
    let prefix = "same\n".repeat(3000);
    let old = format!("{prefix}old\nend\n");
    let new = format!("{prefix}new\nnext\nend\n");
    assert!(unified(&old, &old, "wide.rs").is_empty());
    let diff = unified(&old, &new, "wide.rs");
    assert!(diff.contains("-old\n+new\n+next\n end\n"));
    assert!(diff.contains("@@ -2998,5 +2998,6 @@"));
}

#[test]
fn unchanged_content_has_no_diff() {
    assert!(unified("same\n", "same\n", "generated/a.rs").is_empty());
}

#[test]
fn replacement_keeps_context_and_labels() {
    let diff = unified(
        "one\ntwo\nthree\nfour\nfive\n",
        "one\ntwo\nchanged\nfour\nfive\n",
        "generated/a.rs",
    );
    assert!(diff.contains("--- 工作区/generated/a.rs"));
    assert!(diff.contains("+++ 生成结果/generated/a.rs"));
    assert!(diff.contains("-three\n+changed"));
    assert!(diff.contains(" two"));
}

#[test]
fn new_file_uses_zero_length_old_hunk() {
    let diff = unified("", "first\nsecond\n", "generated/new.rs");
    assert!(diff.contains("@@ -0,0 +1,2 @@"));
    assert!(diff.contains("+first\n+second"));
}

#[test]
fn missing_terminal_newline_is_visible() {
    let diff = unified("value", "value\n", "generated/a.rs");
    assert!(diff.contains("\\ No newline at end of file"));
}
