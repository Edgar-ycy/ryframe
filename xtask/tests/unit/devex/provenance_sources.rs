use super::Pair;
use serde_json::json;
use std::{fs, path::Path, process::Command};

fn git(root: &Path, args: &[&str]) {
    let mut command = Command::new("git");
    for (name, _) in std::env::vars_os() {
        if name
            .to_string_lossy()
            .to_ascii_uppercase()
            .starts_with("GIT_")
        {
            command.env_remove(name);
        }
    }
    let output = command.current_dir(root).args(args).output().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

fn repository() -> tempfile::TempDir {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    git(root, &["init", "--quiet"]);
    fs::write(root.join("Cargo.toml"), b"tracked").unwrap();
    git(root, &["add", "Cargo.toml"]);
    git(
        root,
        &[
            "-c",
            "user.name=devex",
            "-c",
            "user.email=devex@example.invalid",
            "-c",
            "commit.gpgsign=false",
            "commit",
            "--quiet",
            "-m",
            "fixture",
        ],
    );
    temp
}

#[test]
fn provenance_pair_shares_only_the_current_inventory_and_checks_both_roles() {
    let temp = repository();
    let root = temp.path();
    let pair = Pair::read(root, "source", root, "runner").unwrap();
    assert!(std::ptr::eq(&pair.first, pair.other()));
    let binding = &pair.first.inventory.source;
    let expected = json!({"source":{"backend_product_sha":binding.snapshot.head}});
    pair.other().require_product(&expected, "product").unwrap();
    pair.other()
        .require_fingerprint(&json!(binding.worktree_fingerprint), "runner")
        .unwrap();
    assert_eq!(
        pair.other()
            .require_product(&json!({}), "product")
            .unwrap_err()
            .category,
        "product"
    );
    assert_eq!(
        pair.other()
            .require_fingerprint(&json!("wrong"), "runner")
            .unwrap_err()
            .category,
        "runner"
    );
    pair.assert_unchanged(root, "source", root, "runner")
        .unwrap();
    fs::write(root.join("added.rs"), b"added").unwrap();
    assert_eq!(
        pair.assert_unchanged(root, "source", root, "runner")
            .unwrap_err()
            .category,
        "source"
    );
}

#[test]
fn provenance_pair_rejects_directory_identity_drift_and_observes_independent_roots() {
    let temp = repository();
    let root = temp.path();
    let clone = tempfile::tempdir().unwrap();
    let second = clone.path();
    git(
        second,
        &[
            "clone",
            "--quiet",
            "--no-hardlinks",
            root.to_str().unwrap(),
            ".",
        ],
    );
    let mut pair = Pair::read(root, "source", second, "runner").unwrap();
    assert!(!std::ptr::eq(&pair.first, pair.other()));
    assert_eq!(pair.first.inventory, pair.other().inventory);
    assert_eq!(
        pair.assert_unchanged(root, "source", root, "runner")
            .unwrap_err()
            .category,
        "runner"
    );
    // 保持路径和源码清单完全相同，仅替换原绑定的目录句柄。
    let other = pair.separate.as_mut().unwrap();
    std::mem::swap(&mut pair.first.identity, &mut other.identity);
    assert_eq!(
        pair.assert_unchanged(root, "source", second, "runner")
            .unwrap_err()
            .category,
        "runner"
    );
    std::mem::swap(
        &mut pair.first.identity,
        &mut pair.separate.as_mut().unwrap().identity,
    );
    fs::write(second.join("Cargo.toml"), b"changed").unwrap();
    assert_eq!(
        pair.assert_unchanged(root, "source", second, "runner")
            .unwrap_err()
            .category,
        "runner"
    );
}
