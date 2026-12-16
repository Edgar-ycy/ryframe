//! 现行 CI 的影响回放。只调用实际分类、计划和汇总，不启动嵌套门禁。
use super::{
    ChangeStatus, OwnershipEntry, OwnershipManifest, ResourceGateInput, ResourceGateMode, analyze,
    decision_for, enforce_targeted_activation, full_fallback_reason_for_paths, parse_name_status,
    parse_resource_definition, should_run_for_paths,
};
use crate::{
    Result,
    check::WorkspaceGraph,
    ci::{self, CiJob},
    cli::{RequiredEvent, RequiredJobResult, RequiredNeed, RequiredOptions},
    process::command_output_quiet,
};
use sha2::{Digest, Sha256};
use std::{collections::BTreeMap, fs, path::Path};

// git diff --name-status -z --find-renames <base> <head> --
// 保留实际顺序、旧路径和状态字节，可在浅检出中回放，无需远端或历史对象。
// 508b60d6ee8b1d4348d41011de5ae4c72e45c4b5..e464a16aca2ac0dbcbd1c15735d97c5c75430779
const DEVEX_AND_RECOVERY: &str = concat!(
    "M\0xtask/src/devex/runtime_native/configuration.rs\0",
    "M\0xtask/src/recovery/clone/native/copy_transfer/authority.rs\0",
    "M\0xtask/src/recovery/fixture_control/source_pair/execution/held_target.rs\0",
    "M\0xtask/tests/internal/devex_runtime.rs\0",
    "A\0xtask/tests/unit/recovery/clone/native/copy_transfer/authority.rs\0",
    "M\0xtask/tests/unit/recovery/fixture_control/source_pair/execution.rs\0",
);

// 1fc6fdaedbf6009f9cab821db4db82be1505793d..433259d64749f2e9b82b99b535b6fc5694728fa2
const RECOVERY_AND_RENAMES: &str = concat!(
    "M\0docs/operations.en.md\0",
    "M\0docs/operations.md\0",
    "M\0xtask/src/recovery/clone/native/target_verify/fresh/initialize/initial.rs\0",
    "M\0xtask/src/recovery/clone/native/target_verify/fresh/initialize/mod.rs\0",
    "M\0xtask/src/recovery/clone/native/target_verify/fresh/resources.rs\0",
    "M\0xtask/src/recovery/clone/native/target_verify/fresh/successor.rs\0",
    "M\0xtask/src/recovery/clone/native/target_verify/fresh/verify.rs\0",
    "M\0xtask/src/recovery/clone/native/target_verify/fresh/verify/inputs.rs\0",
    "M\0xtask/src/recovery/clone/native/target_verify/fresh/verify/window.rs\0",
    "M\0xtask/src/recovery/clone/native/target_verify/published.rs\0",
    "M\0xtask/src/recovery/clone/native/target_verify/resume_baseline.rs\0",
    "M\0xtask/src/recovery/clone/native/target_verify/resume_observations.rs\0",
    "M\0xtask/src/recovery/source/evidence/reference_workflow/restore/interrupted.rs\0",
    "M\0xtask/src/recovery/source/evidence/reference_workflow/restore/interrupted/continuation_objects.rs\0",
    "M\0xtask/src/recovery/source/evidence/reference_workflow/restore/interrupted/continuation_plan.rs\0",
    "M\0xtask/src/recovery/source/evidence/reference_workflow/restore/interrupted/continuation_run.rs\0",
    "M\0xtask/tests/internal/export_native/schedule_order.rs\0",
    "R100\0xtask/src/recovery/source/evidence/reference_workflow/restore/interrupted/continuation_objects_tests.rs\0xtask/tests/unit/recovery/source/evidence/reference_workflow/restore/interrupted/continuation_objects.rs\0",
    "R100\0xtask/src/recovery/source/evidence/reference_workflow/restore/interrupted/continuation_plan_tests.rs\0xtask/tests/unit/recovery/source/evidence/reference_workflow/restore/interrupted/continuation_plan.rs\0",
    "R100\0xtask/src/recovery/source/evidence/reference_workflow/restore/interrupted/continuation_run_tests.rs\0xtask/tests/unit/recovery/source/evidence/reference_workflow/restore/interrupted/continuation_run.rs\0",
);

const FULL_STEPS: [&str; 6] = [
    "resource-drift",
    "full-rust-gate",
    "full-integration",
    "permission-contract",
    "migration-contract",
    "full-consumer-contract",
];
const PUSH: [CiJob; 4] = [
    CiJob::Preflight,
    CiJob::RustGate,
    CiJob::ResourceGate,
    CiJob::Integration,
];

// 用一个可定向的资源变化作对照，避免所有用例都因缺少 ownership 而回退。
fn fixture(raw: &str) -> ResourceGateInput {
    let changes = parse_name_status(raw).unwrap();
    let ownership = OwnershipManifest {
        format_version: 1,
        generator_version: "1".into(),
        entries: vec![OwnershipEntry {
            resource: "post".into(),
            root: "backend".into(),
            path: "crates/ryframe-api/src/generated/post.rs".into(),
            fingerprint: "a".repeat(64),
        }],
    };
    let catalog = |field: &str| {
        ["post", "notice", "order"]
            .into_iter()
            .map(|name| {
                let path = format!("catalog/resources/{name}.toml");
                let field = if name == "post" { field } else { "title" };
                let source = format!("[resource]\nname = '{name}'\n[[fields]]\nname = '{field}'");
                let definition = parse_resource_definition(&path, &source).unwrap();
                (path, definition)
            })
            .collect()
    };
    let modifies_post = changes
        .iter()
        .any(|c| c.path == "catalog/resources/post.toml" && c.status == ChangeStatus::Modified);
    ResourceGateInput {
        changes,
        base_resources: catalog("title"),
        head_resources: catalog(if modifies_post { "body" } else { "title" }),
        base_ownership: ownership.clone(),
        head_ownership: ownership,
        workspace_graph: WorkspaceGraph {
            package_by_dir: BTreeMap::from([
                ("crates/ryframe-api".into(), "ryframe-api".into()),
                ("crates/ryframe-db".into(), "ryframe-db".into()),
                ("xtask".into(), "xtask".into()),
            ]),
            ..Default::default()
        },
    }
}

fn paths(input: &ResourceGateInput) -> Vec<String> {
    input
        .changes
        .iter()
        .flat_map(|change| {
            change
                .old_path
                .iter()
                .chain(std::iter::once(&change.path))
                .cloned()
        })
        .collect()
}

fn full(input: &ResourceGateInput) -> String {
    let change = enforce_targeted_activation(analyze(input), true);
    let decision = decision_for(&change, true);
    assert_eq!(decision.mode, ResourceGateMode::Full);
    assert_eq!(decision.steps, FULL_STEPS);
    decision.fallback.expect("完整门禁须报告回退原因")
}

#[test]
fn impact_replay_recorded_ranges_include_all_changes_and_nested_jobs() -> Result<()> {
    for (raw, sha, count, added, renamed, first) in [
        (
            DEVEX_AND_RECOVERY,
            "7a47e9b0e79a008e318a21cc5a3c5d24cc4b2b8fcac694f09083a92b3d95e353",
            6,
            1,
            0,
            "xtask/src/devex/runtime_native/configuration.rs",
        ),
        (
            RECOVERY_AND_RENAMES,
            "7820aee58c7ab9acb725ea73b76da3dc6e5bbdc9c0d25635679948f55fc8baa7",
            20,
            0,
            3,
            "xtask/src/recovery/clone/native/target_verify/fresh/initialize/initial.rs",
        ),
    ] {
        assert_eq!(hex::encode(Sha256::digest(raw.as_bytes())), sha);
        let input = fixture(raw);
        assert_eq!(input.changes.len(), count);
        let with_status = |status| input.changes.iter().filter(|c| c.status == status).count();
        assert_eq!(with_status(ChangeStatus::Added), added);
        assert_eq!(with_status(ChangeStatus::Renamed), renamed);
        assert_eq!(with_status(ChangeStatus::Modified), count - added - renamed);
        let paths = paths(&input);
        assert_eq!(paths.len(), count + renamed);
        let reason = full(&input);
        if renamed == 0 {
            assert_eq!(paths[0], first);
            assert_eq!(
                reason,
                "仅独立工具（恢复、测量），缺少独立 Rust 和集成作业的等价覆盖证明"
            );
            assert_eq!(full_fallback_reason_for_paths(&paths), None);
        } else {
            let moved = input
                .changes
                .iter()
                .find(|c| c.status == ChangeStatus::Renamed)
                .unwrap();
            let old = moved.old_path.as_deref().unwrap();
            assert_eq!(
                reason,
                format!("删除或重命名无法安全缩小范围：{old} -> {}", moved.path)
            );
            assert_eq!(
                full_fallback_reason_for_paths(&paths),
                Some(format!("CI 编排实现发生变化：{first}"))
            );
        }
        assert!(should_run_for_paths(&paths));
        let selection = ci::ci_selection_for_paths(&paths, &input.workspace_graph);
        assert_eq!(ci::ci_plan_for("push", "", &selection, true)?, PUSH);
        let pr = ci::ci_plan_for("pull_request", "synchronize", &selection, true)?;
        assert_eq!(pr, [PUSH.as_slice(), &[CiJob::ConsumerContract]].concat());
    }
    Ok(())
}

#[test]
fn impact_replay_preserves_shared_unknown_and_mixed_dependencies() -> Result<()> {
    let resource = "M\0catalog/resources/post.toml\0";
    let targeted = analyze(&fixture(resource));
    assert_eq!(targeted.ambiguous_reason, None);
    assert!(targeted.schema_changed);
    assert_eq!(
        decision_for(&targeted, true).mode,
        ResourceGateMode::Targeted
    );
    let inactive = enforce_targeted_activation(targeted, false);
    assert_eq!(decision_for(&inactive, false).steps, FULL_STEPS);
    let tool = "M\0xtask/src/devex/runtime_native/configuration.rs\0";
    for (path, category) in [
        (
            "xtask/src/devex/runtime_native/process.rs",
            "CI 编排实现发生变化",
        ),
        (
            "xtask/src/recovery/clone/native/json.rs",
            "CI 编排实现发生变化",
        ),
        (
            "xtask/src/recovery/clone/native/target_verify/guard.rs",
            "CI 编排实现发生变化",
        ),
        (
            "xtask/src/recovery/clone/native/copy_transfer/unreviewed.rs",
            "CI 编排实现发生变化",
        ),
        ("xtask/src/release/source.rs", "CI 编排实现发生变化"),
        ("xtask/src/check/selection.rs", "CI 编排实现发生变化"),
        ("xtask/src/ci/task_plan.rs", "CI 编排实现发生变化"),
        ("xtask/src/ci/required.rs", "CI 编排实现发生变化"),
        ("xtask/src/ci/resource_gate/model.rs", "CI 编排实现发生变化"),
        (
            "tools/fixtures/integration/app.test.toml",
            "策略或构建检查器发生变化",
        ),
        (
            "crates/ryframe-generator/src/lib.rs",
            "生成器或模板发生变化",
        ),
        ("Cargo.lock", "Cargo、工具链或 build.rs 发生变化"),
        (".github/workflows/ci.yml", "CI 定义发生变化"),
        ("unclassified/input.data", "资源门禁无法安全分类变更"),
    ] {
        let change = format!("M\0{path}\0");
        for raw in [
            change.clone(),
            format!("{resource}{change}"),
            format!("{change}{resource}"),
            format!("{tool}{change}"),
            format!("{resource}{change}{tool}"),
        ] {
            let input = fixture(&raw);
            assert_eq!(full(&input), format!("{category}：{path}"));
            let paths = paths(&input);
            let selected = ci::ci_selection_for_paths(&paths, &input.workspace_graph);
            let jobs = ci::ci_plan_for(
                "pull_request",
                "synchronize",
                &selected,
                should_run_for_paths(&paths),
            )?;
            assert!(jobs.contains(&CiJob::ResourceGate), "{path}");
            assert!(jobs.contains(&CiJob::ConsumerContract), "{path}");
        }
    }
    Ok(())
}

#[test]
fn impact_replay_tools_keep_resource_closure_and_unproven_jobs() {
    let resource = "M\0catalog/resources/post.toml\0";
    let targeted = analyze(&fixture(resource));
    assert!(targeted.ambiguous_reason.is_none());
    for item in fixture(DEVEX_AND_RECOVERY).changes.into_iter().chain(
        fixture(RECOVERY_AND_RENAMES)
            .changes
            .into_iter()
            .filter(|change| change.path.contains("/restore/interrupted")),
    ) {
        let path = item.path;
        let tool = format!("M\0{path}\0");
        let input = fixture(&tool);
        assert!(should_run_for_paths(&paths(&input)));
        assert_eq!(full_fallback_reason_for_paths(&paths(&input)), None);
        assert!(full(&input).starts_with("仅独立工具（"));
        for changes in [format!("{tool}{resource}"), format!("{resource}{tool}")] {
            let mixed = fixture(&changes);
            assert!(full(&mixed).starts_with("资源与独立工具混合（"));
            let mut result = analyze(&mixed);
            result.ambiguous_reason = None;
            assert_eq!(result, targeted);
        }
        for change in [format!("D\0{path}\0"), format!("R100\0old.rs\0{path}\0")] {
            assert!(full(&fixture(&change)).starts_with("删除或重命名无法安全缩小范围："));
        }
        for base in [true, false] {
            let mut mismatch = input.clone();
            let manifest = if base {
                &mut mismatch.base_ownership
            } else {
                &mut mismatch.head_ownership
            };
            manifest.entries[0].path.clone_from(&path);
            assert_eq!(
                full(&mismatch),
                format!("独立工具路径与生成归属冲突：{path}")
            );
        }
    }
    let mut drift = fixture(DEVEX_AND_RECOVERY);
    drift.head_resources.remove("catalog/resources/post.toml");
    assert_eq!(full(&drift), "独立工具差异与资源清单或归属变化不一致");
}

#[test]
fn impact_replay_retains_both_rename_paths_and_deletions() {
    let mut renames = fixture(RECOVERY_AND_RENAMES);
    renames
        .changes
        .retain(|item| item.status == ChangeStatus::Renamed);
    assert_eq!(renames.changes.len(), 3);
    for change in &renames.changes {
        let old = change.old_path.as_deref().unwrap();
        assert!(old.ends_with("_tests.rs"));
        assert!(change.path.starts_with("xtask/tests/unit/"));
        let single = fixture(&format!("R100\0{old}\0{}\0", change.path));
        assert_eq!(
            full(&single),
            format!("删除或重命名无法安全缩小范围：{old} -> {}", change.path)
        );
    }
    let moved = fixture("R100\0catalog/resources/post.toml\0README.md\0");
    assert!(should_run_for_paths(&paths(&moved)));
    assert!(full(&moved).ends_with("catalog/resources/post.toml -> README.md"));
    let removed = fixture("D\0catalog/resources/post.toml\0");
    assert_eq!(removed.changes[0].status, ChangeStatus::Deleted);
    assert_eq!(
        full(&removed),
        "删除或重命名无法安全缩小范围：catalog/resources/post.toml"
    );
    assert!(parse_name_status("R100\0old.rs\0").is_err());
    assert!(parse_name_status("T\0unknown\0").is_err());
}

// 只在临时仓库生成三棵树，其 Git 对象均不依赖执行 CI 的检出深度。
fn commit(root: &Path, name: &str) -> Result<String> {
    command_output_quiet(
        root,
        "git",
        &[
            "add",
            "-f",
            "--",
            "README.md",
            "xtask/tests/internal/doctor.rs",
        ],
    )?;
    command_output_quiet(
        root,
        "git",
        &[
            "-c",
            "user.name=CI Replay",
            "-c",
            "user.email=ci@example.invalid",
            "commit",
            "--no-gpg-sign",
            "-qm",
            name,
        ],
    )?;
    Ok(command_output_quiet(root, "git", &["rev-parse", "HEAD"])?
        .trim()
        .to_owned())
}

fn results(head: &str, jobs: &[CiJob]) -> RequiredOptions {
    let mut outputs = ci::plan_outputs(jobs)
        .into_iter()
        .map(|(name, enabled)| (name.to_owned(), enabled.to_string()))
        .collect::<BTreeMap<_, _>>();
    outputs.insert("backend_commit".into(), head.into());
    let preflight = jobs.contains(&CiJob::Preflight);
    outputs.insert("language_check".into(), "success".into());
    for field in ["workflow_check", "preflight_check"] {
        outputs.insert(
            field.into(),
            if preflight { "success" } else { "skipped" }.into(),
        );
    }
    if preflight {
        outputs.insert("windows_backend_commit".into(), head.into());
        outputs.insert(
            "preflight_frontend_repository".into(),
            "owner/frontend".into(),
        );
        outputs.insert("preflight_frontend_commit".into(), "1".repeat(40));
    }
    let mut needs = BTreeMap::new();
    for (name, enabled) in [
        ("plan", true),
        ("security-audit", true),
        ("windows-smoke", preflight),
        ("preflight-python", preflight),
        ("rust-gate", jobs.contains(&CiJob::RustGate)),
        (
            "resource-gate",
            jobs.contains(&CiJob::ResourceGate) || jobs.contains(&CiJob::ConsumerContract),
        ),
        ("integration", jobs.contains(&CiJob::Integration)),
    ] {
        let mut proof = BTreeMap::new();
        if name == "plan" {
            proof = outputs.clone();
        } else if enabled && name != "security-audit" {
            proof.insert("verified_backend".into(), head.into());
            if name != "integration" {
                proof.insert("frontend_repository".into(), "owner/frontend".into());
                proof.insert("frontend_commit".into(), "1".repeat(40));
            }
        }
        let result = if enabled {
            RequiredJobResult::Success
        } else {
            RequiredJobResult::Skipped
        };
        needs.insert(
            name.to_owned(),
            RequiredNeed {
                result,
                outputs: proof,
            },
        );
    }
    RequiredOptions {
        event: RequiredEvent::Push,
        action: None,
        needs,
    }
}

#[test]
fn impact_replay_cancelled_test_change_survives_documentation_only_push() -> Result<()> {
    let repository = tempfile::tempdir()?;
    let root = repository.path();
    command_output_quiet(root, "git", &["init", "-q", "--object-format=sha1"])?;
    fs::create_dir_all(root.join("xtask/tests/internal"))?;
    let leaf = "xtask/tests/internal/doctor.rs";
    fs::write(root.join(leaf), "#[test]\nfn original() {}\n")?;
    fs::write(root.join("README.md"), "First description.\n")?;
    let a = commit(root, "A")?;
    let valid = |input: &RequiredOptions, expected: &[CiJob], head: &str| {
        ci::validate_required_jobs(input, expected, head, head).map(|errors| errors.is_empty())
    };
    assert!(valid(&results(&a, &PUSH), &PUSH, &a)?);

    fs::write(root.join(leaf), "#[test]\nfn changed() {}\n")?;
    let b = commit(root, "B")?;
    assert!(ci::independent::compare(root, &a, &b)?);
    let isolated = [CiJob::Preflight, CiJob::RustGate];
    let mut cancelled = results(&b, &isolated);
    assert!(valid(&cancelled, &isolated, &b)?);
    cancelled.needs.get_mut("rust-gate").unwrap().result = RequiredJobResult::Cancelled;
    assert!(!valid(&cancelled, &isolated, &b)?);

    fs::write(root.join("README.md"), "Updated description.\n")?;
    let c = commit(root, "C")?;
    // 单次事件范围会误判为纯说明。A 是本夹具已知的最后一次 Rust 成功。
    assert!(ci::documentation::prose_only(root, &b, &c)?);
    assert!(!ci::documentation::prose_only(root, &a, &c)?);
    assert!(!ci::independent::compare(root, &a, &c)?);
    let diff = command_output_quiet(
        root,
        "git",
        &[
            "diff",
            "--name-status",
            "-z",
            "--find-renames",
            &a,
            &c,
            "--",
        ],
    )?;
    let input = fixture(&diff);
    let cumulative = paths(&input);
    assert_eq!(cumulative, ["README.md", leaf]);
    let selection = ci::ci_selection_for_paths(&cumulative, &input.workspace_graph);
    let expected = ci::ci_plan_for("push", "", &selection, should_run_for_paths(&cumulative))?;
    assert_eq!(expected, PUSH);
    let prose = results(&c, &[]);
    assert!(valid(&prose, &[], &c)?);
    assert!(!valid(&prose, &expected, &c)?);
    let complete = results(&c, &expected);
    assert!(valid(&complete, &expected, &c)?);
    for job in [
        "preflight-python",
        "windows-smoke",
        "rust-gate",
        "resource-gate",
        "integration",
    ] {
        let mut missing = complete.clone();
        missing.needs.remove(job);
        assert!(!valid(&missing, &expected, &c)?);
        for outcome in [
            RequiredJobResult::Skipped,
            RequiredJobResult::Failure,
            RequiredJobResult::Cancelled,
        ] {
            let mut changed = complete.clone();
            changed.needs.get_mut(job).unwrap().result = outcome;
            assert!(!valid(&changed, &expected, &c)?);
        }
        let mut stale = complete.clone();
        stale
            .needs
            .get_mut(job)
            .unwrap()
            .outputs
            .insert("verified_backend".into(), a.clone());
        assert!(!valid(&stale, &expected, &c)?);
    }
    Ok(())
}
