use super::*;

fn fixture() -> tempfile::TempDir {
    let parent = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.local-tests/frontend-runtime");
    fs::create_dir_all(&parent).unwrap();
    tempfile::tempdir_in(parent).unwrap()
}

fn package(root: &Path, source: &[u8], installed: bool) {
    fs::create_dir_all(root).unwrap();
    fs::write(root.join("package.json"), source).unwrap();
    if installed {
        fs::create_dir(root.join("node_modules")).unwrap();
        fs::write(
            root.join("node_modules/.modules.yaml"),
            "layoutVersion: 5\n",
        )
        .unwrap();
    }
}

#[test]
fn source_only_candidate_reuses_matching_installed_ancestor() {
    let fixture = fixture();
    let original = fixture.path().join("前端 with spaces");
    package(&original, b"{\"name\":\"frontend\"}", true);
    for entry in ["cli.mjs", "cli.ts"] {
        let candidate = original.join(".local-tests").join(entry).join("workspace");
        package(&candidate, b"{\"name\":\"frontend\"}", false);
        let directory = candidate.join("scripts/resource-render");
        fs::create_dir_all(&directory).unwrap();
        let script = directory.join(entry);
        fs::write(&script, "fixture renderer").unwrap();

        assert_eq!(renderer_entry(&candidate).unwrap(), script);
        assert_eq!(runtime_root(&candidate).unwrap(), original);
        assert!(!candidate.join(".git").exists());
        assert!(!candidate.join("node_modules").exists());
    }
}

#[test]
fn renderer_entry_rejects_missing_duplicate_and_non_file_before_runtime_lookup() {
    let fixture = fixture();
    let frontend = fixture.path().join("candidate/workspace");
    package(&frontend, b"{\"name\":\"frontend\"}", false);
    let directory = frontend.join("scripts/resource-render");
    fs::create_dir_all(&directory).unwrap();
    let error = invoke(fixture.path(), &frontend, b"").unwrap_err();
    assert!(error.message.contains("cli.mjs 和 cli.ts 均不存在"));

    fs::write(directory.join("cli.mjs"), "legacy fixture").unwrap();
    let current = directory.join("cli.ts");
    fs::write(&current, "current fixture").unwrap();
    let error = invoke(fixture.path(), &frontend, b"").unwrap_err();
    assert!(error.message.contains("cli.mjs 与 cli.ts 中唯一"));

    fs::remove_file(&current).unwrap();
    fs::create_dir(&current).unwrap();
    let error = invoke(fixture.path(), &frontend, b"").unwrap_err();
    assert!(error.message.contains("入口必须是普通文件"));
    assert!(!frontend.join("node_modules").exists());
}

#[cfg(unix)]
#[test]
fn renderer_entry_rejects_linked_file_and_directory() {
    use std::os::unix::fs::symlink;

    let fixture = fixture();
    let candidate = fixture.path().join("workspace");
    let directory = candidate.join("scripts/resource-render");
    fs::create_dir_all(&directory).unwrap();
    let script = directory.join("cli.ts");
    fs::write(&script, "fixture renderer").unwrap();
    symlink(&script, directory.join("cli.mjs")).unwrap();
    assert!(
        renderer_entry(&candidate)
            .unwrap_err()
            .message
            .contains("入口必须是普通文件")
    );

    let other = fixture.path().join("other");
    fs::create_dir(&other).unwrap();
    symlink(candidate.join("scripts"), other.join("scripts")).unwrap();
    assert!(
        renderer_entry(&other)
            .unwrap_err()
            .message
            .contains("目录必须是普通目录")
    );
}

#[test]
fn nearest_installed_environment_mismatch_does_not_fall_back() {
    let fixture = fixture();
    let original = fixture.path().join("frontend");
    let middle = original.join(".local-tests/middle");
    let candidate = middle.join("workspace");
    package(&original, b"{\"name\":\"wanted\"}", true);
    package(&middle, b"{\"name\":\"different\"}", true);
    package(&candidate, b"{\"name\":\"wanted\"}", false);
    let error = runtime_root(&candidate).unwrap_err();
    assert!(error.message.contains("不一致"));
    assert!(error.message.contains("本批未安装"));
}

#[test]
fn missing_installed_environment_is_rejected_without_installing() {
    let fixture = fixture();
    let frontend = fixture.path().join("frontend");
    package(&frontend, b"{\"name\":\"frontend\"}", false);
    let error = runtime_root(&frontend).unwrap_err();
    assert!(error.message.contains("没有找到匹配"));
    assert!(
        error
            .suggestion
            .contains("corepack pnpm install --frozen-lockfile")
    );
    assert_eq!(fs::read_dir(frontend).unwrap().count(), 1);
}
