//! 来源运行收据与原始行证据只读取同代文件；不承担远端写入。
use super::super::super::inventory;
use super::{documents, model};
use crate::utc_timestamp::now_rfc3339;
use crate::{
    Result,
    recovery::{clone::native::resources::common, inputs::source_runtime},
};
use serde_json::{Value, json};
use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
};

pub(in crate::recovery::source::evidence) const CANDIDATE_RUNTIME_KIND: &str =
    "restore-candidate-direct-source-runtime";
pub(in crate::recovery::source::evidence) const CANDIDATE_PENDING: &str =
    "candidate-runtime.pending.json";
pub(in crate::recovery::source::evidence) const CANDIDATE_FINAL: &str = "source-runtime.json";
const CANDIDATE_CLOSURE: &str = "candidate_closure";

const PRODUCER: &[(&str, &str)] = &[
    ("intent", "source-producer-intent.json"),
    ("process", "source-producer.json"),
    ("ready", "source-producer-ready.json"),
    ("stdout", "source-producer.stdout.json"),
    ("stderr", "source-producer.stderr.log"),
    ("completion", "source-producer-completion.json"),
];

pub(super) fn directory(args: &Value) -> Result<(PathBuf, PathBuf)> {
    let backend = PathBuf::from(documents::text(&args["backend"], "来源后端")?);
    let directory = PathBuf::from(documents::text(&args["directory"], "来源证据目录")?);
    common::local_directory(&backend, &directory, "来源证据目录")?;
    Ok((backend, directory))
}

pub(super) fn producer_bindings(directory: &Path) -> Result<Value> {
    let mut result = json!({});
    for (key, name) in PRODUCER {
        result[*key] = common::binding(&directory.join(name))?;
    }
    Ok(result)
}

pub(super) fn create(args: &Value) -> Result<Value> {
    documents::exact(
        args,
        &[
            "backend",
            "directory",
            "lineage",
            "start",
            "started_at",
            "before",
            "after",
            "effects",
            "cleanup",
            "recovery",
        ],
        "来源运行收据生成参数",
    )?;
    let (_, directory) = directory(args)?;
    let version = if args["cleanup"]["kind"] == "restore-source-warm-redis-expiry" {
        4
    } else {
        3
    };
    let mut value = json!({"format_version":version,"kind":"restore-source-runtime","status":"source_runtime_verified",
        "source_generation":args["start"],"dataset_lineage":args["lineage"],"before":args["before"],"after":args["after"],
        "producer":producer_bindings(&directory)?,"verification":common::binding(&directory.join("source-producer.stdout.json"))?,
        "login_audit":common::binding(&directory.join("audit/login-audit.json"))?,
        "cache_cleanup":common::binding(&directory.join("cache-cleanup.json"))?,"evidence":{
            "before":inventory::manifest(&directory.join("before"))?,"after":inventory::manifest(&directory.join("after"))?,
            "audit":inventory::manifest(&directory.join("audit"))?},"write_effects":args["effects"],
        "started_at":args["started_at"],"verified_at":now_rfc3339(),
        "remote_writes":model::remote_writes(&json!({"cleanup":args["cleanup"],"recovered":!args["recovery"].is_null()}))?,
        "restore_qualified":false});
    if !args["recovery"].is_null() {
        value["recovery"] = args["recovery"].clone();
    }
    if source_runtime::is_retry_directory(&directory) {
        value["retry"] = common::binding(&directory.join(source_runtime::RETRY_INTENT))?;
    }
    Ok(value)
}

pub(super) fn root_entries(recovered: bool) -> BTreeSet<&'static str> {
    let mut result = BTreeSet::from([
        "before",
        "after",
        "audit",
        "source-tools",
        "source-producer-intent.json",
        "source-producer.json",
        "source-producer-ready.json",
        "source-producer.stdout.json",
        "source-producer.stderr.log",
        "source-producer-completion.json",
        "source-producer-configuration.json",
        "cache-cleanup.json",
        "source-runtime.json",
    ]);
    if recovered {
        result.extend([
            "failed.json",
            "source-verification-recovery-intent.json",
            "source-verification-recovery.json",
            "recovery-audit",
        ]);
    }
    result
}

pub(super) fn schema(args: &Value) -> Result<Value> {
    schema_for(args, None)
}

pub(in crate::recovery::source::evidence) fn candidate_schema(
    args: &Value,
    pending: bool,
) -> Result<Value> {
    schema_for(args, Some(pending))
}

fn schema_for(args: &Value, candidate: Option<bool>) -> Result<Value> {
    documents::exact(args, &["backend", "directory", "value"], "来源运行收据参数")?;
    let (backend, directory) = directory(args)?;
    let value = &args["value"];
    let recovered = value.get("recovery").is_some();
    let warm = value["format_version"].as_u64() == Some(4);
    let mut fields = source_runtime::fields(recovered, value.get("retry").is_some());
    if candidate == Some(false) {
        fields.push(CANDIDATE_CLOSURE);
    }
    documents::exact(value, &fields, "来源运行收据")?;
    let actual = crate::recovery::runtime::dataset_authority::reads::entries(&directory)?
        .map(|entry| entry.map(|entry| entry.file_name().to_string_lossy().into_owned()))
        .collect::<std::io::Result<BTreeSet<_>>>()?;
    let mut expected = root_entries(recovered)
        .into_iter()
        .map(str::to_owned)
        .collect::<BTreeSet<_>>();
    if candidate == Some(true) {
        expected.remove(CANDIDATE_FINAL);
    }
    let attempt_entries = super::cache_attempt::entries(&backend, &directory)?;
    if warm {
        if recovered || !attempt_entries.is_empty() {
            return Err("暖来源只接受原生产者和自然过期证据".into());
        }
    } else if attempt_entries.is_empty() {
        return Err("已封口来源缺少原缓存 attempt".into());
    }
    expected.extend(attempt_entries.into_iter().map(str::to_owned));
    documents::exact(
        &value["producer"],
        &[
            "intent",
            "process",
            "ready",
            "stdout",
            "stderr",
            "completion",
        ],
        "来源生产者绑定",
    )?;
    let retry = source_runtime::is_retry_directory(&directory);
    if !source_runtime::is_verification_directory(&directory)
        || !matches!(value["format_version"].as_u64(), Some(3 | 4))
        || value["kind"]
            != if candidate.is_some() {
                CANDIDATE_RUNTIME_KIND
            } else {
                "restore-source-runtime"
            }
        || candidate.is_some() && (!warm || recovered || retry)
        || value["status"] != "source_runtime_verified"
        || value["restore_qualified"] != false
        || actual != expected
        || recovered && !value["recovery"].is_object()
        || retry != value.get("retry").is_some()
        || retry && (!warm || recovered || !value["retry"].is_object())
    {
        return Err("来源运行收据版本、状态或证据集合无效".into());
    }
    if producer_bindings(&directory)? != value["producer"] {
        return Err("来源运行收据的生产者文件绑定已变化".into());
    }
    if common::binding(&directory.join("source-producer.stdout.json"))? != value["verification"] {
        return Err("来源运行收据没有绑定原生 stdout".into());
    }
    Ok(json!({"recovered":recovered}))
}

pub(super) fn login(args: &Value) -> Result<Value> {
    documents::exact(
        args,
        &["backend", "directory", "descriptor"],
        "来源登录审计参数",
    )?;
    let (backend, directory) = directory(args)?;
    let path = common::bound_file(&backend, &args["descriptor"], "来源登录审计")?;
    if path != directory.join("audit/login-audit.json") {
        return Err("来源登录审计不属于同一 verification 目录".into());
    }
    let value = documents::read(&path)?;
    documents::exact(
        &value,
        &[
            "format_version",
            "kind",
            "status",
            "before_rows",
            "after_old_rows",
            "after_new_rows",
            "verified",
            "completed_at",
        ],
        "来源登录审计",
    )?;
    if value["format_version"].as_u64() != Some(1)
        || value["kind"] != "restore-source-login-audit"
        || value["status"] != "verified"
    {
        return Err("来源登录审计类型或状态无效".into());
    }
    for (key, name) in [
        ("before_rows", "login-before.tsv"),
        ("after_old_rows", "login-after-old.tsv"),
        ("after_new_rows", "login-after-new.tsv"),
    ] {
        if value[key] != common::binding(&directory.join("audit").join(name))? {
            return Err("来源登录审计原始行证据已变化".into());
        }
    }
    if common::binding(&path)? != args["descriptor"] {
        return Err("来源登录审计在核验期间变化".into());
    }
    Ok(value)
}

/// 组合根已取得代次事实与完整前后像；在发布成功前解释全部证据与副作用。
pub(super) fn final_check(args: &Value) -> Result<Value> {
    final_check_with(args, false)
}

pub(in crate::recovery::source::evidence) fn final_check_with(
    args: &Value,
    pending: bool,
) -> Result<Value> {
    documents::exact(
        args,
        &[
            "backend",
            "directory",
            "descriptor",
            "receipt",
            "before",
            "expected_before",
            "effects",
            "cleanup",
            "recovered",
        ],
        "来源运行封口参数",
    )?;
    let (backend, directory) = directory(args)?;
    let receipt = &args["receipt"];
    let cleanup = &args["cleanup"];
    let recovered = args["recovered"].as_bool().ok_or("来源恢复标志无效")?;
    let warm = receipt["format_version"].as_u64() == Some(4);
    if warm {
        if recovered || cleanup["kind"] != "restore-source-warm-redis-expiry" {
            return Err("暖来源封口没有绑定自然过期证据".into());
        }
    } else {
        super::cache_attempt::validate_cleanup(&backend, &directory, cleanup)?;
        if documents::array(&cleanup["after"], "来源缓存后像")?.len() != 33
            || !recovered && cleanup["execution"] != "confirmed_watch_exec"
        {
            return Err("来源运行收据的授权缓存副作用与完整像不同".into());
        }
    }
    if args["before"] != args["expected_before"] {
        return Err("来源验收前像与 start 运行像不同".into());
    }
    if receipt["write_effects"] != args["effects"]
        || receipt["remote_writes"]
            != model::remote_writes(&json!({"cleanup":cleanup,"recovered":recovered}))?
    {
        return Err("来源运行收据的业务副作用与完整像不同".into());
    }
    documents::exact(
        &receipt["evidence"],
        &["before", "after", "audit"],
        "来源验收文件清单",
    )?;
    for name in ["before", "after", "audit"] {
        if receipt["evidence"][name] != json!(inventory::manifest(&directory.join(name))?) {
            return Err("来源验收证据文件集合或字节发生变化".into());
        }
    }
    let completion = documents::read(&directory.join("source-producer-completion.json"))?;
    let mut times = vec![&receipt["started_at"], &completion["completed_at"]];
    if warm {
        times.push(&cleanup["started_at"]);
    }
    times.extend([&cleanup["cleaned_at"], &receipt["verified_at"]]);
    model::time_order(&json!({"label":"来源运行收据时间","values":times}))?;
    let file = if pending {
        candidate_pending(&directory)?
    } else {
        directory.join(CANDIDATE_FINAL)
    };
    if common::binding(&file)? != args["descriptor"] {
        return Err("来源运行收据在核验期间变化".into());
    }
    Ok(Value::Null)
}

pub(in crate::recovery::source::evidence) fn candidate_pending(
    directory: &Path,
) -> Result<PathBuf> {
    Ok(directory
        .parent()
        .ok_or("候选验证缺少原代次目录")?
        .join(CANDIDATE_PENDING))
}

pub(in crate::recovery::source::evidence) fn seal_candidate(
    pending: &Value,
    descriptor: &Value,
    controller: &Value,
) -> Value {
    let mut final_receipt = pending.clone();
    final_receipt[CANDIDATE_CLOSURE] = json!({"format_version":1,"kind":"restore-candidate-direct-runtime-closure","pending":descriptor,"controller":controller,"verified_at":now_rfc3339(),"run_lock_released":true});
    final_receipt
}

pub(in crate::recovery::source::evidence) fn verify_seal(
    backend: &Path,
    directory: &Path,
    receipt: &Value,
    controller: &Value,
) -> Result<()> {
    let seal = &receipt[CANDIDATE_CLOSURE];
    documents::exact(
        seal,
        &[
            "format_version",
            "kind",
            "pending",
            "controller",
            "verified_at",
            "run_lock_released",
        ],
        "正式候选运行封口",
    )?;
    if seal["format_version"] != 1
        || seal["kind"] != "restore-candidate-direct-runtime-closure"
        || seal["run_lock_released"] != true
        || seal["controller"] != *controller
        || common::bound_file(backend, &seal["pending"], "候选封存前验证收据")?
            != candidate_pending(directory)?
    {
        return Err("候选正式运行缺少同一控制器释放原运行锁的正向封口".into());
    }
    let mut expected = receipt.clone();
    expected
        .as_object_mut()
        .ok_or("候选正式运行收据必须是对象")?
        .remove(CANDIDATE_CLOSURE);
    if common::read_bound(backend, &seal["pending"], "候选封存前验证收据")? != expected {
        return Err("候选正式运行收据与已验证封存前原件不同".into());
    }
    model::time_order(
        &json!({"label":"候选运行正向封口","values":[receipt["verified_at"],seal["verified_at"]]}),
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn candidate_runtime_receipt_alone_cannot_authorize_stop() {
        let unsealed = json!({"format_version":4,"kind":CANDIDATE_RUNTIME_KIND,"status":"source_runtime_verified","verified_at":"2026-12-12T12:00:00Z"});
        let controller = json!({"pid":9,"started":"123"});
        let binding = json!({"path":"unverified.json","bytes":1,"sha256":"0"});
        assert!(
            verify_seal(
                Path::new("."),
                Path::new("verification"),
                &unsealed,
                &controller
            )
            .is_err()
        );
        let sealed = seal_candidate(&unsealed, &binding, &controller);
        assert_eq!(sealed[CANDIDATE_CLOSURE]["pending"], binding);
        assert!(
            verify_seal(
                Path::new("."),
                Path::new("verification"),
                &sealed,
                &json!({"pid":10})
            )
            .is_err()
        );
    }
}
