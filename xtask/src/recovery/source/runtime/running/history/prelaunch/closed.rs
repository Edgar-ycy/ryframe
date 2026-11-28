//! 只有完整成功恢复收据才能封存原启动失败；全部旧文件仍逐项读取。
use super::{api_only, dual_closed, number, origin, partial, proof, reregistration, revalidated};
use crate::recovery::source::evidence::images;
use crate::{
    Result,
    recovery::clone::native::{
        digest, json as document, resources::common, seed::generation::coordinator,
    },
};
use serde_json::{Value, json};
use std::path::Path;

const FIELDS: &[&str] = &[
    "status",
    "request",
    "failed_start",
    "failure_proof",
    "history_length",
    "history_sha256",
    "source_registration",
    "source_rebind",
    "review_successor",
    "current_storage",
    "coordinator_source",
    "runtime",
    "before",
    "after",
    "historical_image_compared",
    "remote_writes",
    "restore_qualified",
    "collection_failure",
];

pub(in crate::recovery::source::evidence) fn closed(
    backend: &Path,
    run: &Path,
    attempts: &[Value],
) -> Result<Value> {
    let mut matches = Vec::new();
    for row in attempts.iter().filter(|row| {
        row["stage"] == "seed-runtime"
            && row["mode"] == "source-generation-recover"
            && row["status"] == "passed"
    }) {
        let value = common::read_bound(backend, &row["result"], "来源历史恢复结果")?;
        if is_closure(&value) {
            matches.push((row, value));
        }
    }
    match matches.as_slice() {
        [] => Ok(Value::Null),
        [(record, value)] if !is_followup(value) => {
            read_original(backend, run, attempts, record, value)
        }
        [(first_record, first), (next_record, next), rest @ ..]
            if first["status"] == "seed_source_partial_prelaunch_closed"
                && next["status"] == revalidated::STATUS
                && api_followup(rest) =>
        {
            let original = read_original(backend, run, attempts, first_record, first)?;
            let archive = read_followup(backend, run, attempts, next_record, next, &original)?;
            match rest {
                [] => Ok(archive),
                [(record, value), rest @ ..] => {
                    let archive = read_followup(backend, run, attempts, record, value, &archive)?;
                    rest.iter().try_fold(archive, |archive, (record, value)| {
                        read_dual(backend, run, attempts, record, value, &archive)
                    })
                }
            }
        }
        _ => Err("原未启动尝试不能重复封存恢复，后继完整前像收口必须继承原封存".into()),
    }
}

fn api_followup(rest: &[(&Value, Value)]) -> bool {
    match rest {
        [] => true,
        [(_, api)] => api["status"] == api_only::STATUS,
        [(_, api), (_, dual)] => {
            api["status"] == api_only::STATUS && dual["status"] == dual_closed::STATUS
        }
        [(_, api), (first, dual), (next, second)] => {
            api["status"] == api_only::STATUS
                && dual["status"] == dual_closed::STATUS
                && second["status"] == dual_closed::STATUS
                && dual_closed::registered_followup(first, next)
        }
        _ => false,
    }
}

fn is_closure(value: &Value) -> bool {
    matches!(
        value["status"].as_str(),
        Some("seed_source_prelaunch_closed" | "seed_source_partial_prelaunch_closed")
    ) || is_followup(value)
}

fn is_followup(value: &Value) -> bool {
    matches!(
        value["status"].as_str(),
        Some(revalidated::STATUS | api_only::STATUS | dual_closed::STATUS)
    )
}

pub(in crate::recovery::source::evidence) fn dual_receipt(
    prefix: &[Value],
    source: &Value,
    request: &Value,
    facts: &Value,
    original: &dual_closed::Original,
) -> Result<Value> {
    Ok(json!({
        "status":dual_closed::STATUS,"request":request,"failed_start":original.start["number"],
        "failure_proof":original.proof,"history_length":prefix.len(),
        "history_sha256":digest::plan_hash(&json!(prefix))?,
        "coordinator_source":source,"runtime":original.runtime,
        "source_registration":facts["source_registration"],"source_rebind":facts["source_rebind"],
        "review_successor":facts["review_successor"],"current_storage":facts["current_storage"],
        "before":original.before,"after":original.after,"historical_image_compared":true,
        "remote_writes":0,"restore_qualified":false
    }))
}

fn read_dual(
    backend: &Path,
    run: &Path,
    attempts: &[Value],
    record: &Value,
    receipt: &Value,
    archive: &Value,
) -> Result<Value> {
    let index = attempts
        .iter()
        .position(|row| row == record)
        .ok_or("双角色启动封存不属于完整历史")?;
    let prefix = &attempts[..index];
    let recovery_number = number(record)?;
    let request = &receipt["request"];
    let original = dual_closed::load(backend, run, prefix, recovery_number, request, archive)?;
    let facts = common::read_bound(backend, request, "双角色封存原请求")?;
    crate::recovery::source::evidence::staging::validate_source(&record["sources"])?;
    if record["sources"] != original.start["sources"]
        || !record["error_type"].is_null()
        || common::bound_file(backend, &record["result"], "双角色封存结果")?
            != run.join(format!("results/{recovery_number:04}.json"))
        || *receipt != dual_receipt(prefix, &record["sources"], request, &facts, &original)?
    {
        return Err("双角色启动封存没有精确继承同一控制源码、请求和原始完整证明".into());
    }
    frozen_request(backend, receipt, prefix)?;
    let mut records = document::array(&archive["records"], "前序封存历史")?.to_vec();
    records.extend([original.start.clone(), record.clone()]);
    Ok(
        json!({"start":original.start,"recovery":record,"records":records,"receipt":receipt,
        "image":original.image}),
    )
}

fn read_original(
    backend: &Path,
    run: &Path,
    attempts: &[Value],
    record: &Value,
    value: &Value,
) -> Result<Value> {
    document::exact(value, FIELDS, "原未启动封存收据")?;
    let prefix = attempts
        .iter()
        .take_while(|row| row["number"] != record["number"])
        .cloned()
        .collect::<Vec<_>>();
    let recovery_number = number(record)?;
    let (start, failure_proof, collection) =
        failure(backend, run, &prefix, recovery_number, value)?;
    if recovery_number
        != number(prefix.last().ok_or("未启动封存缺少原历史")?)?
            .checked_add(1)
            .ok_or("封存序号溢出")?
        || value["collection_failure"] != collection
        || value["failed_start"] != start["number"]
        || value["failure_proof"] != failure_proof
        || value["history_length"].as_u64() != Some(u64::try_from(prefix.len())?)
        || value["history_sha256"] != digest::plan_hash(&json!(prefix))?
        || value["coordinator_source"] != record["sources"]
        || value["historical_image_compared"] != false
        || value["remote_writes"].as_u64() != Some(0)
        || value["restore_qualified"] != false
        || common::bound_file(backend, &record["result"], "原封存结果")?
            != run.join(format!("results/{recovery_number:04}.json"))
    {
        return Err("原未启动封存没有绑定原失败及完整历史前缀".into());
    }
    frozen_request(backend, value, &prefix)?;
    let output = run.join(format!("seed-runtime/attempt-{recovery_number:04}"));
    if common::bound_file(backend, &value["runtime"], "原封存运行配置")?
        != output.join("runtime/runtime.json")
    {
        return Err("未启动封存配置不属于同一恢复 attempt".into());
    }
    let image = image(backend, &output, value, None)?;
    let index = prefix
        .iter()
        .position(|row| *row == start)
        .ok_or("封存原 START 不属于完整历史")?;
    let mut records = prefix[index..].to_vec();
    records.push(record.clone());
    Ok(json!({"start":start,"recovery":record,"records":records,"receipt":value,"image":image}))
}

fn read_followup(
    backend: &Path,
    run: &Path,
    attempts: &[Value],
    record: &Value,
    receipt: &Value,
    archive: &Value,
) -> Result<Value> {
    let api_only = receipt["status"] == api_only::STATUS;
    if api_only {
        let mut fields = FIELDS.to_vec();
        fields.push("api_stop");
        document::exact(receipt, &fields, "原 API 单角色关闭封存收据")?;
    } else {
        document::exact(receipt, FIELDS, "后继完整前像封存收据")?;
    }
    let index = attempts
        .iter()
        .position(|row| row == record)
        .ok_or("后继封存不属于完整历史")?;
    let prefix = &attempts[..index];
    let recovery_number = number(record)?;
    let (start, proof, before, prior_image) = if api_only {
        let original = api_only::load(
            backend,
            run,
            prefix,
            recovery_number,
            &receipt["request"],
            archive,
        )?;
        let stop = if api_only::observe_only(recovery_number) {
            original.proof["interrupted_close"]["api_stop"].clone()
        } else {
            api_only::verify_stop(backend, run)?
        };
        if receipt["api_stop"] != stop {
            return Err("原 API 单角色封存未绑定正常停止的完整证明".into());
        }
        if let Some(source) = original.proof.pointer("/failed_observation/source")
            && &record["sources"] != source
        {
            return Err("原观察封存改变了同一协调源码".into());
        }
        (
            original.start,
            original.proof,
            original.before,
            original.image,
        )
    } else {
        let original = revalidated::load(
            backend,
            run,
            prefix,
            recovery_number,
            &receipt["request"],
            archive,
        )?;
        (
            original.start,
            original.proof,
            original.before,
            original.image,
        )
    };
    if receipt["failed_start"] != start["number"]
        || receipt["failure_proof"] != proof
        || receipt["before"] != before
        || !receipt["collection_failure"].is_null()
        || receipt["history_length"].as_u64() != Some(u64::try_from(prefix.len())?)
        || receipt["history_sha256"] != digest::plan_hash(&json!(prefix))?
        || receipt["coordinator_source"] != record["sources"]
        || receipt["historical_image_compared"] != true
        || receipt["remote_writes"].as_u64() != Some(0)
        || receipt["restore_qualified"] != false
        || common::bound_file(backend, &record["result"], "后继封存结果")?
            != run.join(format!("results/{recovery_number:04}.json"))
    {
        return Err("后继封存没有绑定原失败、完整前像和相邻历史".into());
    }
    frozen_request(backend, receipt, prefix)?;
    let output = run.join(format!("seed-runtime/attempt-{recovery_number:04}"));
    if common::bound_file(backend, &receipt["runtime"], "后继封存运行配置")?
        != output.join("runtime/runtime.json")
    {
        return Err("后继封存配置不属于同一恢复 attempt".into());
    }
    let verified_image = image(backend, &output, receipt, Some(prior_image))?;
    let records = followup_records(archive, prefix, &start, record, api_only)?;
    Ok(
        json!({"start":start,"recovery":record,"records":records,"receipt":receipt,"image":verified_image}),
    )
}

fn followup_records(
    archive: &Value,
    prefix: &[Value],
    start: &Value,
    record: &Value,
    api_only: bool,
) -> Result<Vec<Value>> {
    let mut records = document::array(&archive["records"], "原封存历史")?.to_vec();
    if api_only {
        let start_index = prefix
            .iter()
            .position(|row| row == start)
            .ok_or("原 API 单角色封存缺少已核验的 START")?;
        records.extend_from_slice(&prefix[start_index..]);
    } else {
        records.push(start.clone());
    }
    records.push(record.clone());
    Ok(records)
}

fn failure(
    backend: &Path,
    run: &Path,
    prefix: &[Value],
    recovery_number: u64,
    receipt: &Value,
) -> Result<(Value, Value, Value)> {
    if receipt["status"] == "seed_source_partial_prelaunch_closed" {
        return partial::recovery_history(
            backend,
            run,
            prefix,
            recovery_number,
            &receipt["request"],
        );
    }
    let (start, collection) = origin(backend, run, prefix)?;
    let original = proof(backend, run, &start)?;
    Ok((start, original, collection))
}

fn image(backend: &Path, output: &Path, value: &Value, historical: Option<Value>) -> Result<Value> {
    let outer = common::read_bound(backend, &value["source_registration"], "原封存来源登记结果")?;
    let request = common::read_bound(backend, &outer["source_request"], "原封存来源请求")?;
    let mut selected = request["source"].clone();
    document::object(&selected, "原封存物理范围")?;
    selected["runtime_dir"] = json!(output.join("runtime"));
    let generation = common::read_bound(backend, &value["request"], "原封存生成请求")?;
    if generation["format_version"].as_u64() == Some(2) {
        selected["s3"]["configuration"] = generation["configuration"].clone();
    }
    let phases = if historical.is_some() {
        &["after"][..]
    } else {
        &["before", "after"][..]
    };
    let mut observed = historical.unwrap_or(Value::Null);
    for &phase in phases {
        if common::bound_file(backend, &value[phase], "原封存完整像")?
            != output.join(phase).join("image.json")
        {
            return Err("原封存完整像不属于同一恢复 attempt".into());
        }
        let image = images::verify(
            backend,
            &value[phase],
            &selected,
            &request,
            &value["source_registration"],
        )?;
        if phase == "after" && observed != image["image"] {
            return Err("未启动恢复采集前后完整像变化".into());
        }
        observed = image["image"].clone();
    }
    Ok(observed)
}

pub(in crate::recovery::source::evidence::running::history) fn starts(
    backend: &Path,
    run: &Path,
    attempts: &[Value],
) -> Result<Vec<Value>> {
    let archive = closed(backend, run, attempts)?;
    let consumed = archive["records"].as_array().map_or(&[][..], Vec::as_slice);
    let mut starts = attempts
        .iter()
        .filter(|row| {
            row["stage"] == "seed-runtime"
                && row["mode"] == "source-generation-start"
                && !consumed.contains(row)
        })
        .cloned()
        .collect::<Vec<_>>();
    if !archive.is_null()
        && starts.first().is_some_and(|row| {
            row["status"] == "failed"
                && row["result"].is_null()
                && row["error_type"] == "ValueError"
        })
    {
        let first = starts.first().ok_or("生成重试缺少原 START")?;
        let index = attempts
            .iter()
            .position(|row| row == first)
            .filter(|index| *index > 0)
            .ok_or("生成重试缺少相邻前序阶段")?;
        reregistration(backend, run, first, &attempts[index - 1])?;
        starts.remove(0);
    }
    let replay = super::super::lineage::authority(backend, run, attempts)?;
    if !replay.is_null() {
        starts.retain(|row| *row != replay["failed"]);
    }
    Ok(starts)
}

fn frozen_request(backend: &Path, value: &Value, prefix: &[Value]) -> Result<()> {
    let request = common::read_bound(backend, &value["request"], "原封存请求")?;
    coordinator::request(&request)?;
    for field in [
        "source_registration",
        "source_rebind",
        "review_successor",
        "current_storage",
    ] {
        if value[field] != request[field] {
            return Err("未启动封存改变了原冻结请求".into());
        }
    }
    for (mode, field) in [
        ("source-register", "source_registration"),
        ("source-rebind", "source_rebind"),
    ] {
        let records = prefix
            .iter()
            .filter(|row| {
                row["stage"] == "seed-runtime" && row["mode"] == mode && row["status"] == "passed"
            })
            .collect::<Vec<_>>();
        if records.len() != 1 || records[0]["result"] != value[field] {
            return Err("未启动封存改变了唯一来源登记或重绑定".into());
        }
    }
    let rebound = common::read_bound(backend, &value["source_rebind"], "原封存重绑定")?;
    for field in ["source_registration", "review_successor", "current_storage"] {
        if value[field] != rebound[field] {
            return Err("未启动封存改变了存储或后继工具关系".into());
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{api_followup, api_only, dual_closed};
    use serde_json::{Value, json};

    #[test]
    fn dual_start_closure_accepts_only_the_registered_order() {
        let api = json!({"status":api_only::STATUS});
        let dual = json!({"status":dual_closed::STATUS});
        let row = Value::Null;
        assert!(api_followup(&[]));
        assert!(api_followup(&[(&row, api.clone())]));
        assert!(api_followup(&[(&row, api.clone()), (&row, dual.clone())]));
        assert!(!api_followup(&[(&row, dual.clone())]));
        assert!(!api_followup(&[(&row, dual.clone()), (&row, api.clone())]));
        assert!(!api_followup(&[
            (&row, api.clone()),
            (&row, dual.clone()),
            (&row, dual.clone())
        ]));
        let first = json!({"number":94});
        let second = json!({"number":96});
        assert!(api_followup(&[
            (&row, api.clone()),
            (&first, dual.clone()),
            (&second, dual.clone())
        ]));
        assert!(!api_followup(&[
            (&row, api.clone()),
            (&second, dual.clone()),
            (&first, dual.clone())
        ]));
        assert!(!api_followup(&[
            (&row, api),
            (&first, dual.clone()),
            (&second, dual.clone()),
            (&second, dual)
        ]));
    }
}
