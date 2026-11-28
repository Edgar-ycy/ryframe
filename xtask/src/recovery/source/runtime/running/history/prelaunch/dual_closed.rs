//! 未发布启动的两次双角色收口只接受登记的原账本和原始文件。
use super::{RECOVER, START, audited, failed, missing, partial, read_controller};
use crate::{
    Result,
    local_test_path::validate_external_existing_file,
    recovery::{
        clone::native::{digest, json as document, resources::common},
        fixture_control,
        source::evidence::{images, running::history::lineage::failure::inputs::exact_directory},
    },
};
use serde_json::{Value, json};
use std::path::Path;

#[path = "dual_closed/registration.rs"]
mod registration;
#[path = "dual_closed/roles.rs"]
mod roles;
use registration::{FIRST, Registration, SECOND, Terminal};

pub(in crate::recovery::source::evidence) const STATUS: &str = "seed_source_dual_start_closed";

const HEAD: &str = "40638110f3fb8c84c25afbb49d5dc3ae3d697c85";
const TREE: &str = "cb39ee7be9500e07728e3e7150bcc3d9943b5462";
const FINGERPRINT: &str = "sha256:d7c6e21ebf3a45c3272427797699fc3e183a24f44dbed6680ee52c99519f30aa";
const IMAGE_SHA: &str = "91bded5bf0d30dc8eedf6163f81b511c97456a7e768911a3a3ad69866a92bf54";
const BINARIES_SHA: &str = "17941e549b33ae09e28ed5061b535a4d8980077ac8c130b64b23f5f5fdbf01ae";
const SHARED_CONFIG_SHA: &str = "ad9a785bcbb5c7f95fb6117653e75b3ec783a98709cac9d5c8860e09d8d0b604";
const API_CONFIG_SHA: &str = "ee6d7b98162a23b86e30c42913ac1f7ca32e1c11563a910f525347274c577a94";
const WORKER_CONFIG_SHA: &str = "ce850634f534e41eeafd1897a2546651c3f73d0f565bb48368be8d4c2e2e9741";

pub(in crate::recovery::source::evidence) struct Original {
    pub(in crate::recovery::source::evidence) start: Value,
    pub(in crate::recovery::source::evidence) proof: Value,
    pub(in crate::recovery::source::evidence) before: Value,
    pub(in crate::recovery::source::evidence) after: Value,
    pub(in crate::recovery::source::evidence) image: Value,
    pub(in crate::recovery::source::evidence) runtime: Value,
}

pub(in crate::recovery::source::evidence) fn candidate(prefix: &[Value]) -> bool {
    let [.., prior, start] = prefix else {
        return false;
    };
    registration(start).is_ok_and(|record| matches_candidate(record, prior, start))
}

pub(in crate::recovery::source::evidence) fn reserved_start(row: &Value) -> bool {
    registration(row).is_ok()
}

pub(super) fn registered_followup(first: &Value, second: &Value) -> bool {
    first["number"] == FIRST.recovery && second["number"] == SECOND.recovery
}

fn registration(row: &Value) -> Result<&'static Registration> {
    match row["number"].as_u64() {
        Some(number) if number == FIRST.attempt => Ok(&FIRST),
        Some(number) if number == SECOND.attempt => Ok(&SECOND),
        _ => Err("双角色收口缺少已登记的原启动序号".into()),
    }
}

fn matches_candidate(record: &Registration, prior: &Value, start: &Value) -> bool {
    let Some(terminal) = &record.terminal else {
        return false;
    };
    prior["number"] == record.prior
        && prior["stage"] == "seed-runtime"
        && prior["mode"] == RECOVER
        && prior["status"] == "passed"
        && prior["error_type"].is_null()
        && prior["result"]["sha256"] == record.prior_sha
        && start["number"] == record.attempt
        && start["started_at"] == record.started
        && start["finished_at"] == terminal.finished
        && start["sources"]["snapshot"]["head"] == HEAD
        && start["sources"]["worktree_fingerprint"] == FINGERPRINT
        && start["sources"] == prior["sources"]
        && failed(start, START, "StageError").is_ok()
}

pub(in crate::recovery::source::evidence) fn load(
    backend: &Path,
    run: &Path,
    prefix: &[Value],
    number: u64,
    request: &Value,
    archive: &Value,
) -> Result<Original> {
    let [.., prior, start] = prefix else {
        return Err("双角色收口缺少原封存及相邻失败".into());
    };
    let record = registration(start)?;
    let terminal = record
        .terminal
        .as_ref()
        .ok_or("双角色收口缺少原失败终态或完整后像登记")?;
    if number != record.recovery || !matches_candidate(record, prior, start) {
        return Err("双角色收口只接受已登记原封存后的相邻失败".into());
    }
    verify_archive(backend, run, record, prior, request, archive)?;
    audited(backend, &start["sources"], TREE)?;
    let (controller, owner) = read_controller(run, start)?;
    let (failure, executable) = failed_start(backend, run, record, terminal, &controller, &owner)?;
    let output = run.join(format!("g{:04}", record.attempt));
    let runtime_dir = output.join("runtime");
    verify_output(backend, run, &output, record)?;
    let internal = partial::verify_request(backend, run, request, &output)?;
    let intent = bound(backend, &output.join("intent.json"), record.intent)?;
    let reservation = common::read_bound(backend, &intent, "原启动意图")?;
    partial::verify_intent(&reservation, &internal, &runtime_dir)?;
    let first_error = record
        .first_error
        .map(|sha| first_error(backend, &output, record.attempt, sha, &controller, &intent))
        .transpose()?;
    let generation = common::read_bound(backend, &internal, "原代次请求")?;
    let registration = &generation["source_registration"];
    let (predecessor, selected) = selection(backend, &runtime_dir, &generation, archive)?;
    let files = runtime_files(
        backend,
        &output,
        &generation,
        &selected["scope_id"],
        record.runtime,
    )?;
    let before = bound(
        backend,
        &output.join("before").join("image.json"),
        record.before,
    )?;
    let after = bound(
        backend,
        &output.join("after").join("image.json"),
        terminal.after,
    )?;
    let lineage = verify_lineage(backend, &output, &before, registration, record.lineage)?;
    let image = original_images(
        backend,
        [&before, &after],
        &selected,
        &predecessor,
        registration,
        &archive["image"],
    )?;
    verify_output(backend, run, &output, record)?;
    let mut proof = json!({
        "attempt":digest::plan_hash(start)?,"prior":prior["result"],"source":start["sources"],
        "head":HEAD,"tree":TREE,"failure":failure,"controller":controller,"owner":owner,
        "executable":executable,"external_request":request,"request":internal,"intent":intent,
        "lineage":lineage,"runtime":files.runtime,"binaries":files.binaries,
        "configuration":files.configuration,"before":before,"after":after,"roles":null,
    });
    if let Some(first_error) = first_error {
        proof["first_error"] = first_error;
    }
    recheck(backend, run, start, &proof)?;
    proof["roles"] = roles::read(
        backend,
        &runtime_dir,
        record,
        &reservation["operations"],
        &selected["scope_id"],
        &proof["owner"],
    )?;
    Ok(Original {
        start: start.clone(),
        proof,
        before,
        after,
        image,
        runtime: files.runtime,
    })
}

fn recheck(backend: &Path, run: &Path, start: &Value, proof: &Value) -> Result<()> {
    let (controller, owner) = read_controller(run, start)?;
    if controller != proof["controller"] || owner != proof["owner"] {
        return Err("原失败控制器在核验期间变化".into());
    }
    let core = [
        "prior",
        "external_request",
        "failure",
        "request",
        "intent",
        "lineage",
        "before",
        "after",
        "runtime",
        "binaries",
    ];
    for descriptor in core
        .into_iter()
        .map(|key| &proof[key])
        .chain(document::array(
            &proof["configuration"],
            "双角色原配置文件",
        )?)
        .chain(proof.get("first_error"))
    {
        common::bound_file(backend, descriptor, "双角色原关闭证据")?;
    }
    Ok(())
}

fn verify_archive(
    backend: &Path,
    run: &Path,
    record: &Registration,
    prior: &Value,
    request: &Value,
    archive: &Value,
) -> Result<()> {
    if archive["recovery"] != *prior
        || archive["records"].as_array().and_then(|rows| rows.last()) != Some(prior)
        || archive["receipt"]["status"] != record.prior_status
        || archive["receipt"]["request"] != *request
        || common::bound_file(backend, &prior["result"], "双角色前序封存")?
            != run
                .join("results")
                .join(format!("{:04}.json", record.prior))
        || common::read_bound(backend, &prior["result"], "双角色前序封存")? != archive["receipt"]
    {
        return Err("双角色收口未继承原封存与同一请求".into());
    }
    Ok(())
}

fn failed_start(
    backend: &Path,
    run: &Path,
    record: &Registration,
    terminal: &Terminal,
    controller: &Value,
    owner: &Value,
) -> Result<(Value, Value)> {
    if controller["sha256"] != record.controller {
        return Err("原控制器摘要不同".into());
    }
    let failure = bound(
        backend,
        &run.join(format!("failure-{:04}.json", record.attempt)),
        terminal.failure,
    )?;
    if common::read_bound(backend, &failure, "原失败")?
        != json!({"format_version":2,"kind":"devex-stage-failure","attempt":record.attempt,
            "stage":"seed-runtime","mode":START,"operation_id":"clone.seed-runtime.source-generation-start",
            "error_type":"StageError","controller":controller})
    {
        return Err("原失败未绑定同一原生异常和控制器".into());
    }
    let path = Path::new(document::text(
        &owner["identity"]["executable"],
        "原冻结控制器",
    )?);
    validate_external_existing_file(path)?;
    let executable = common::binding(path)?;
    if executable["sha256"] != record.executable || executable["bytes"] != record.executable_bytes {
        return Err("原冻结控制器字节不同".into());
    }
    Ok((failure, executable))
}

fn verify_output(backend: &Path, run: &Path, output: &Path, record: &Registration) -> Result<()> {
    let number = record.attempt;
    missing(
        backend,
        &run.join("results").join(format!("{number:04}.json")),
    )?;
    missing(
        backend,
        &run.join("seed-runtime")
            .join(format!("attempt-{number:04}")),
    )?;
    let mut files = vec!["request.json", "intent.json", "dataset-lineage.json"];
    if record.first_error.is_some() {
        files.push("start-failure.json");
    }
    exact_directory(
        backend,
        output,
        &files,
        &["before", "after", "runtime", "runtime-configuration"],
    )
}

fn first_error(
    backend: &Path,
    output: &Path,
    attempt: u64,
    sha: &str,
    controller: &Value,
    intent: &Value,
) -> Result<Value> {
    let path = output.join("start-failure.json");
    let binding = bound(backend, &path, sha)?;
    let metadata = std::fs::symlink_metadata(&path)?;
    let expected = json!({
        "format_version":1,"kind":"seed-source-start-failure","attempt":attempt,
        "controller":controller,"intent":intent,"phase":"running-observation",
        "category":"step-failed","os_error":null,
        "inner":{"step":{"kind":"role","role":"api","step":"listener"}}
    });
    if common::link_count_for(&path, &metadata)? != 1
        || common::read_bound(backend, &binding, "双角色原启动首因")? != expected
    {
        return Err("双角色收口的原启动首因与控制器、意图或固定阶段不同".into());
    }
    Ok(binding)
}

fn selection(
    backend: &Path,
    runtime: &Path,
    generation: &Value,
    archive: &Value,
) -> Result<(Value, Value)> {
    for field in [
        "source_registration",
        "source_rebind",
        "review_successor",
        "current_storage",
    ] {
        if generation[field] != archive["receipt"][field] {
            return Err("原请求改变了封存来源或存储绑定".into());
        }
    }
    let outer = common::read_bound(
        backend,
        &generation["source_registration"],
        "原来源登记结果",
    )?;
    if outer["status"] != "seed_source_registered" {
        return Err("未绑定已通过的原来源登记".into());
    }
    let predecessor = common::read_bound(backend, &outer["source_request"], "原已登记来源请求")?;
    let mut selected = predecessor["source"].clone();
    document::object(&selected, "物理来源")?;
    selected["runtime_dir"] = json!(runtime);
    selected["s3"]["configuration"] = generation["configuration"].clone();
    Ok((predecessor, selected))
}

struct RuntimeFiles {
    runtime: Value,
    binaries: Value,
    configuration: Vec<Value>,
}

fn runtime_files(
    backend: &Path,
    output: &Path,
    generation: &Value,
    scope: &Value,
    runtime_sha: &str,
) -> Result<RuntimeFiles> {
    let root = output.join("runtime-configuration");
    let runtime_dir = output.join("runtime");
    exact_directory(backend, &root, &[], &["config", "worker-config"])?;
    let mut configuration = Vec::new();
    for (name, sha) in [
        ("config", API_CONFIG_SHA),
        ("worker-config", WORKER_CONFIG_SHA),
    ] {
        let dir = root.join(name);
        exact_directory(backend, &dir, &["app.toml", "app.test.toml"], &[])?;
        configuration.push(bound(backend, &dir.join("app.toml"), SHARED_CONFIG_SHA)?);
        configuration.push(bound(backend, &dir.join("app.test.toml"), sha)?);
    }
    let runtime = bound(backend, &runtime_dir.join("runtime.json"), runtime_sha)?;
    let binaries = bound(backend, &runtime_dir.join("binaries.json"), BINARIES_SHA)?;
    let execution = Path::new(document::text(&generation["execution_backend"], "执行根")?);
    let actual = fixture_control::verify_full_stack_runtime(execution, &runtime_dir)?;
    if actual != common::read_bound(backend, &runtime, "原运行合同")?
        || actual["api_config_dir"] != json!(root.join("config"))
        || actual["worker_config_dir"] != json!(root.join("worker-config"))
        || actual["scope_id"] != *scope
    {
        return Err("运行合同的实际配置、产物或来源范围不同".into());
    }
    Ok(RuntimeFiles {
        runtime,
        binaries,
        configuration,
    })
}

fn verify_lineage(
    backend: &Path,
    output: &Path,
    before: &Value,
    registration: &Value,
    sha: &str,
) -> Result<Value> {
    let lineage = bound(backend, &output.join("dataset-lineage.json"), sha)?;
    let actual = common::read_bound(backend, &lineage, "原数据集血缘")?;
    if actual["format_version"] != 1
        || actual["kind"] != "restore-source-derived-dataset-lineage"
        || actual["status"] != "derived_dataset_verified"
        || actual["source_registration"] != *registration
        || actual["current_image"] != *before
        || actual["restore_qualified"] != false
    {
        return Err("原数据集血缘没有绑定同一原来源和完整前像".into());
    }
    Ok(lineage)
}

fn original_images(
    backend: &Path,
    descriptors: [&Value; 2],
    selected: &Value,
    predecessor: &Value,
    registration: &Value,
    archived: &Value,
) -> Result<Value> {
    for descriptor in descriptors {
        let verified = images::verify(backend, descriptor, selected, predecessor, registration)?;
        if verified["image_sha256"] != IMAGE_SHA || verified["image"] != *archived {
            return Err("原始前后像与原封存的完整逻辑像不同".into());
        }
    }
    Ok(archived.clone())
}

fn bound(backend: &Path, path: &Path, sha: &str) -> Result<Value> {
    let binding = common::binding(path)?;
    common::bound_file(backend, &binding, "固定原文件")?;
    if binding["sha256"] != sha {
        return Err("固定原文件字节不同".into());
    }
    Ok(binding)
}

pub(in crate::recovery::source::evidence) fn require_stopped(
    backend: &Path,
    start: &Value,
    proof: &Value,
) -> Result<()> {
    let record = registration(start)?;
    if record.terminal.is_none() {
        return Err("双角色收口缺少原失败终态或完整后像登记".into());
    }
    common::require_recorded_stopped(&proof["owner"]["identity"])?;
    if let Some(sha) = record.first_error {
        let binding = &proof["first_error"];
        if binding["sha256"] != sha {
            return Err("双角色原启动首因的绑定不同".into());
        }
        common::bound_file(backend, binding, "双角色原启动首因")?;
    }
    roles::require_stopped(backend, record, &proof["roles"])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_exact_adjacent_failed_dual_start_can_be_selected() {
        let terminal = FIRST.terminal.as_ref().unwrap();
        let sources = json!({"snapshot":{"head":HEAD},"worktree_fingerprint":FINGERPRINT});
        let prior = json!({"number":FIRST.prior,"stage":"seed-runtime","mode":RECOVER,"status":"passed",
            "error_type":null,"sources":sources,"result":{"sha256":FIRST.prior_sha}});
        let start = json!({"number":FIRST.attempt,"stage":"seed-runtime","mode":START,"status":"failed",
            "error_type":"StageError","result":null,"started_at":FIRST.started,"finished_at":terminal.finished,"sources":sources});
        assert!(candidate(&[prior.clone(), start.clone()]));
        assert!(!candidate(&[prior.clone(), json!({}), start.clone()]));
        assert!(!candidate(&[prior.clone(), start.clone(), json!({})]));
        for (key, unexpected) in [
            ("status", json!("passed")),
            ("number", json!(94)),
            ("error_type", json!("ValueError")),
            ("finished_at", json!(FIRST.started)),
            ("result", json!({})),
        ] {
            let mut changed = start.clone();
            changed[key] = unexpected;
            assert!(!candidate(&[prior.clone(), changed]), "{key}");
        }
        let mut wrong_prior = prior;
        wrong_prior["result"]["sha256"] = json!(FIRST.controller);
        assert!(!candidate(&[wrong_prior, start.clone()]));

        let successor = json!({"number":SECOND.attempt});
        assert!(reserved_start(&successor));
        assert!(!candidate(&[start, successor]));
        assert!(!reserved_start(&json!({"number":97})));
        let terminal = SECOND.terminal.as_ref().unwrap();
        let prior = json!({"number":SECOND.prior,"stage":"seed-runtime","mode":RECOVER,"status":"passed",
            "error_type":null,"sources":sources,"result":{"sha256":SECOND.prior_sha}});
        let start = json!({"number":SECOND.attempt,"stage":"seed-runtime","mode":START,"status":"failed",
            "error_type":"StageError","result":null,"started_at":SECOND.started,"finished_at":terminal.finished,"sources":sources});
        assert!(candidate(&[prior.clone(), start.clone()]));
        let mut wrong_prior = prior.clone();
        wrong_prior["result"]["sha256"] = json!(FIRST.prior_sha);
        assert!(!candidate(&[wrong_prior, start.clone()]));
        let mut wrong_finish = start;
        wrong_finish["finished_at"] = json!(SECOND.started);
        assert!(!candidate(&[prior, wrong_finish]));
    }
}
