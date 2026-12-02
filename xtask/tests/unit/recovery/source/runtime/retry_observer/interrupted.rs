use super::super::DIRECTORY;
use super::*;
use std::path::PathBuf;

struct Fixture {
    root: tempfile::TempDir,
    generation: PathBuf,
    observer: PathBuf,
    owner: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let root = tempfile::tempdir_in(crate::workspace::root_dir()).unwrap();
        let path =
            crate::recovery::fixture_control::portable_path(&root.path().canonicalize().unwrap());
        let run = path.join("run");
        let generation = run.join("g0097");
        let observer = path.join(DIRECTORY);
        let owner = run.join("run.lock").join("owner.json");
        for directory in [
            generation.join(RETRY_DIRECTORY),
            run.join("results"),
            run.join("run.lock"),
            observer.clone(),
        ] {
            fs::create_dir_all(directory).unwrap();
        }
        for file in [
            run.join("results").join("0097.json"),
            owner.clone(),
            observer.join("intent.json"),
            observer.join("process.json"),
        ] {
            document::write_new(&file, &json!({"fixture":"original"})).unwrap();
        }
        for name in ["stdout.log", "stderr.log"] {
            fs::write(observer.join(name), b"").unwrap();
        }
        Self {
            root,
            generation,
            observer,
            owner,
        }
    }

    fn read(&self) -> Result<Originals> {
        read_originals(&self.generation, &self.observer, &self.owner)
    }

    fn snapshot(&self) -> Vec<(PathBuf, Vec<u8>)> {
        let mut pending = vec![self.root.path().to_path_buf()];
        let mut files = Vec::new();
        while let Some(directory) = pending.pop() {
            for entry in fs::read_dir(directory).unwrap() {
                let entry = entry.unwrap();
                if entry.file_type().unwrap().is_dir() {
                    pending.push(entry.path());
                } else {
                    files.push((entry.path(), fs::read(entry.path()).unwrap()));
                }
            }
        }
        files.sort_by(|left, right| left.0.cmp(&right.0));
        files
    }
}

fn registered_originals() -> Originals {
    let start = json!({"path":Path::new(RUN).join("results/0097.json"),
        "bytes":17,"sha256":START_SHA});
    let output = Path::new(RUN)
        .join("g0097")
        .join(RETRY_DIRECTORY)
        .join("source-runtime.json");
    Originals {
        files: json!({
            "intent.json":{"sha256":INTENT_SHA},
            "process.json":{"sha256":PROCESS_SHA},
            "stdout.log":{"sha256":EMPTY_SHA},
            "stderr.log":{"sha256":EMPTY_SHA},
        }),
        owner: json!({"sha256":OWNER_SHA}),
        start: start.clone(),
        intent: json!({"operation":MODE,"original_start":start["path"],
            "output":output,"tool":TOOL,"tool_sha256":TOOL_SHA}),
        process: json!({"mode":MODE,"pid":45124,
            "created_utc":"2026-11-28T22:55:10.9140270Z",
            "output":output,"tool_sha256":TOOL_SHA}),
        owner_document: json!({"format_version":1,"directory":RUN,
            "manifest_sha256":"a".repeat(64),"identity":{
                "pid":45124,"started":"134403801109140270","executable":TOOL}}),
        directories: [(1, 2), (3, 4), (5, 6)],
        identities: vec![(7, 8); 6],
    }
}

fn boot_proof(date: &str) -> Value {
    let time = time::OffsetDateTime::parse(
        &format!("{date}Z"),
        &time::format_description::well_known::Rfc3339,
    )
    .unwrap();
    let boot = u64::try_from(time.unix_timestamp() + 11_644_473_600).unwrap() * 10_000_000;
    let uptime = 3600 * 10_000_000_u64;
    json!({"format_version":1,"kind":"host-boot-proof","source":"GetTickCount64",
        "margin_seconds":300,"observed_ticks":boot+uptime,"uptime_ticks":uptime,
        "boot_ticks":boot,"boot_time":format!("{date}+00:00")})
}

#[test]
fn interrupted_originals_bind_four_files_owner_and_original_start_without_writes() {
    let fixture = Fixture::new();
    let before = fixture.snapshot();
    let originals = fixture.read().unwrap();
    assert_eq!(originals.files.as_object().unwrap().len(), 4);
    assert_eq!(originals.identities.len(), 6);
    assert_eq!(originals.owner, common::binding(&fixture.owner).unwrap());
    assert_eq!(
        originals.start,
        common::binding(
            &fixture
                .generation
                .parent()
                .unwrap()
                .join("results")
                .join("0097.json")
        )
        .unwrap()
    );
    assert!(originals == fixture.read().unwrap());
    assert_eq!(before, fixture.snapshot());
}

#[test]
fn interrupted_originals_reject_missing_forged_or_published_members_without_writes() {
    for name in [
        "intent.json",
        "process.json",
        "stdout.log",
        "stderr.log",
        "start",
        "owner",
        "exit.json",
        "unknown-owner",
        "published",
        "nonempty-log",
    ] {
        let fixture = Fixture::new();
        match name {
            "start" => fs::remove_file(
                fixture
                    .generation
                    .parent()
                    .unwrap()
                    .join("results")
                    .join("0097.json"),
            ),
            "owner" => fs::remove_file(&fixture.owner),
            "exit.json" => fs::write(fixture.observer.join(name), b"{}"),
            "unknown-owner" => fs::write(fixture.owner.parent().unwrap().join(name), b"{}"),
            "published" => fs::write(
                fixture
                    .generation
                    .join(RETRY_DIRECTORY)
                    .join("source-runtime.json"),
                b"{}",
            ),
            "nonempty-log" => fs::write(fixture.observer.join("stderr.log"), b"unexpected"),
            _ => fs::remove_file(fixture.observer.join(name)),
        }
        .unwrap();
        let before = fixture.snapshot();
        assert!(fixture.read().is_err(), "{name}");
        assert_eq!(before, fixture.snapshot(), "{name}");
    }
}

#[test]
fn interrupted_originals_reject_linked_inputs_and_detect_byte_or_identity_changes() {
    for name in [
        "intent.json",
        "process.json",
        "stdout.log",
        "stderr.log",
        "owner",
        "start",
    ] {
        let fixture = Fixture::new();
        let path = match name {
            "owner" => fixture.owner.clone(),
            "start" => fixture
                .generation
                .parent()
                .unwrap()
                .join("results/0097.json"),
            _ => fixture.observer.join(name),
        };
        fs::hard_link(path, fixture.root.path().join("alias")).unwrap();
        let before = fixture.snapshot();
        assert!(fixture.read().is_err(), "{name}");
        assert_eq!(before, fixture.snapshot());
    }
    let fixture = Fixture::new();
    let originals = fixture.read().unwrap();
    let path = fixture.observer.join("intent.json");
    let bytes = fs::read(&path).unwrap();
    fs::write(&path, b"{\"fixture\":\"changed\"}").unwrap();
    let changed = fixture.read().unwrap();
    assert_ne!(originals.files["intent.json"], changed.files["intent.json"]);
    assert!(originals != changed);
    fs::write(&path, &bytes).unwrap();
    assert!(originals == fixture.read().unwrap());
    fs::rename(&path, fixture.root.path().join("original-intent.json")).unwrap();
    fs::write(&path, bytes).unwrap();
    let replacement = fixture.read().unwrap();
    assert_eq!(originals.files, replacement.files);
    assert_ne!(originals.identities, replacement.identities);
    assert!(originals != replacement);
}

#[test]
fn interrupted_paths_accept_only_the_registered_h97_source_and_owner() {
    let originals = registered_originals();
    let generation = Path::new(RUN).join("g0097");
    let observer = Path::new(OBSERVER);
    let owner = Path::new(RUN).join("run.lock/owner.json");
    assert!(validate_paths(&originals.start, &generation, observer, &owner).is_ok());
    for (field, value) in [
        ("path", json!(Path::new(RUN).join("results/0096.json"))),
        ("sha256", json!("0".repeat(64))),
        ("extra", json!(true)),
    ] {
        let mut start = originals.start.clone();
        start[field] = value;
        assert!(
            validate_paths(&start, &generation, observer, &owner).is_err(),
            "{field}"
        );
    }
    for (generation, observer, owner) in [
        (
            Path::new(RUN).join("g0096"),
            observer.to_path_buf(),
            owner.clone(),
        ),
        (generation.clone(), observer.join("other"), owner.clone()),
        (
            generation.clone(),
            observer.to_path_buf(),
            owner.with_file_name("other.json"),
        ),
    ] {
        assert!(validate_paths(&originals.start, &generation, &observer, &owner).is_err());
    }
}

#[test]
fn interrupted_registration_rejects_unrelated_hashes_paths_tools_and_process_identity() {
    let valid = registered_originals();
    let start = valid.start.clone();
    assert_eq!(
        validate_registration(&start, &valid).unwrap(),
        json!({"pid":45124,"started":"134403801109140270","executable":TOOL})
    );
    for (section, field, value) in [
        ("start", "sha256", json!("0".repeat(64))),
        ("owner", "sha256", json!("0".repeat(64))),
        ("intent.json", "sha256", json!("0".repeat(64))),
        ("process.json", "sha256", json!("0".repeat(64))),
        ("stdout.log", "sha256", json!("0".repeat(64))),
        ("stderr.log", "sha256", json!("0".repeat(64))),
        ("owner_document", "format_version", json!(2)),
        (
            "owner_document",
            "directory",
            json!(Path::new(RUN).join("other")),
        ),
        (
            "owner_document",
            "identity",
            json!({"pid":45125,"started":STARTED.to_string(),"executable":TOOL}),
        ),
        ("owner_document", "extra", json!(true)),
        ("intent", "operation", json!("source-verify")),
        (
            "intent",
            "original_start",
            json!(Path::new(RUN).join("results/0096.json")),
        ),
        (
            "intent",
            "output",
            json!(Path::new(RUN).join("g0097/verification/source-runtime.json")),
        ),
        (
            "intent",
            "tool",
            json!(Path::new(TOOL).with_file_name("other.exe")),
        ),
        ("intent", "tool_sha256", json!("0".repeat(64))),
        ("process", "mode", json!("source-verify")),
        ("process", "pid", json!(45125)),
        (
            "process",
            "created_utc",
            json!("2026-11-28T22:55:10.9140271Z"),
        ),
        (
            "process",
            "output",
            json!(Path::new(RUN).join("g0096/verification-retry/source-runtime.json")),
        ),
        ("process", "tool_sha256", json!("0".repeat(64))),
    ] {
        let mut originals = registered_originals();
        let selected = match section {
            "start" => &mut originals.start,
            "owner" => &mut originals.owner,
            "owner_document" => &mut originals.owner_document,
            "intent" => &mut originals.intent,
            "process" => &mut originals.process,
            file => &mut originals.files[file],
        };
        selected[field] = value;
        assert!(
            validate_registration(&start, &originals).is_err(),
            "{section}.{field}"
        );
    }
    for (field, value) in [
        ("started", json!("134403801109140271")),
        (
            "executable",
            json!(Path::new(TOOL).with_file_name("other.exe")),
        ),
    ] {
        let mut originals = registered_originals();
        originals.owner_document["identity"][field] = value;
        assert!(
            validate_registration(&start, &originals).is_err(),
            "identity.{field}"
        );
    }
}

#[test]
fn interrupted_host_requires_a_later_proven_boot_and_absent_original_pid() {
    let identity = json!({"pid":45124,"started":"134403801109140270","executable":TOOL});
    let proof = boot_proof("2026-12-01T00:00:00");
    assert_eq!(
        check_host(&identity, &proof, Ok(None)).unwrap(),
        proof["boot_ticks"].as_u64().unwrap()
    );
    let old_boot = boot_proof("2026-11-28T00:00:00");
    assert!(check_host(&identity, &old_boot, Ok(None)).is_err());
    for current in [
        identity.clone(),
        json!({"pid":45124,"started":"134405000000000000","executable":"C:/synthetic/reused.exe"}),
        json!({}),
    ] {
        assert!(check_host(&identity, &proof, Ok(Some(current))).is_err());
    }
    assert!(
        check_host(
            &identity,
            &proof,
            Err("synthetic identity query failure".into())
        )
        .is_err()
    );
    for (field, value) in [
        ("source", json!("untrusted")),
        ("margin_seconds", json!(0)),
        (
            "boot_ticks",
            json!(proof["boot_ticks"].as_u64().unwrap() + 1),
        ),
        ("boot_time", json!("2026-12-02T00:00:00+00:00")),
    ] {
        let mut invalid = proof.clone();
        invalid[field] = value;
        assert!(
            check_host(&identity, &invalid, Ok(None)).is_err(),
            "{field}"
        );
    }
}

#[test]
fn interrupted_paths_accept_only_the_exact_original_or_archived_owner() {
    let originals = registered_originals();
    let generation = Path::new(RUN).join("g0097");
    let observer = Path::new(OBSERVER);
    let archived = generation
        .join("reboot-interruption")
        .join("run.lock")
        .join("owner.json");
    assert!(validate_paths(&originals.start, &generation, observer, &archived).is_ok());
    for owner in [
        archived.with_file_name("other.json"),
        Path::new(RUN).join("g0096/reboot-interruption/run.lock/owner.json"),
        generation.join("other/run.lock/owner.json"),
        generation.join("reboot-interruption/other/owner.json"),
    ] {
        assert!(validate_paths(&originals.start, &generation, observer, &owner).is_err());
    }
}

#[test]
fn interrupted_archived_originals_do_not_inspect_the_current_run_lock() {
    let fixture = Fixture::new();
    let original = fixture.read().unwrap();
    let archived = fixture
        .generation
        .join("reboot-interruption")
        .join("run.lock")
        .join("owner.json");
    fs::create_dir_all(archived.parent().unwrap()).unwrap();
    fs::rename(&fixture.owner, &archived).unwrap();
    fs::write(&fixture.owner, b"current unrelated owner").unwrap();
    fs::write(
        fixture.owner.parent().unwrap().join("current-member.json"),
        b"unrelated current member",
    )
    .unwrap();
    let before = fixture.snapshot();
    let actual = read_originals(&fixture.generation, &fixture.observer, &archived).unwrap();
    assert_eq!(actual.owner, common::binding(&archived).unwrap());
    assert_eq!(actual.owner_document, original.owner_document);
    assert_eq!(actual.identities, original.identities);
    assert_eq!(before, fixture.snapshot());
}

#[test]
fn interrupted_declared_owner_preserves_the_original_descriptor_and_file_identities() {
    let original_path = Path::new(RUN).join("run.lock/owner.json");
    let archived_path = Path::new(RUN).join("g0097/reboot-interruption/run.lock/owner.json");
    for actual_path in [&original_path, &archived_path] {
        for declared_path in [&original_path, &archived_path] {
            let mut originals = registered_originals();
            originals.owner = json!({"path":actual_path,"bytes":613,"sha256":OWNER_SHA});
            let declared = json!({"path":declared_path,"bytes":613,"sha256":OWNER_SHA});
            let identities = originals.identities.clone();
            let directories = originals.directories;
            declare_owner(&declared, &mut originals).unwrap();
            assert_eq!(originals.owner, declared);
            assert_eq!(originals.identities, identities);
            assert_eq!(originals.directories, directories);
        }
    }
    for (field, value) in [
        ("sha256", json!("0".repeat(64))),
        ("bytes", json!(614)),
        ("path", json!(Path::new(RUN).join("g0097/other/owner.json"))),
        ("extra", json!(true)),
    ] {
        let mut originals = registered_originals();
        originals.owner = json!({"path":archived_path,"bytes":613,"sha256":OWNER_SHA});
        let before = originals.owner.clone();
        let identities = originals.identities.clone();
        let mut declared = json!({"path":original_path,"bytes":613,"sha256":OWNER_SHA});
        declared[field] = value;
        assert!(declare_owner(&declared, &mut originals).is_err(), "{field}");
        assert_eq!(originals.owner, before, "{field}");
        assert_eq!(originals.identities, identities, "{field}");
    }
}
