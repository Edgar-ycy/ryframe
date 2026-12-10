//! 核验第 99 次在创建运行目录前失败的固定证据。
use std::path::Path;

use serde_json::{Value, json};

use crate::{
    Result,
    local_test_path::{LocalTestPathKind, validate_local_test_path},
    recovery::clone::native::{lifecycle::state, resources::common},
};

const FAILURE: &str = "cabf01f3b8d2dc8a2b0b784a6d4d761c92a79b69cdedeeacf20b4bf980fed3ca";
const CONTROLLER: &str = "1dc3eaa578cfdb7e967827a10332b869cb08c9de04954eab6a3f57333a153bd6";
const _: () = assert!(FAILURE.len() == 64 && CONTROLLER.len() == 64);

pub(super) fn failed_start(row: &Value) -> bool {
    row["number"] == 99
        && row["stage"] == "seed-runtime"
        && row["mode"] == "source-generation-start"
        && row["status"] == "failed"
        && row["error_type"] == "StageError"
        && row["result"].is_null()
        && row["finished_at"] == "2026-12-03T16:35:05.346806+00:00"
}

pub(in crate::recovery) fn verify(backend: &Path, run: &Path, row: &Value) -> Result<()> {
    if !failed_start(row) {
        return Err("第99次未形成已核定的启动前失败记录".into());
    }
    validate_local_test_path(&run.join("g0099"), backend, LocalTestPathKind::NewDirectory)?;
    if state::result_path(run, 99).try_exists()? {
        return Err("第99次已留下 START 外层结果，不能按启动前失败接续".into());
    }
    let mut running = row.clone();
    running["status"] = json!("running");
    running["finished_at"] = Value::Null;
    running["error_type"] = Value::Null;
    let (controller, _) = state::controller_record(run, 99, &running)?;
    let failure = common::binding(&run.join("failure-0099.json"))?;
    if controller["sha256"] != CONTROLLER || failure["sha256"] != FAILURE {
        return Err("第99次控制器或固定失败收据已变化".into());
    }
    let evidence = common::read_bound(backend, &failure, "第99次启动前失败")?;
    if evidence
        != json!({"format_version":2,"kind":"devex-stage-failure","attempt":99,
        "controller":controller,"error_type":"StageError","stage":"seed-runtime",
        "mode":"source-generation-start","operation_id":"clone.seed-runtime.source-generation-start"})
    {
        return Err("第99次启动前失败收据未绑定同一阶段和控制器".into());
    }
    common::bound_file(backend, &controller, "第99次原控制器")?;
    Ok(())
}
