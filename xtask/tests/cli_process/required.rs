use super::invoke;

#[test]
fn required_file_rejects_ambiguous_malformed_or_unbounded_input_without_echo() {
    let directory = super::temporary_directory();
    let file = directory.path().join("required.json");
    let sentinel = "PRIVATE-REQUIRED-SENTINEL";
    let samples = [
        b"".to_vec(),
        vec![0xff],
        vec![b' '; 1024 * 1024 + 1],
        br#"{"event":"push","needs":{}}"#.to_vec(),
        br#"{"event":"push","action":null,"needs":{},"extra":1}"#.to_vec(),
        br#"{"event":"push","event":"push","action":null,"needs":{}}"#.to_vec(),
        br#"{"event":"push","action":null,"action":null,"needs":{}}"#.to_vec(),
        br#"{"event":"push","action":null,"needs":{"plan":{"result":"success"},"plan":{"result":"success"}}}"#.to_vec(),
        br#"{"event":"push","action":null,"needs":{"plan":{"result":"success","outputs":{"x":"a","x":"b"}}}}"#.to_vec(),
        br#"{"event":"push","action":null,"needs":{"plan":{"result":"success","extra":1}}}"#.to_vec(),
        br#"{"event":"push","action":false,"needs":{}}"#.to_vec(),
        format!(r#"{{"event":"push","action":null,"needs":{{"plan":{{"result":"{sentinel}"}}}}}}"#).into_bytes(),
        format!(r#"{{"event":"push","action":null,"needs":{{}},"{sentinel}":1}}"#).into_bytes(),
    ];
    for bytes in samples {
        std::fs::write(&file, bytes).unwrap();
        let result = invoke(&["check", "ci", "required", "--input", file.to_str().unwrap()]);
        assert_eq!(result.status.code(), Some(2));
        assert!(result.stdout.is_empty());
        assert!(!String::from_utf8_lossy(&result.stderr).contains(sentinel));
    }
    for arguments in [
        vec!["check", "ci", "required", "--input", "relative.json"],
        vec![
            "check",
            "ci",
            "required",
            "--input",
            file.to_str().unwrap(),
            "--event",
            "push",
        ],
        vec![
            "check",
            "ci",
            "required",
            "--input",
            file.to_str().unwrap(),
            "--input",
            file.to_str().unwrap(),
        ],
    ] {
        let result = invoke(&arguments);
        assert_eq!(result.status.code(), Some(2));
        assert!(result.stdout.is_empty());
    }
    std::fs::remove_file(&file).unwrap();
    let missing = invoke(&["check", "ci", "required", "--input", file.to_str().unwrap()]);
    assert_eq!(missing.status.code(), Some(2));
    assert!(missing.stdout.is_empty());
}

fn documentation_commits(root: &std::path::Path) -> (String, String) {
    use std::{fs, process::Command};
    fs::create_dir(root.join("xtask")).unwrap();
    fs::create_dir(root.join("docs")).unwrap();
    fs::write(root.join("Cargo.toml"), "[workspace]\n").unwrap();
    for name in [
        "README",
        "CHANGELOG",
        "docs/api",
        "docs/architecture",
        "docs/development",
        "docs/operations",
        "docs/data",
    ] {
        let file = name.rsplit('/').next().unwrap();
        fs::write(
            root.join(format!("{name}.md")),
            format!("# 说明\n[English]({file}.en.md)\n"),
        )
        .unwrap();
        fs::write(
            root.join(format!("{name}.en.md")),
            format!("# Guide\n[简体中文]({file}.md)\n"),
        )
        .unwrap();
    }
    let git = |args: &[&str]| {
        let out = Command::new("git")
            .current_dir(root)
            .args(args)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout).unwrap().trim().to_owned()
    };
    git(&["init", "--quiet"]);
    let commit = || {
        git(&["add", "-A"]);
        git(&[
            "-c",
            "user.name=CI",
            "-c",
            "user.email=ci@example.invalid",
            "commit",
            "-qm",
            "fixture",
        ]);
        git(&["rev-parse", "HEAD"])
    };
    let base = commit();
    fs::write(
        root.join("README.md"),
        "# 新说明\n[English](README.en.md)\n",
    )
    .unwrap();
    (base, commit())
}

#[test]
fn documentation_plan_and_required_recheck_the_event_and_reject_missing_security() {
    use serde_json::json;
    use std::fs;
    let temp = super::temporary_directory();
    let root = temp.path();
    let (base, head) = documentation_commits(root);
    let event = root.join("event.json");
    let outputs = root.join("plan.txt");
    let input = root.join("required.json");
    for (name, action, payload) in [
        ("push", "", json!({"before": base})),
        (
            "pull_request",
            "synchronize",
            json!({"pull_request":{"base":{"sha":base}}}),
        ),
    ] {
        fs::write(&event, payload.to_string()).unwrap();
        fs::write(&outputs, "").unwrap();
        let run = |args: &[&str]| {
            super::xtask_command()
                .current_dir(root)
                .args(["check", "ci"])
                .args(args)
                .env("GITHUB_OUTPUT", &outputs)
                .env("GITHUB_REF", "refs/heads/main")
                .env("GITHUB_EVENT_PATH", &event)
                .env("GITHUB_EVENT_NAME", name)
                .env("GITHUB_EVENT_ACTION", action)
                .env("GITHUB_SHA", &head)
                .output()
                .unwrap()
        };
        let plan = run(&["plan", "--base-sha", &base]);
        assert!(plan.status.success(), "{plan:?}");
        let mut flags = fs::read_to_string(&outputs)
            .unwrap()
            .lines()
            .map(|line| {
                let (key, value) = line.split_once('=').unwrap();
                assert_eq!(value, "false");
                (key.to_owned(), value.to_owned())
            })
            .collect::<std::collections::BTreeMap<_, _>>();
        assert_eq!(flags.len(), 5);
        flags.insert("backend_commit".into(), head.clone());
        let mut needs = json!({"plan":{"result":"success","outputs":flags},"security-audit":{"result":"success"}});
        for job in [
            "preflight-python",
            "rust-gate",
            "resource-gate",
            "integration",
            "windows-smoke",
        ] {
            needs[job] = json!({"result":"skipped"});
        }
        let required = |needs: &serde_json::Value| {
            fs::write(
                &input,
                json!({"event":name,"action":action,"needs":needs}).to_string(),
            )
            .unwrap();
            run(&["required", "--input", input.to_str().unwrap()])
        };
        let ok = required(&needs);
        assert!(ok.status.success(), "{ok:?}");
        let mut missing = needs.clone();
        missing.as_object_mut().unwrap().remove("security-audit");
        assert!(!required(&missing).status.success());
        for result in ["skipped", "failure", "cancelled"] {
            let mut failed = needs.clone();
            failed["security-audit"]["result"] = json!(result);
            assert_eq!(required(&failed).status.code(), Some(1));
        }
        fs::write(&event, "{}").unwrap();
        assert!(!required(&needs).status.success());
    }
}
