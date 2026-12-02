use super::*;
use crate::recovery::clone::native::json as document;

const ID: &str = "0123456789abcdef0123456789abcdef";
const FIXED_BEFORE: &[&str] = &[
    "migrate-migrations-control.command.json",
    "migrate-migrations-control.diagnostic.json",
    "migrate-migrations-target-dedicated-a.command.json",
    "migrate-migrations-target-dedicated-a.diagnostic.json",
    "migrate-migrations-target-dedicated-b.command.json",
    "migrate-migrations-target-dedicated-b.diagnostic.json",
    "migrate-migrations-target-shared-control.command.json",
    "migrate-migrations-target-shared-control.diagnostic.json",
    "migrate-migrations-target-shared.command.json",
    "migrate-migrations-target-shared.diagnostic.json",
    "schema-before-dedicated-a.json",
    "schema-before-dedicated-b.json",
    "schema-before-shared-control.json",
    "schema-before-shared.json",
];

struct Fixture {
    _root: tempfile::TempDir,
    backend: PathBuf,
    directory: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let root = tempfile::tempdir_in(crate::workspace::root_dir()).unwrap();
        let backend =
            crate::recovery::fixture_control::portable_path(&root.path().canonicalize().unwrap());
        let directory = backend
            .join(".local-tests")
            .join("g0097")
            .join("verification-retry");
        fs::create_dir_all(directory.join("audit")).unwrap();
        fs::create_dir_all(directory.join("before").join("databases")).unwrap();
        for name in [
            "login-before.tsv".to_owned(),
            "source-verification-retry-intent.json".to_owned(),
            format!("mysql-shared-control-{ID}.command.json"),
        ] {
            fs::write(
                directory.join("audit").join(name),
                b"synthetic audit bytes\n",
            )
            .unwrap();
        }
        for name in FIXED_BEFORE
            .iter()
            .map(|name| (*name).to_owned())
            .chain([format!("storage-layout-{ID}.json")])
        {
            fs::write(
                directory.join("before").join(name),
                b"synthetic opening bytes\n",
            )
            .unwrap();
        }
        Self {
            _root: root,
            backend,
            directory,
        }
    }

    fn read(&self) -> Result<Prefix> {
        read(&self.backend, &self.directory)
    }

    fn snapshot(&self) -> BTreeMap<String, Vec<u8>> {
        let mut result = BTreeMap::new();
        for (name, directory) in [
            ("audit", self.directory.join("audit")),
            ("before", self.directory.join("before")),
        ] {
            for entry in fs::read_dir(directory).unwrap() {
                let path = entry.unwrap().path();
                if path.is_file() {
                    result.insert(
                        format!("{name}/{}", path.file_name().unwrap().to_str().unwrap()),
                        fs::read(path).unwrap(),
                    );
                }
            }
        }
        result
    }
}

#[test]
fn binds_exact_opening_files_and_preserves_opaque_database_prefix() {
    let fixture = Fixture::new();
    let opaque = fixture
        .directory
        .join("before")
        .join("databases")
        .join("opaque.sql");
    fs::write(&opaque, b"first synthetic database prefix\n").unwrap();
    let original = fixture.snapshot();
    let prefix = fixture.read().unwrap();
    assert_eq!(prefix.directory, fixture.directory);
    assert_eq!(prefix.databases.as_path(), opaque.parent().unwrap());
    assert_eq!(
        prefix.intent,
        common::binding(
            &fixture
                .directory
                .join("audit")
                .join("source-verification-retry-intent.json")
        )
        .unwrap()
    );
    assert_eq!(prefix.directories.len(), 4);
    assert_eq!(prefix.files.len(), 18);
    assert_eq!(prefix.identities.len(), 18);
    let names = prefix
        .files
        .iter()
        .map(|file| file["path"].as_str().unwrap())
        .collect::<BTreeSet<_>>();
    assert_eq!(names, original.keys().map(String::as_str).collect());
    for file in &prefix.files {
        let relative = file["path"].as_str().unwrap();
        let bound = common::binding(&fixture.directory.join(relative)).unwrap();
        assert_eq!(file["bytes"], bound["bytes"]);
        assert_eq!(file["sha256"], bound["sha256"]);
        assert!(!relative.starts_with("before/databases/"));
    }
    prefix.verify(&fixture.backend).unwrap();
    assert_eq!(fixture.snapshot(), original);
    fs::write(&opaque, b"second synthetic database prefix\n").unwrap();
    prefix.verify(&fixture.backend).unwrap();
    assert_eq!(fixture.snapshot(), original);
    assert_eq!(
        fs::read(opaque).unwrap(),
        b"second synthetic database prefix\n"
    );
}

#[test]
fn changed_bytes_or_replaced_same_bytes_are_rejected_without_writes() {
    for replacement in [false, true] {
        let fixture = Fixture::new();
        let prefix = fixture.read().unwrap();
        let path = fixture.directory.join("audit").join("login-before.tsv");
        if replacement {
            let old = fixture
                .directory
                .join("before")
                .join("databases")
                .join("original-login.tsv");
            fs::rename(&path, &old).unwrap();
            fs::copy(old, &path).unwrap();
        } else {
            fs::write(&path, b"changed synthetic audit\n").unwrap();
        }
        let changed = fixture.snapshot();
        assert!(
            prefix.verify(&fixture.backend).is_err(),
            "replacement={replacement}"
        );
        assert_eq!(fixture.snapshot(), changed);
    }
}

#[test]
fn unknown_missing_misnamed_and_post_stage_members_are_rejected() {
    for relative in [
        "source-producer-intent.json",
        "source-producer-configuration.json",
        "source-tools",
        "failed.json",
        "source-runtime.json",
        "audit/login-after-old.tsv",
        "audit/failed.json",
        "before/image.json",
        "before/schema-after-shared.json",
        "before/source-producer-ready.json",
    ] {
        let fixture = Fixture::new();
        let path = fixture.directory.join(relative);
        if relative == "source-tools" {
            fs::create_dir(path).unwrap();
        } else {
            fs::write(path, b"unexpected\n").unwrap();
        }
        let original = fixture.snapshot();
        assert!(fixture.read().is_err(), "{relative}");
        assert_eq!(fixture.snapshot(), original, "{relative}");
        let path = fixture.directory.join(relative);
        if relative == "source-tools" {
            assert_eq!(fs::read_dir(path).unwrap().count(), 0);
        } else {
            assert_eq!(fs::read(path).unwrap(), b"unexpected\n");
        }
    }
    for (original, changed) in [
        ("audit/login-before.tsv", "audit/Login-before.tsv"),
        ("audit/login-before.tsv", "audit/missing.tsv"),
        (
            "before/schema-before-shared.json",
            "before/schema-before-SHARED.json",
        ),
        ("before/databases", "before/Databases"),
        ("audit", "Audit"),
    ] {
        let fixture = Fixture::new();
        let temporary = fixture.directory.join("rename-temporary");
        fs::rename(fixture.directory.join(original), &temporary).unwrap();
        fs::rename(&temporary, fixture.directory.join(changed)).unwrap();
        assert!(fixture.read().is_err(), "{original} -> {changed}");
    }
}

#[test]
fn variable_names_require_exact_lowercase_uuid_and_one_original_member() {
    for (directory, prefix, suffix) in [
        ("audit", "mysql-shared-control-", ".command.json"),
        ("before", "storage-layout-", ".json"),
    ] {
        for invalid in [
            "0123456789ABCDEF0123456789ABCDEF",
            "0123456789abcdef0123456789abcde",
            "0123456789abcdef0123456789abcdeg",
        ] {
            let fixture = Fixture::new();
            let parent = fixture.directory.join(directory);
            fs::rename(
                parent.join(format!("{prefix}{ID}{suffix}")),
                parent.join(format!("{prefix}{invalid}{suffix}")),
            )
            .unwrap();
            let original = fixture.snapshot();
            assert!(fixture.read().is_err(), "{directory}/{invalid}");
            assert_eq!(fixture.snapshot(), original);
        }
        let fixture = Fixture::new();
        let duplicate = fixture
            .directory
            .join(directory)
            .join(format!("{prefix}{}{suffix}", "f".repeat(32)));
        fs::write(duplicate, b"duplicate synthetic member\n").unwrap();
        let original = fixture.snapshot();
        assert!(fixture.read().is_err(), "duplicate {directory}");
        assert_eq!(fixture.snapshot(), original);
    }
}

#[test]
fn hardlinked_opening_files_are_rejected() {
    let fixture = Fixture::new();
    let path = fixture.directory.join("audit").join("login-before.tsv");
    let alias = fixture
        .directory
        .join("before")
        .join("databases")
        .join("hardlink.tsv");
    fs::hard_link(path, alias).unwrap();
    let original = fixture.snapshot();
    assert!(fixture.read().is_err());
    assert_eq!(fixture.snapshot(), original);
}

#[test]
fn missing_members_wrong_leaf_and_nonlexical_paths_are_rejected() {
    for relative in [
        "audit/login-before.tsv",
        "audit/source-verification-retry-intent.json",
        "before/migrate-migrations-control.diagnostic.json",
        "before/schema-before-dedicated-b.json",
    ] {
        let fixture = Fixture::new();
        fs::remove_file(fixture.directory.join(relative)).unwrap();
        let original = fixture.snapshot();
        assert!(fixture.read().is_err(), "{relative}");
        assert_eq!(fixture.snapshot(), original);
    }
    let fixture = Fixture::new();
    for path in [
        fixture.directory.join("..").join("verification-retry"),
        PathBuf::from("verification-retry"),
        fixture.directory.parent().unwrap().join("verification"),
    ] {
        assert!(read(&fixture.backend, &path).is_err(), "{path:?}");
    }
}

#[cfg(unix)]
#[test]
fn linked_opening_members_are_rejected_without_following_them() {
    use std::os::unix::fs::symlink;

    let fixture = Fixture::new();
    let path = fixture.directory.join("audit").join("login-before.tsv");
    let target = fixture
        .directory
        .join("before")
        .join("databases")
        .join("link-target.tsv");
    fs::rename(&path, &target).unwrap();
    symlink(&target, &path).unwrap();
    assert!(fixture.read().is_err());
    assert_eq!(fs::read(target).unwrap(), b"synthetic audit bytes\n");
}

fn close_fixture(fixture: &Fixture) -> PathBuf {
    let path = fixture.directory.join("failed.json");
    document::write_new(
        &path,
        &json!({"status":"failed","error":"SourceRuntimeError"}),
    )
    .unwrap();
    path
}

fn closed_snapshot(fixture: &Fixture) -> BTreeMap<String, Vec<u8>> {
    let mut files = fixture.snapshot();
    for entry in fs::read_dir(&fixture.directory).unwrap() {
        let path = entry.unwrap().path();
        if path.is_file() {
            files.insert(
                path.file_name().unwrap().to_str().unwrap().into(),
                fs::read(path).unwrap(),
            );
        }
    }
    files
}

#[test]
fn opening_and_closed_intakes_never_change_or_downgrade_the_selected_shape() {
    let fixture = Fixture::new();
    let opening = fixture.read().unwrap();
    assert!(opening.failure.is_none());
    let failure = close_fixture(&fixture);
    let original = closed_snapshot(&fixture);
    assert!(fixture.read().is_err());
    assert!(opening.verify(&fixture.backend).is_err());
    let closed = read_closed(&fixture.backend, &fixture.directory).unwrap();
    assert_eq!(closed.failure, Some(common::binding(&failure).unwrap()));
    assert_eq!(closed.files.len(), 19);
    assert_eq!(closed.identities.len(), 19);
    assert_eq!(closed.directories.len(), 4);
    closed.verify(&fixture.backend).unwrap();
    let opaque = closed.databases.join("failure.json");
    fs::write(&opaque, b"independent native DB intake owns these bytes\n").unwrap();
    closed.verify(&fixture.backend).unwrap();
    assert_eq!(closed_snapshot(&fixture), original);
    fs::remove_file(&failure).unwrap();
    assert!(closed.verify(&fixture.backend).is_err());
    assert!(read_closed(&fixture.backend, &fixture.directory).is_err());
    assert!(fixture.read().is_ok());
    assert_eq!(
        fs::read(opaque).unwrap(),
        b"independent native DB intake owns these bytes\n"
    );
}

#[test]
fn closed_intake_requires_the_exact_original_parent_failure() {
    let fixture = Fixture::new();
    let path = close_fixture(&fixture);
    for value in [
        json!({"status":"passed","error":"SourceRuntimeError"}),
        json!({"status":"failed","error":"OtherError"}),
        json!({"status":"failed","error":"SourceRuntimeError","extra":null}),
        json!({"status":"failed"}),
    ] {
        document::write_replace(&path, &value).unwrap();
        let original = closed_snapshot(&fixture);
        assert!(read_closed(&fixture.backend, &fixture.directory).is_err());
        assert_eq!(closed_snapshot(&fixture), original);
    }
}

#[test]
fn closed_verification_binds_failure_bytes_identity_and_single_link() {
    for case in ["bytes", "replacement", "hardlink"] {
        let fixture = Fixture::new();
        let path = close_fixture(&fixture);
        let closed = read_closed(&fixture.backend, &fixture.directory).unwrap();
        let original = fs::read(&path).unwrap();
        let backup = closed.databases.join("original-failed.json");
        match case {
            "bytes" => {
                let mut bytes = original.clone();
                bytes.push(b'\n');
                fs::write(&path, bytes).unwrap();
            }
            "replacement" => {
                fs::rename(&path, &backup).unwrap();
                fs::write(&path, &original).unwrap();
            }
            "hardlink" => fs::hard_link(&path, &backup).unwrap(),
            _ => unreachable!(),
        }
        let changed = closed_snapshot(&fixture);
        assert!(closed.verify(&fixture.backend).is_err(), "{case}");
        assert_eq!(closed_snapshot(&fixture), changed, "{case}");
    }
}

#[test]
fn closed_intake_keeps_exact_members_at_every_original_level() {
    for relative in [
        "source-runtime.json",
        "source-producer-intent.json",
        "audit/login-after-old.tsv",
        "before/image.json",
    ] {
        let fixture = Fixture::new();
        close_fixture(&fixture);
        fs::write(fixture.directory.join(relative), b"unexpected\n").unwrap();
        let original = closed_snapshot(&fixture);
        assert!(
            read_closed(&fixture.backend, &fixture.directory).is_err(),
            "{relative}"
        );
        assert_eq!(closed_snapshot(&fixture), original, "{relative}");
    }
}
