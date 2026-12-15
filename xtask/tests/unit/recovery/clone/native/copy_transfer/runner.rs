use super::*;
use std::fs;

#[test]
fn transport_plan_rejects_tool_or_scope_drift_before_target_writes() -> Result<()> {
    let mysql = json!({"path":"tools/mysql", "sha256":"a".repeat(64)});
    let source = json!({
        "target":{"scope_id":"source", "runtime_dir":"source-runtime"},
        "tools":{"mysql":mysql, "mysqldump":{"path":"tools/mysqldump","sha256":"b".repeat(64)}}
    });
    let target = json!({
        "target":{"scope_id":"target","runtime_dir":"old","api_url":"old","s3":{"old":true}},
        "tools":{"mysql":mysql}
    });
    let initialized = json!({"generation":{"selected":{
        "runtime_dir":"target-runtime","api_url":"http://127.0.0.1:31001"
    }}});
    let configuration = json!({"app_env":"test","directory":"target-config"});
    let plan = |request: &Value| transport_plan(&source, request, &initialized, &configuration);
    assert_eq!(
        plan(&target)?,
        json!({
            "source":source["target"],
            "target":{"scope_id":"target","runtime_dir":"target-runtime",
                "api_url":"http://127.0.0.1:31001","s3":{"configuration":configuration}},
            "tools":{"mysql":mysql}
        })
    );

    let root = tempfile::tempdir_in(crate::workspace::root_dir())?;
    let local = root.path().join(".local-tests");
    fs::create_dir(&local)?;
    for (name, field, value) in [
        ("digest", "/tools/mysql/sha256", json!("f".repeat(64))),
        ("path", "/tools/mysql/path", json!("tools/other-mysql")),
        ("scope", "/target/scope_id", json!("source")),
    ] {
        let mut drift = target.clone();
        *drift.pointer_mut(field).unwrap() = value;
        let copy = local.join(name);
        let error = Attempt::start::<()>(root.path(), &copy, |_, _| {
            plan(&drift)?;
            panic!("绑定冲突不能进入目标写入阶段")
        })
        .unwrap_err();
        assert!(
            error
                .to_string()
                .contains("同一 MySQL 工具和独立的目标 scope")
        );
        let failure = document::read(&copy.join("failure.json"))?;
        assert_eq!(failure["phase"], "prepare");
        assert_eq!(fs::read_dir(&copy)?.count(), 1);
    }
    Ok(())
}
