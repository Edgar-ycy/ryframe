use super::*;

const INVENTORY_FAILURE: &str = "before/databases/failure.json";

struct Fixture {
    _root: tempfile::TempDir,
    backend: std::path::PathBuf,
    directory: std::path::PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let root = tempfile::tempdir_in(crate::workspace::root_dir()).unwrap();
        let backend =
            crate::recovery::fixture_control::portable_path(&root.path().canonicalize().unwrap());
        let directory = backend.join(".local-tests/g0097/verification");
        fs::create_dir_all(directory.join("audit")).unwrap();
        fs::create_dir_all(directory.join("before/databases")).unwrap();
        fs::write(directory.join("audit/login-before.tsv"), b"fixture\n").unwrap();
        document::write_new(
            &directory.join("failed.json"),
            &json!({"status":"failed","error":"SourceRuntimeError"}),
        )
        .unwrap();
        document::write_new(
            &directory.join(INVENTORY_FAILURE),
            &json!({
                "format_version": 1,
                "status": "side_inventory_failed",
                "stage": "inventory_before",
                "error_type": "RustError",
                "remote_writes": 0,
                "target_ready": false,
                "clone_verified": false,
            }),
        )
        .unwrap();
        Self {
            _root: root,
            backend,
            directory,
        }
    }

    fn verify(&self) -> Result<Value> {
        verify(&self.backend, &self.directory)
    }
}

#[test]
fn binds_only_the_original_pre_producer_failure_prefix() {
    let fixture = Fixture::new();
    for relative in [
        "audit/mysql-shared-control-0123456789abcdef0123456789abcdef.command.json",
        "before/storage-layout-0123456789abcdef0123456789abcdef.json",
        "before/migrate-migrations-target-shared-control.diagnostic.json",
        "before/schema-before-dedicated-a.json",
        "before/databases/binding-before.json",
        "before/databases/command-0123456789abcdef0123456789abcdef.json",
        "before/databases/mysql-identity-0123456789abcdef0123456789abcdef.stdout",
        "before/databases/mysql-ownership-0123456789abcdef0123456789abcdef.json",
    ] {
        fs::write(fixture.directory.join(relative), b"fixture evidence\n").unwrap();
    }
    let files = inventory::manifest(&fixture.directory).unwrap();
    let verified = fixture.verify().unwrap();
    assert_eq!(
        verified,
        json!({
            "failure": common::binding(&fixture.directory.join("failed.json")).unwrap(),
            "inventory_failure": common::binding(&fixture.directory.join(INVENTORY_FAILURE)).unwrap(),
            "files": files,
        })
    );
    assert_eq!(inventory::manifest(&fixture.directory).unwrap(), files);
}

#[test]
fn rejects_producer_files_and_published_evidence_at_every_allowed_level() {
    for relative in [
        "source-producer-intent.json",
        "audit/login-after-old.tsv",
        "before/source-producer-ready.json",
        "before/databases/source-producer-completion.json",
        "before/image.json",
        "before/databases/inventory.json",
    ] {
        let fixture = Fixture::new();
        fs::write(fixture.directory.join(relative), b"unexpected\n").unwrap();
        assert!(fixture.verify().is_err(), "{relative}");
    }
}

#[test]
fn rejects_failed_inventory_claiming_remote_writes_or_unknown_fields() {
    let fixture = Fixture::new();
    let path = fixture.directory.join(INVENTORY_FAILURE);
    let original = document::read(&path).unwrap();
    let mut wrote = original.clone();
    wrote["remote_writes"] = json!(1);
    fs::write(&path, serde_json::to_vec(&wrote).unwrap()).unwrap();
    assert!(fixture.verify().is_err());
    let mut extra = original;
    extra["extra"] = json!(true);
    fs::write(&path, serde_json::to_vec(&extra).unwrap()).unwrap();
    assert!(fixture.verify().is_err());
}

#[cfg(windows)]
#[test]
fn held_predecessor_prefix_matches_full_verification_and_rejects_new_members() {
    let fixture = Fixture::new();
    let expected = fixture.verify().unwrap();
    let originals = inventory::manifest(&fixture.directory)
        .unwrap()
        .iter()
        .map(|file| {
            let path = fixture.directory.join(file["path"].as_str().unwrap());
            let bytes = fs::read(&path).unwrap();
            (path, bytes)
        })
        .collect::<Vec<_>>();
    let window = crate::recovery::source::evidence::images::window::Window::default();
    assert_eq!(window.load(|| fixture.verify()).unwrap(), expected);
    assert_eq!(window.load(|| fixture.verify()).unwrap(), expected);
    window.finish().unwrap();

    fs::write(
        fixture.directory.join("before/unexpected.json"),
        b"unknown\n",
    )
    .unwrap();
    let error = window.load(|| fixture.verify()).unwrap_err().to_string();
    assert!(error.contains("新成员"));
    let error = window.finish().unwrap_err().to_string();
    assert!(error.contains("末次完整复核失败") && error.contains("完整文件清单发生变化"));
    for (path, bytes) in originals {
        assert_eq!(fs::read(path).unwrap(), bytes);
    }
}
