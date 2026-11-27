use super::*;

const CURRENT: &str = include_str!("../../../../.github/workflows/extended-ci.yml");

#[test]
fn accepts_current_full_stack_workflow() {
    run(&crate::workspace::root_dir()).unwrap();
}

#[test]
fn accepts_folded_option_layout_and_additional_options() {
    let flag = r#"--output "$RUNNER_TEMP/ryframe-full-stack/source-pair.json""#;
    let changed = CURRENT.replacen(
        flag,
        "--output   \"$RUNNER_TEMP/ryframe-full-stack/source-pair.json\"\n          --future-option",
        1,
    );
    assert_ne!(changed, CURRENT);
    validate(&changed).unwrap();
}

#[test]
fn rejects_drift_in_source_pair_and_stage_ownership() {
    for (old, new, expected) in [
        (
            "--input \"$RUNNER_TEMP",
            "--input \"$UNREGISTERED",
            "verify-pair",
        ),
        (
            "--output \"$RUNNER_TEMP",
            "--unexpected \"$RUNNER_TEMP",
            "record-pair",
        ),
        (
            "--frontend-dir \"$GITHUB_WORKSPACE/frontend\"",
            "--frontend-dir \"$GITHUB_WORKSPACE/other\"",
            "record-pair",
        ),
        (
            "--input \"$RUNNER_TEMP/ryframe-full-stack/source-pair.json\"",
            "--input \"$RUNNER_TEMP/ryframe-full-stack/source-pair.json\" --input=other",
            "verify-pair",
        ),
        (
            "business-fixture\" --write",
            "business-fixture\" --write --write",
            "业务夹具",
        ),
        (
            "cargo xtask check recovery fixture\n",
            "cargo xtask check recovery fixture-review\n",
            "缺少全栈步骤",
        ),
        (
            "working-directory: ${{ matrix.backend }}",
            "working-directory: backend",
            "full-stack-config",
        ),
        (
            "--target-dir \"$RUNNER_TEMP/ryframe-full-stack-tool\"",
            "--target-dir target/xtask-run",
            "cargo build --locked",
        ),
        (
            "/debug/xtask\" check recovery full-stack collect",
            "/release/xtask\" check recovery full-stack collect",
            "full-stack collect",
        ),
        (
            "full-stack prepare'",
            "full-stack prepare && cargo xtask check recovery full-stack prepare'",
            "的 run",
        ),
        (
            "- name: 启动真实 API、Worker 并等待就绪\n",
            "- name: 启动真实 API、Worker 并等待就绪\n        if: ${{ false }}\n",
            "无条件",
        ),
    ] {
        assert_rejected(CURRENT.replacen(old, new, 1), expected, old);
    }
}

#[test]
fn rejects_collection_without_the_actual_tool_build_outcome() {
    for invalid in [
        "${{ always() }}",
        "${{ success() }}",
        "${{ always() && steps.full-stack-tool.conclusion == 'success' }}",
        "${{ always() && steps.frontend-ref.outcome == 'success' }}",
    ] {
        assert_rejected(
            CURRENT.replacen(COLLECT_IF, invalid, 1),
            "full-stack collect 的 if",
            invalid,
        );
    }
    let build_id = "id: full-stack-tool";
    assert_rejected(
        CURRENT.replacen(build_id, "id: other-tool", 1),
        "全栈协调工具构建 的 id",
        build_id,
    );
    assert_rejected(
        CURRENT.replacen(
            build_id,
            "id: full-stack-tool\n        continue-on-error: true",
            1,
        ),
        "全栈协调工具构建必须保留失败状态",
        "continue-on-error",
    );
}

#[test]
fn rejects_drift_in_frontend_build_conditions_and_commands() {
    for (old, new, expected) in [
        (
            "working-directory: ${{ matrix.frontend }}",
            "working-directory: frontend",
            "前端生产构建",
        ),
        (
            "构建前端生产产物\n        if: ${{ matrix.fixture == 'core' }}\n",
            "构建前端生产产物\n        if: ${{ matrix.fixture == 'business' }}\n",
            "前端生产构建 的 if",
        ),
        (
            "corepack pnpm build --source-commit",
            "corepack pnpm build && corepack pnpm check --source-commit",
            "前端生产构建 的 run",
        ),
        (
            "构建生成业务前端生产产物\n        if: ${{ matrix.fixture == 'business' }}\n",
            "构建生成业务前端生产产物\n",
            "full-stack frontend 的 if",
        ),
        (
            "if: ${{ matrix.fixture == 'business' }}\n        working-directory: ${{ matrix.backend }}\n        run:",
            "if: ${{ matrix.fixture == 'business' }}\n        working-directory: ${{ matrix.frontend }}\n        run:",
            "full-stack frontend 的 working-directory",
        ),
        (
            "/debug/xtask\" check recovery full-stack frontend",
            "/release/xtask\" check recovery full-stack frontend",
            "full-stack frontend",
        ),
    ] {
        assert_rejected(CURRENT.replacen(old, new, 1), expected, old);
    }
}

#[test]
fn rejects_source_verification_before_frontend_build() {
    let start = CURRENT
        .find("      - name: 复核全栈源码组合未变化")
        .unwrap();
    let end = CURRENT
        .find("      - name: 收集进程与基础设施日志")
        .unwrap();
    for build_name in ["构建前端生产产物", "构建生成业务前端生产产物"] {
        let build = CURRENT
            .find(&format!("      - name: {build_name}"))
            .unwrap();
        let changed = format!(
            "{}{}{}{}",
            &CURRENT[..build],
            &CURRENT[start..end],
            &CURRENT[build..start],
            &CURRENT[end..],
        );
        assert_rejected(changed, "步骤顺序", build_name);
    }
}

#[test]
fn rejects_fixture_generation_before_source_record() {
    let record = CURRENT.find("      - name: 记录本次全栈源码组合").unwrap();
    let fixture = CURRENT
        .find("      - name: 生成业务 crate fixture")
        .unwrap();
    let end = CURRENT
        .find("      - name: 输出业务 crate fixture 失败诊断")
        .unwrap();
    let changed = format!(
        "{}{}{}{}",
        &CURRENT[..record],
        &CURRENT[fixture..end],
        &CURRENT[record..fixture],
        &CURRENT[end..],
    );
    assert_rejected(changed, "步骤顺序", "记录来源前生成夹具");
}

#[test]
fn rejects_collection_before_source_verification() {
    let verify = CURRENT
        .find("      - name: 复核全栈源码组合未变化")
        .unwrap();
    let collect = CURRENT
        .find("      - name: 收集进程与基础设施日志")
        .unwrap();
    let upload = CURRENT.find("      - name: 保存全栈诊断产物").unwrap();
    let changed = format!(
        "{}{}{}{}",
        &CURRENT[..verify],
        &CURRENT[collect..upload],
        &CURRENT[verify..collect],
        &CURRENT[upload..],
    );
    assert_rejected(changed, "步骤顺序", "来源复核前收集");
}

#[test]
fn rejects_missing_attempt_matrix_or_public_diagnostics_binding() {
    let start = CURRENT.find("      - name: 保存全栈诊断产物").unwrap();
    let end = CURRENT[start + 1..].find("\n      - name: ").unwrap() + start + 1;
    let upload = &CURRENT[start..end];
    for (old, new, expected) in [
        (
            "-${{ github.run_attempt }}${{ matrix.artifact_suffix }}",
            "${{ matrix.artifact_suffix }}",
            "github.run_attempt",
        ),
        (
            "include-hidden-files: true",
            "include-hidden-files: false",
            "包含隐藏文件",
        ),
        (
            "business-fixture/fixture.json",
            "business-fixture/other.json",
            "公开收据",
        ),
        (
            "business-fixture/prepare.log",
            "business-fixture/playwright-real",
            "playwright-real",
        ),
        (
            "${{ runner.temp }}/ryframe-full-stack\n",
            "${{ runner.temp }}/unregistered\n",
            "固定运行目录",
        ),
        (
            "!${{ runner.temp }}/ryframe-full-stack/worker-config/**",
            "${{ runner.temp }}/ryframe-full-stack/worker-config/**",
            "私有配置排除项",
        ),
        (
            "backend/.local-tests/business-fixture/prepare.log",
            "backend/.local-tests/business-fixture/prepare.log\n            backend/.local-tests/business-fixture/backend/.local-tests/full-stack-frontend",
            "不得上传派生仓库",
        ),
        ("${{ always() }}", "${{ success() }}", "${{ always() }}"),
    ] {
        assert_eq!(upload.matches(old).count(), 1, "{old}");
        let changed = format!(
            "{}{}{}",
            &CURRENT[..start],
            upload.replacen(old, new, 1),
            &CURRENT[end..]
        );
        assert_rejected(changed, expected, old);
    }
    assert_rejected(
        CURRENT.replacen("artifact_suffix: -business", "artifact_suffix: \"\"", 1),
        "business 的 artifact_suffix",
        "business 矩阵产物后缀",
    );
}

fn assert_rejected(changed: String, expected: &str, mutation: &str) {
    assert_ne!(changed, CURRENT, "变更未命中：{mutation}");
    let error = validate(&changed).expect_err(mutation);
    assert!(error.contains(expected), "{mutation}：{error}");
}
