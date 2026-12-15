//! 只读核对首代导出期间 RustFS 外部终止、原 Redis 仍在线的组合现场。

use super::*;
use crate::recovery::{
    clone::native::{cache, digest, resources::common},
    fixture_control::artifact::runtime::configuration_digest,
};

pub(in crate::recovery::fixture_control::services::lifecycle) fn observe(
    runtime: &mut dyn Runtime,
    backend: &Path,
    run: &Path,
    snapshot: &Value,
    events: &Value,
) -> Result<Value> {
    inspect(runtime, backend, run, snapshot, events, None, false)
}

/// 后继的独立监督树和两处监听归调用方核验。这里只证明首代退出及 Redis 延续。
pub(in crate::recovery::fixture_control::services::lifecycle) fn retained(
    runtime: &mut dyn Runtime,
    backend: &Path,
    run: &Path,
    snapshot: &Value,
    events: &Value,
    original: &Value,
) -> Result<Value> {
    inspect(
        runtime,
        backend,
        run,
        snapshot,
        events,
        Some(original),
        false,
    )
}

pub(in crate::recovery::fixture_control::services::lifecycle) fn sealed(
    runtime: &mut dyn Runtime,
    backend: &Path,
    run: &Path,
    snapshot: &Value,
    events: &Value,
    original: &Value,
) -> Result<Value> {
    inspect(
        runtime,
        backend,
        run,
        snapshot,
        events,
        Some(original),
        true,
    )
}

fn inspect(
    runtime: &mut dyn Runtime,
    backend: &Path,
    run: &Path,
    snapshot: &Value,
    events: &Value,
    original: Option<&Value>,
    sealed: bool,
) -> Result<Value> {
    // current 经 Context::load 执行首次 guard，返回前再次核对同一批原件。
    let (context, history) = current(runtime, backend, run)?;
    let result = (|| -> Result<Value> {
        check(
            history["initial_complete"] == true
                && history["active_generation"]["kind"] == "initial"
                && history["closed"] == false
                && history["external_recovery"].is_null()
                && history["restart_predecessor"].is_null()
                && history["rustfs_handoff"].is_null()
                && history["retained_redis_successor"].is_null()
                && state::attempts(&context.value["state"])?.len() == history::INITIAL.len(),
            "导出事故仅接受未移交、未接续且全部通过的首代服务",
        )?;
        let services = registered(runtime, &context, true)?;
        verify_origin(&context, snapshot, &services)?;
        let termination = missing(runtime, &services, original.is_some())?;
        let redis = if sealed {
            cache::historical_events(&services["runtime"], events)?
        } else {
            cache::observe_remounted(
                backend,
                &services["requests"]["redis"],
                &services["runtime"],
                events,
            )?
        };
        check(
            missing(runtime, &services, original.is_some())? == termination,
            "Redis 核对期间 RustFS 事故证据变化",
        )?;
        check(
            registered(runtime, &context, true)? == services,
            "导出事故观察期间首代请求、数据目录或服务登记发生变化",
        )?;
        verify_configuration(&context, &services["requests"])?;
        if let Some(original) = original {
            verify_retained(original, &termination, &redis)?;
            return Ok(json!({"redis":redis,"request":services["requests"]["rustfs"]}));
        }
        Ok(json!({"rustfs":termination,"redis":redis}))
    })();
    match (result, context.guard(None)) {
        (Ok(value), Ok(())) => Ok(value),
        (Err(error), Ok(())) | (Ok(_), Err(error)) => Err(error),
        (Err(primary), Err(secondary)) => {
            Err(format!("{primary}；导出事故原输入复核同时失败：{secondary}").into())
        }
    }
}

fn missing(runtime: &mut dyn Runtime, services: &Value, retained: bool) -> Result<Value> {
    let identities = observation::identities(runtime, &services["tree"])?;
    check(
        ["supervisor", "monitor", "process"]
            .iter()
            .all(|role| identities[*role] == "missing"),
        "RustFS 原监督树仍有成员存活，拒绝认定外部终止",
    )?;
    if !retained {
        return observation::external(runtime, services, &identities);
    }
    let tree = &services["tree"];
    observation::no_close_receipts(tree)?;
    let ready = observation::receipt(tree, "ready")?;
    let descriptor = binding(&ready)?;
    check(
        read(&ready)?
            == json!({"format_version":1,"operation_id":tree["operation_id"],
            "directory":tree["runtime_directory"],"role":tree["role"],"scope_id":tree["scope_id"],
            "supervisor":tree["supervisor"],"monitor":tree["monitor"]})
            && binding(&ready)? == descriptor,
        "原 RustFS 监督器启动收据与首代进程树不同",
    )?;
    let mut evidence = services["evidence"].clone();
    evidence["rustfs_monitor_ready"] = descriptor;
    Ok(
        json!({"status":"external-termination-unreconciled","identities":identities,
        "normal_shutdown_proof":null,"evidence":evidence}),
    )
}

fn verify_retained(original: &Value, termination: &Value, redis: &Value) -> Result<()> {
    // observe_remounted 已复查当前主机启动、两条事件和创建刻度；必须仍为事故窗口的原始四项。
    check(
        *original == json!({"rustfs":termination,"redis":redis}),
        "首代外部终止证据、Redis 卷事件号或原观察刻度变化",
    )
}

fn verify_origin(context: &Context, snapshot: &Value, services: &Value) -> Result<()> {
    let intent = common::read_bound(&context.backend, &snapshot["admission"], "原候选准入")?;
    let original = &intent["admission"];
    let sources = &context.value["sources"];
    let attempts = state::attempts(&context.value["state"])?;
    check(
        snapshot["seed_manifest"] == sources["manifest"]
            && original["service_manifest"] == sources["manifest"]
            && snapshot["storage_state"] == sources["state_before"]
            && original["service_state"] == sources["state_before"]
            && original["storage_evidence"] == services["evidence"]
            && services["storage"]["tree"] == services["evidence"]["rustfs_tree"]
            && services.get("cache_effective").is_some_and(Value::is_null)
            && snapshot["storage"]
                == json!({"rustfs":services["storage"],"redis":services["runtime"]["redis"]})
            && snapshot["storage_history"]
                == json!({"value":{"rustfs":services["origin"]["storage"],"redis":services["origin"]["redis"]},"runtime":null}),
        "导出快照与原准入、服务状态或首代存储证据不同",
    )?;
    check(
        attempts.iter().all(|item| {
            item["sources"]["review"] == sources["review"]
                && item["sources"]["bootstrap"] == sources["bootstrap"]
        }) && attempts[1]["sources"]["environment"] == sources["environment"]
            && attempts[1]["sources"]["manifest"] == sources["manifest"],
        "首代服务请求未绑定原审阅、环境和清单",
    )?;
    let request = &services["requests"]["rustfs"];
    let executable = Path::new(text(&request["executable"], "path")?);
    crate::local_test_path::validate_external_existing_file(executable)?;
    check(
        digest::file(executable)?.sha256 == text(&request["executable"], "sha256")?,
        "首代 RustFS 可执行文件摘要变化",
    )?;
    verify_configuration(context, &services["requests"])
}

fn verify_configuration(context: &Context, requests: &Value) -> Result<()> {
    let documents = &context.value["documents"];
    let review = &documents["review"];
    let bootstrap = &documents["bootstrap"];
    let rustfs = &requests["rustfs"];
    let service = &review["services"]["rustfs"];
    let secrets = &bootstrap["secret_files"];
    check(
        rustfs["scope_id"] == service["scope_id"]
            && rustfs["executable"] == review["tools"]["rustfs"]
            && rustfs["data_directory"]["path"] == service["data_dir"]
            && rustfs["api_url"] == service["api"]
            && rustfs["console_url"] == service["console"]
            && rustfs["api_url"] != rustfs["console_url"]
            && rustfs["timeout_seconds"] == 60
            && rustfs["credential_files"]
                == json!({"access_key":secrets["rustfs-access-key.txt"],"secret_key":secrets["rustfs-secret-key.txt"]}),
        "首代 RustFS 请求与冻结审阅或原凭据绑定不符",
    )?;
    for key in ["access_key", "secret_key"] {
        common::bound_file(
            &context.backend,
            &rustfs["credential_files"][key],
            "原 RustFS 凭据",
        )?;
    }
    let redis = &requests["redis"];
    let port = redis["port"]
        .as_u64()
        .and_then(|port| u16::try_from(port).ok())
        .filter(|port| *port > 0)
        .ok_or("原 Redis 端口无效")?;
    check(
        redis["format_version"] == 3
            && redis["tool"] == review["tools"]["redis_server"]
            && redis["directory"]["path"] == review["services"]["redis"]["directory"]
            && review["services"]["redis"]["endpoint"] == format!("127.0.0.1:{port}")
            && redis["scope_id"] == format!("services-{}", text(&bootstrap["plan"], "scope_id")?)
            && redis.get("previous_identity").is_some_and(Value::is_null)
            && redis.get("previous_run_id").is_some_and(Value::is_null)
            && configuration_digest(Path::new(text(bootstrap, "config_dir")?))?
                == text(bootstrap, "configuration_sha256")?,
        "首代 Redis 请求或原应用配置变化",
    )
}

#[cfg(test)]
#[test]
fn retained_export_requires_original_tree_receipts_and_both_event_times() -> Result<()> {
    let termination = json!({
        "status":"external-termination-unreconciled",
        "identities":{"supervisor":"missing","monitor":"missing","process":"missing"},
        "normal_shutdown_proof":null,
        "evidence":{"rustfs_tree":"tree","rustfs_monitor_ready":"ready","redis_runtime":"runtime"}
    });
    let redis = json!({"before":7,"after":11,"before_ticks":100,"after_ticks":200});
    let original = json!({"rustfs":termination,"redis":redis});
    verify_retained(&original, &termination, &redis)?;
    for field in ["before", "after", "before_ticks", "after_ticks"] {
        let mut drift = redis.clone();
        drift[field] = json!(42);
        assert!(verify_retained(&original, &termination, &drift).is_err());
    }
    for (group, fields) in [
        ("identities", ["supervisor", "monitor", "process"]),
        (
            "evidence",
            ["rustfs_tree", "rustfs_monitor_ready", "redis_runtime"],
        ),
    ] {
        for field in fields {
            let mut drift = original.clone();
            drift["rustfs"][group][field] = json!("changed");
            assert!(verify_retained(&drift, &termination, &redis).is_err());
        }
    }
    let mut missing = original;
    missing["rustfs"]
        .as_object_mut()
        .unwrap()
        .remove("normal_shutdown_proof");
    assert!(verify_retained(&missing, &termination, &redis).is_err());
    Ok(())
}
