use super::super::{Source, sources};
use super::*;
use sha2::{Digest, Sha256};

const CODE: &str = "xtask/src/tool.rs";

struct Fixture {
    directory: tempfile::TempDir,
    program: PathBuf,
    files: Vec<Source>,
}

impl Fixture {
    fn new() -> Self {
        let base = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .join(".local-tests/origin-source-guard-tests");
        fs::create_dir_all(&base).unwrap();
        let directory = tempfile::tempdir_in(base).unwrap();
        let root = directory.path();
        fs::create_dir_all(root.join("xtask/src/empty")).unwrap();
        fs::create_dir(root.join(".local-tests")).unwrap();
        fs::write(root.join(CODE), "private source sentinel").unwrap();
        fs::write(root.join(sources::POLICY), r#"{"format_version":1,"files":["xtask/source-inventory.json"],"trees":["xtask/src"],"excluded_directories":[]}"#).unwrap();
        let program = root.join("copy.exe");
        fs::write(&program, "isolated image").unwrap();
        let digest = |path: &Path| hex::encode(Sha256::digest(fs::read(path).unwrap()));
        let files: Vec<_> = sources::discover(root)
            .unwrap()
            .into_iter()
            .map(|path| Source {
                sha256: digest(&root.join(&path)),
                path,
            })
            .collect();
        let binding = serde_json::json!({
            "format_version":1, "kind":"frontend-origin-tool",
            "executable":{"path":windows_description_path(&program.canonicalize().unwrap()).unwrap(),"sha256":digest(&program)},
            "sources":files,
        });
        fs::write(root.join(BINDING), serde_json::to_vec(&binding).unwrap()).unwrap();
        Self {
            directory,
            program,
            files,
        }
    }

    fn request(&self) -> Request {
        let bytes = serde_json::to_vec(&serde_json::json!({
            "format_version":1, "root": self.directory.path(), "sources": self.files
        }))
        .unwrap();
        parse(&mut bytes.as_slice()).unwrap()
    }

    fn open(&self, before_hold: impl FnOnce()) -> Result<ProtectedSources> {
        ProtectedSources::bind(
            self.request(),
            Compiled {
                root: self.directory.path().canonicalize().unwrap(),
                files: self.files.clone(),
            },
            &self.program,
            before_hold,
        )
    }
}

#[test]
fn protected_sources_match_full_token_hold_each_input_and_close_once() {
    let fixture = Fixture::new();
    let root = fixture.directory.path();
    let baseline = verify(&fixture.request(), root, &fixture.files, |_, _| {}).unwrap();
    let held = fixture.open(|| {}).unwrap();
    assert_eq!(&baseline, held.token());
    for name in [CODE, sources::POLICY, BINDING, "copy.exe"] {
        let file = root.join(name);
        assert!(fs::OpenOptions::new().write(true).open(&file).is_err());
        assert!(fs::rename(&file, root.join("replacement")).is_err());
        assert!(fs::remove_file(&file).is_err());
    }
    assert!(fs::rename(root.join("xtask/src/empty"), root.join("moved")).is_err());
    fs::write(root.join(".local-tests/unrelated.json"), "{}").unwrap();
    held.checkpoint().unwrap();
    held.finish().unwrap();
    assert!(held.checkpoint().is_err());
    assert!(held.finish().is_err());
    drop(held);
    fs::write(root.join(CODE), "changed").unwrap();
    assert!(fixture.open(|| {}).is_err());
}

#[test]
fn protected_sources_reject_incomplete_or_mismatched_inputs() {
    assert!(ProtectedSources::open(b"{}").is_err());
    for name in [CODE, sources::POLICY, BINDING, "copy.exe"] {
        let fixture = Fixture::new();
        let root = fixture.directory.path();
        let path = root.join(name);
        let alias = root.join("alias");
        fs::hard_link(&path, &alias).unwrap();
        assert!(fixture.open(|| {}).is_err());
        fs::remove_file(alias).unwrap();
        fs::write(&path, "private sentinel").unwrap();
        assert!(fixture.open(|| {}).is_err());
    }
    let fixture = Fixture::new();
    let binding = fixture.directory.path().join(BINDING);
    let bytes = fs::read(&binding).unwrap();
    let mut forged: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    forged["executable"]["path"] = serde_json::json!(fixture.directory.path().join("other.exe"));
    fs::write(&binding, serde_json::to_vec(&forged).unwrap()).unwrap();
    assert!(fixture.open(|| {}).is_err());
    fs::remove_file(binding).unwrap();
    assert!(fixture.open(|| {}).is_err());
}

#[test]
fn protected_sources_reject_drift_during_handoff_and_checkpoints() {
    for name in [
        CODE,
        sources::POLICY,
        BINDING,
        "copy.exe",
        "xtask/src/empty",
    ] {
        let fixture = Fixture::new();
        let root = fixture.directory.path();
        let path = root.join(name);
        let swapped = root.join("before");
        let result = fixture.open(|| {
            fs::rename(&path, &swapped).unwrap();
            if swapped.is_dir() {
                fs::create_dir(&path).unwrap();
            } else {
                fs::copy(&swapped, &path).unwrap();
            }
        });
        assert!(result.is_err());
    }
    let fixture = Fixture::new();
    for directory in [true, false] {
        let held = fixture.open(|| {}).unwrap();
        let added = fixture.directory.path().join("xtask/src/empty/new");
        if directory {
            fs::create_dir(&added).unwrap();
        } else {
            fs::write(&added, "unexpected").unwrap();
        }
        assert!(held.checkpoint().is_err());
        if directory {
            fs::remove_dir(&added).unwrap();
        } else {
            fs::remove_file(&added).unwrap();
        }
        assert!(held.checkpoint().is_err());
        assert!(held.finish().is_err());
    }
}

#[test]
fn protected_sources_terminal_check_rejects_new_members_and_token_or_binding_drift() {
    let fixture = Fixture::new();
    let root = fixture.directory.path();
    {
        let mut held = fixture.open(|| {}).unwrap();
        held.token.sha256.clear();
        assert!(held.finish().is_err());
    }
    {
        let mut held = fixture.open(|| {}).unwrap();
        held.binding.push(b' ');
        assert!(held.finish().is_err());
    }
    let held = fixture.open(|| {}).unwrap();
    fs::create_dir(root.join("xtask/src/new")).unwrap();
    assert!(held.finish().is_err());
}
