use super::*;
use crate::contract::CandidateFrontend;

fn apply_nested_candidate_for_test<F>(
    backend_dir: &Path,
    source: &Path,
    frontend_dir: &Path,
    candidate: &[u8],
    generate: F,
) -> Result<()>
where
    F: FnOnce(&Path) -> Result<()>,
{
    let frontend = CandidateFrontend::managed(source, frontend_dir)?;
    apply_candidate_stage(
        backend_dir,
        frontend.directory(),
        candidate,
        |_| Ok(()),
        generate,
        Some(&frontend),
    )
}

fn nested_frontend(relative: &str) -> (tempfile::TempDir, TestFrontend) {
    let source = generator_checkout();
    fs::write(source.path().join(relative), b"// bound generator\n").unwrap();
    generator_git(source.path(), &["add", "--", relative]);
    let target = TestFrontend::at(
        source
            .path()
            .join(".local-tests/business-generation-A1/workspace"),
    );
    fs::copy(source.path().join(relative), target.0.join(relative)).unwrap();
    (source, target)
}

#[test]
fn nested_candidate_uses_verified_entry_in_gitless_workspace() {
    for relative in GENERATOR_ENTRIES {
        let (source, frontend) = nested_frontend(relative);
        let original = source.path().join("openapi");
        fs::create_dir(&original).unwrap();
        let original_openapi = original.join("openapi.json");
        fs::write(&original_openapi, "原前端契约").unwrap();
        let source_path = source.path().canonicalize().unwrap();
        apply_nested_candidate_for_test(
            &frontend.backend(),
            &source_path,
            &frontend.0,
            candidate(),
            |staging| {
                assert_eq!(fs::read(staging.join(relative))?, b"// bound generator\n");
                assert!(!staging.join(".git").exists());
                fs::write(staging.join(CANDIDATE_MANAGED_PATHS[1]), b"derived")?;
                Ok(())
            },
        )
        .unwrap();
        assert_eq!(
            fs::read(frontend.0.join("openapi/openapi.json")).unwrap(),
            candidate()
        );
        assert_eq!(
            fs::read(frontend.0.join(CANDIDATE_MANAGED_PATHS[1])).unwrap(),
            b"derived"
        );
        assert_eq!(fs::read_to_string(original_openapi).unwrap(), "原前端契约");
        assert!(!original.join(".xtask-contract.lock").exists());
    }
}

#[test]
fn nested_candidate_rejects_wrong_root_ambiguity_and_drift() {
    let [legacy, current] = GENERATOR_ENTRIES;
    let (source, frontend) = nested_frontend(current);
    let empty_suffix = source
        .path()
        .join(".local-tests/business-generation-/workspace");
    fs::create_dir_all(&empty_suffix).unwrap();
    let outside = TestFrontend::new();
    let reject = |target: &Path| {
        apply_nested_candidate_for_test(
            &frontend.backend(),
            source.path(),
            target,
            candidate(),
            |_| panic!("非法候选不得运行生成入口"),
        )
        .unwrap_err();
    };
    for target in [
        source.path(),
        frontend.0.parent().unwrap(),
        &empty_suffix,
        &outside.0,
    ] {
        reject(target);
    }
    fs::write(frontend.0.join(".git"), b"gitdir: unrelated\n").unwrap();
    reject(&frontend.0);
    fs::remove_file(frontend.0.join(".git")).unwrap();
    fs::write(frontend.0.join(legacy), b"// alternate\n").unwrap();
    reject(&frontend.0);
    fs::remove_file(frontend.0.join(legacy)).unwrap();
    fs::write(frontend.0.join(current), b"// mismatched copy\n").unwrap();
    reject(&frontend.0);
    assert!(!frontend.0.join(".local-tests").exists());

    fs::copy(source.path().join(current), frontend.0.join(current)).unwrap();
    let error = apply_nested_candidate_for_test(
        &frontend.backend(),
        source.path(),
        &frontend.0,
        candidate(),
        |_| {
            fs::write(source.path().join(current), b"// source drift\n")?;
            Ok(())
        },
    )
    .unwrap_err();
    assert!(
        error
            .to_string()
            .contains("入口或 Git 来源在事务期间发生变化")
    );
    assert!(!frontend.0.join("openapi/candidate.json").exists());
    assert_eq!(
        fs::read_to_string(frontend.backend().join("openapi/openapi.json")).unwrap(),
        "original-backend-openapi"
    );
}

#[cfg(any(unix, windows))]
#[test]
fn nested_candidate_rejects_linked_workspace_before_staging() {
    let (source, frontend) = nested_frontend(GENERATOR_ENTRIES[1]);
    let parent = source.path().join(".local-tests/business-generation-B2");
    fs::create_dir(&parent).unwrap();
    let workspace = parent.join("workspace");
    #[cfg(unix)]
    std::os::unix::fs::symlink(&frontend.0, &workspace).unwrap();
    #[cfg(windows)]
    assert!(
        std::process::Command::new("cmd.exe")
            .args(["/D", "/C", "mklink", "/J", "workspace"])
            .arg(
                Path::new("..")
                    .join("business-generation-A1")
                    .join("workspace")
            )
            .current_dir(&parent)
            .status()
            .unwrap()
            .success()
    );
    let result = apply_nested_candidate_for_test(
        &frontend.backend(),
        source.path(),
        &workspace,
        candidate(),
        |_| panic!("链接候选不得运行生成入口"),
    );
    #[cfg(unix)]
    fs::remove_file(&workspace).unwrap();
    #[cfg(windows)]
    fs::remove_dir(&workspace).unwrap();
    assert!(result.unwrap_err().to_string().contains("junction"));
    assert!(!frontend.0.join(".local-tests").exists());
}
