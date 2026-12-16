use super::*;
use std::fs;
use tempfile::TempDir;

const CONTROL: &str = "m20260820_000000_control_baseline";
const TENANT: &str = "m20260820_000000_tenant_baseline";
const FORWARD: &str = "m20260823_010203_add_business";
const CONTROL_FILE: &str =
    "crates/ryframe-db/src/migration/m20260820_000000_control_baseline/mod.rs";
const TENANT_FILE: &str =
    "crates/ryframe-tenant-db/src/migration/m20260820_000000_tenant_baseline.rs";
const EXTRA: &str = "crates/ryframe-db/src/migration/m20260823_010203_add_business.rs";

fn write(root: &Path, name: &str, body: &str) -> Result<()> {
    let path = root.join(name);
    fs::create_dir_all(path.parent().unwrap())?;
    fs::write(path, body)?;
    Ok(())
}

fn version(root: &Path, version: &str) -> Result<()> {
    write(
        root,
        "Cargo.toml",
        &format!("[workspace.package]\nversion = \"{version}\"\n"),
    )
}

fn lock(root: &Path, extra: bool) -> Result<()> {
    let mut document = "format_version = 1\nfrozen_at = \"2026-08-20\"\n".to_owned();
    let mut paths = vec![CONTROL_FILE, TENANT_FILE];
    if extra {
        paths.push(EXTRA);
    }
    for path in paths {
        let (storage, target) = migration::lock_identity(path)?;
        let hash = migration::sha256(&root.join(path))?;
        document.push_str(&format!("\n[[files]]\npath = \"{path}\"\nsha256 = \"{hash}\"\nstorage = \"{storage}\"\ntarget = \"{target}\"\n"));
    }
    write(root, PATHS[0], &document)
}

fn commit(root: &Path, message: &str) -> Result<String> {
    git(root, &["add", "-f", "-A", "--", "."])?;
    git(root, &["commit", "--no-gpg-sign", "-q", "-m", message])?;
    Ok(git(root, &["rev-parse", "HEAD"])?.trim().to_owned())
}

fn register(root: &Path, extra: bool) -> Result<()> {
    for (package, baseline) in [("ryframe-db", CONTROL), ("ryframe-tenant-db", TENANT)] {
        let mut names = vec![baseline];
        if extra && baseline == CONTROL {
            names.push(FORWARD);
        }
        let mut list = "pub fn expected_migration_names() {}\n".to_owned();
        let mut runtime = String::new();
        for name in names {
            list.push_str(&format!("mod {name};\n\"{name}\"\n"));
            runtime.push_str(&format!("{name}::Migration\n"));
        }
        runtime.push_str("migrations.extend(crate::generated::migrations());\n");
        let dir = format!("crates/{package}/src/migration");
        if baseline == CONTROL {
            list.push_str(&runtime);
        } else {
            write(root, &format!("{dir}/runtime.rs"), &runtime)?;
        }
        write(root, &format!("{dir}/mod.rs"), &list)?;
    }
    Ok(())
}

fn fixture(version_text: &str) -> Result<TempDir> {
    let temporary = tempfile::tempdir()?;
    let root = temporary.path();
    git(root, &["init", "-q", "--object-format=sha1", "-b", "main"])?;
    for (key, value) in [
        ("user.name", "Migration fixture"),
        ("user.email", "fixture@example.invalid"),
        ("core.autocrlf", "false"),
    ] {
        git(root, &["config", key, value])?;
    }
    version(root, version_text)?;
    for package in ["ryframe-db", "ryframe-tenant-db"] {
        let dir = format!("crates/{package}/src");
        write(
            root,
            &format!("{dir}/lib.rs"),
            "pub mod generated;\npub mod migration;\n",
        )?;
        write(
            root,
            &format!("{dir}/generated/mod.rs"),
            "pub const MIGRATION_NAMES: &[&str] = &[];\npub fn migrations() -> Vec<Box<dyn MigrationTrait>> { vec![] }\n",
        )?;
    }
    register(root, false)?;
    for path in [CONTROL_FILE, TENANT_FILE] {
        write(root, path, "original\n")?;
    }
    lock(root, false)?;
    Ok(temporary)
}

fn forward(root: &Path, label: &str) -> Result<()> {
    register(root, true)?;
    write(
        root,
        EXTRA,
        &format!(
            "// {label}\nasync fn up() {{ Ok(()) }}\nasync fn down() {{ Err(DbErr::Custom(\"追加迁移只允许 roll-forward\".into())) }}\n"
        ),
    )
}

#[test]
fn frozen_checks_last_development_state_and_allows_earlier_reorganization() -> Result<()> {
    let tmp = fixture("0.1.0")?;
    let root = tmp.path();
    commit(root, "initial development")?;
    write(root, CONTROL_FILE, "development reset\n")?;
    lock(root, false)?;
    let last = commit(root, "last development state")?;
    assert!(bases(root, &last, BTreeSet::new())?.is_empty());
    version(root, "1.0.0")?;
    let first = commit(root, "enter stable phase")?;
    let additional = BTreeSet::from([last.as_str(), first.as_str()]);
    assert_eq!(bases(root, &first, additional)?, vec![last.clone()]);
    forward(root, "new")?;
    assert!(migration::freeze_history(root).is_empty());
    let appended = commit(root, "append roll-forward migration")?;
    assert_eq!(
        bases(root, &appended, BTreeSet::new())?,
        vec![last, appended.clone()]
    );
    verify(root, &appended, BTreeSet::new())
}

#[test]
fn frozen_rejects_first_stable_rewrite_and_later_downgrade() -> Result<()> {
    let tmp = fixture("0.9.0")?;
    let root = tmp.path();
    let before = commit(root, "last development")?;
    version(root, "1.0.0")?;
    write(root, CONTROL_FILE, "modified at transition\n")?;
    lock(root, false)?;
    let head = commit(root, "first stable")?;
    assert!(
        verify(root, &head, BTreeSet::new())
            .unwrap_err()
            .to_string()
            .contains(&before)
    );
    version(root, "0.9.1")?;
    let lowered = commit(root, "downgrade")?;
    assert!(stable_boundary(root, &lowered).is_err());
    Ok(())
}

#[test]
fn frozen_missing_actions_history_cannot_hide_cancelled_rewrite() -> Result<()> {
    let tmp = fixture("1.0.0")?;
    let root = tmp.path();
    let a = commit(root, "A success")?;
    write(root, CONTROL_FILE, "changed\n")?;
    lock(root, false)?;
    let b = commit(root, "B cancelled after changing code and lock")?;
    write(root, "README.md", "docs\n")?;
    let c = commit(root, "C docs")?;
    migration::run_check(root, true, &b)?;
    assert!(
        verify(root, &c, BTreeSet::new())
            .unwrap_err()
            .to_string()
            .contains(&a)
    );
    Ok(())
}

#[test]
fn frozen_checks_intermediate_commits_even_with_old_and_recent_baselines() -> Result<()> {
    let tmp = fixture("1.0.0")?;
    let root = tmp.path();
    let a = commit(root, "A verified")?;
    forward(root, "original")?;
    assert!(migration::freeze_history(root).is_empty());
    let b = commit(root, "B cancelled after valid freeze")?;
    forward(root, "rewritten")?;
    lock(root, true)?;
    let c = commit(root, "C changed a frozen migration and lock")?;
    write(root, "README.md", "documentation\n")?;
    let d = commit(root, "D docs")?;
    migration::run_check(root, true, &a)?;
    migration::run_check(root, true, &c)?;
    for additional in [BTreeSet::new(), BTreeSet::from([a.as_str(), c.as_str()])] {
        assert!(
            verify(root, &d, additional)
                .unwrap_err()
                .to_string()
                .contains(&b)
        );
    }
    Ok(())
}

#[test]
fn frozen_tree_change_without_lock_prevents_backfilling_old_migration() -> Result<()> {
    let tmp = fixture("1.0.0")?;
    let root = tmp.path();
    commit(root, "stable")?;
    forward(root, "not yet frozen")?;
    let b = commit(root, "committed without a lock entry")?;
    lock(root, true)?;
    let c = commit(root, "late entry")?;
    assert!(
        verify(root, &c, BTreeSet::new())
            .unwrap_err()
            .to_string()
            .contains(&b)
    );
    Ok(())
}

#[test]
fn frozen_first_parent_does_not_adopt_side_branch_drafts() -> Result<()> {
    let tmp = fixture("1.0.0")?;
    let root = tmp.path();
    let a = commit(root, "stable")?;
    git(root, &["switch", "-q", "-c", "side"])?;
    write(root, TENANT_FILE, "draft\n")?;
    lock(root, false)?;
    commit(root, "draft not delivered")?;
    write(root, TENANT_FILE, "original\n")?;
    lock(root, false)?;
    commit(root, "finish without migration changes")?;
    git(root, &["switch", "-q", "main"])?;
    git(
        root,
        &["merge", "--no-gpg-sign", "--no-ff", "-qm", "merge", "side"],
    )?;
    let head = git(root, &["rev-parse", "HEAD"])?;
    assert_eq!(bases(root, head.trim(), BTreeSet::new())?, vec![a]);
    verify(root, head.trim(), BTreeSet::new())
}

#[test]
fn frozen_incomplete_history_and_invalid_proofs_fail_closed() -> Result<()> {
    let tmp = fixture("1.0.0")?;
    let root = tmp.path();
    let a = commit(root, "stable")?;
    write(root, "README.md", "another\n")?;
    let b = commit(root, "latest")?;
    assert!(verify(root, &a, BTreeSet::new()).is_err());
    assert!(verify(root, &b, BTreeSet::from(["invalid"])).is_err());
    write(root, ".git/shallow", &format!("{b}\n"))?;
    assert!(verify(root, &b, BTreeSet::new()).is_err());
    let cargo = "[workspace.package]\nversion = \"1.0.0\"\n";
    let valid = format!("{a} blob {}\n{cargo}\n", cargo.len());
    for bad in [
        String::new(),
        format!("{a} missing\n"),
        format!("{a} tree 0\n\n"),
        format!("{valid}extra"),
        valid[..valid.len() - 1].to_owned(),
    ] {
        assert!(boundary_from_batch(vec![a.clone()], &bad).is_err());
    }
    Ok(())
}
