//! 第 93 次未发布启动的双角色收口只接受原账本和原始文件。
use super::{RECOVER, START, api_only, audited, failed, missing, partial, read_controller};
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

#[path = "dual_closed/roles.rs"]
mod roles;

pub(in crate::recovery::source::evidence) const STATUS: &str = "seed_source_dual_start_closed";

const ATTEMPT: u64 = 93;
const RECOVERY: u64 = 94;
const PRIOR: u64 = 92;
const PRIOR_SHA: &str = "533b77a6734a1d297ac441698e8fdcfe9b819a57b0b54ef56670086657ca3115";
const STARTED: &str = "2026-11-27T19:49:42.408796+00:00";
const FINISHED: &str = "2026-11-27T21:57:37.418210+00:00";
const HEAD: &str = "40638110f3fb8c84c25afbb49d5dc3ae3d697c85";
const TREE: &str = "cb39ee7be9500e07728e3e7150bcc3d9943b5462";
const FINGERPRINT: &str = "sha256:d7c6e21ebf3a45c3272427797699fc3e183a24f44dbed6680ee52c99519f30aa";
const CONTROLLER_SHA: &str = "d05f850cc8644f88e3ad63d38cf080c0dca2b251c23660861a64d621915e11c2";
const FAILURE_SHA: &str = "1432c73b01c2a5b17cc5ef2a9eb90615b15bd0b55571bd12acee961a7fc562f7";
const EXECUTABLE_SHA: &str = "6482043cf60ee0ac7af3ac2c447579d4591136e5234e19ccd359f23d1dbbf5d9";
const INTENT_SHA: &str = "678152de6864fb8ec9dc5979652763cae406f4df8e3f30493267e9987c7ed83b";
const LINEAGE_SHA: &str = "9e1f8c57ef6ab472776456d562f1e61274792be7aaee99abd0efd0ff8b1cc02b";
const BEFORE_SHA: &str = "3914ed4cc6ae1215729185aac51e0af9594d99d38537dd23405c05fcc4e34375";
const AFTER_SHA: &str = "a0fb85e247d923d95ad1664bd5a058ca5036029642f020361a0127a78d56c932";
const IMAGE_SHA: &str = "91bded5bf0d30dc8eedf6163f81b511c97456a7e768911a3a3ad69866a92bf54";
const RUNTIME_SHA: &str = "184f0a9bf14f534f7041d5c6f77d160e3b680b6e2b493c8e9e073521c40d043c";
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
    prior["number"] == PRIOR
        && prior["stage"] == "seed-runtime"
        && prior["mode"] == RECOVER
        && prior["status"] == "passed"
        && prior["error_type"].is_null()
        && prior["result"]["sha256"] == PRIOR_SHA
        && start["number"] == ATTEMPT
        && start["started_at"] == STARTED
        && start["finished_at"] == FINISHED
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
    if number != RECOVERY || !candidate(prefix) {
        return Err("双角色收口只接受第 92 次封存后的原第 93 次失败".into());
    }
    verify_archive(backend, run, prior, request, archive)?;
    audited(backend, &start["sources"], TREE)?;
    let (controller, owner) = read_controller(run, start)?;
    let (failure, executable) = failed_start(backend, run, &controller, &owner)?;
    let output = run.join("g0093");
    let runtime_dir = output.join("runtime");
    verify_output(backend, run, &output)?;
    let internal = partial::verify_request(backend, run, request, &output)?;
    let intent = bound(backend, &output.join("intent.json"), INTENT_SHA)?;
    let reservation = common::read_bound(backend, &intent, "第 93 次原启动意图")?;
    partial::verify_intent(&reservation, &internal, &runtime_dir)?;
    let generation = common::read_bound(backend, &internal, "第 93 次原代次请求")?;
    let registration = &generation["source_registration"];
    let (predecessor, selected) = selection(backend, &runtime_dir, &generation, archive)?;
    let files = runtime_files(backend, &output, &generation, &selected["scope_id"])?;
    let before = bound(
        backend,
        &output.join("before").join("image.json"),
        BEFORE_SHA,
    )?;
    let after = bound(backend, &output.join("after").join("image.json"), AFTER_SHA)?;
    let lineage = verify_lineage(backend, &output, &before, registration)?;
    let image = original_images(
        backend,
        [&before, &after],
        &selected,
        &predecessor,
        registration,
        &archive["image"],
    )?;
    verify_output(backend, run, &output)?;
    if read_controller(run, start)? != (controller.clone(), owner.clone()) {
        return Err("第 93 次原失败控制器在核验期间变化".into());
    }
    for descriptor in [
        &prior["result"],
        request,
        &failure,
        &internal,
        &intent,
        &lineage,
        &before,
        &after,
        &files.runtime,
        &files.binaries,
    ]
    .into_iter()
    .chain(files.configuration.iter())
    {
        common::bound_file(backend, descriptor, "第 93 次双角色原关闭证据")?;
    }
    let roles = roles::read(
        backend,
        &runtime_dir,
        &reservation["operations"],
        &selected["scope_id"],
        &owner,
    )?;
    let proof = json!({
        "attempt":digest::plan_hash(start)?,"prior":prior["result"],"source":start["sources"],
        "head":HEAD,"tree":TREE,"failure":failure,"controller":controller,"owner":owner,
        "executable":executable,"external_request":request,"request":internal,"intent":intent,
        "lineage":lineage,"runtime":files.runtime,"binaries":files.binaries,
        "configuration":files.configuration,"before":before,"after":after,"roles":roles,
    });
    Ok(Original {
        start: start.clone(),
        proof,
        before,
        after,
        image,
        runtime: files.runtime,
    })
}

fn verify_archive(
    backend: &Path,
    run: &Path,
    prior: &Value,
    request: &Value,
    archive: &Value,
) -> Result<()> {
    if archive["recovery"] != *prior
        || archive["records"].as_array().and_then(|rows| rows.last()) != Some(prior)
        || archive["receipt"]["status"] != api_only::STATUS
        || archive["receipt"]["request"] != *request
        || common::bound_file(backend, &prior["result"], "第 92 次原封存")?
            != run.join("results").join("0092.json")
        || common::read_bound(backend, &prior["result"], "第 92 次原封存")? != archive["receipt"]
    {
        return Err("第 93 次双角色收口未继承第 92 次原封存与同一请求".into());
    }
    Ok(())
}

fn failed_start(
    backend: &Path,
    run: &Path,
    controller: &Value,
    owner: &Value,
) -> Result<(Value, Value)> {
    if controller["sha256"] != CONTROLLER_SHA {
        return Err("第 93 次原控制器摘要不同".into());
    }
    let failure = bound(backend, &run.join("failure-0093.json"), FAILURE_SHA)?;
    if common::read_bound(backend, &failure, "第 93 次原失败")?
        != json!({"format_version":2,"kind":"devex-stage-failure","attempt":ATTEMPT,
            "stage":"seed-runtime","mode":START,"operation_id":"clone.seed-runtime.source-generation-start",
            "error_type":"StageError","controller":controller})
    {
        return Err("第 93 次原失败未绑定同一原生异常和控制器".into());
    }
    let path = Path::new(document::text(
        &owner["identity"]["executable"],
        "第 93 次原冻结控制器",
    )?);
    validate_external_existing_file(path)?;
    let executable = common::binding(path)?;
    if executable["sha256"] != EXECUTABLE_SHA || executable["bytes"] != 76_070_400 {
        return Err("第 93 次原冻结控制器字节不同".into());
    }
    Ok((failure, executable))
}

fn verify_output(backend: &Path, run: &Path, output: &Path) -> Result<()> {
    missing(backend, &run.join("results").join("0093.json"))?;
    missing(backend, &run.join("seed-runtime").join("attempt-0093"))?;
    exact_directory(
        backend,
        output,
        &["request.json", "intent.json", "dataset-lineage.json"],
        &["before", "after", "runtime", "runtime-configuration"],
    )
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
            return Err("第 93 次原请求改变了封存来源或存储绑定".into());
        }
    }
    let outer = common::read_bound(
        backend,
        &generation["source_registration"],
        "第 93 次原来源登记结果",
    )?;
    if outer["status"] != "seed_source_registered" {
        return Err("第 93 次未绑定已通过的原来源登记".into());
    }
    let predecessor = common::read_bound(
        backend,
        &outer["source_request"],
        "第 93 次原已登记来源请求",
    )?;
    let mut selected = predecessor["source"].clone();
    document::object(&selected, "第 93 次物理来源")?;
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
    let runtime = bound(backend, &runtime_dir.join("runtime.json"), RUNTIME_SHA)?;
    let binaries = bound(backend, &runtime_dir.join("binaries.json"), BINARIES_SHA)?;
    let execution = Path::new(document::text(
        &generation["execution_backend"],
        "第 93 次执行根",
    )?);
    let actual = fixture_control::verify_full_stack_runtime(execution, &runtime_dir)?;
    if actual != common::read_bound(backend, &runtime, "第 93 次原运行合同")?
        || actual["api_config_dir"] != json!(root.join("config"))
        || actual["worker_config_dir"] != json!(root.join("worker-config"))
        || actual["scope_id"] != *scope
    {
        return Err("第 93 次运行合同的实际配置、产物或来源范围不同".into());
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
) -> Result<Value> {
    let lineage = bound(backend, &output.join("dataset-lineage.json"), LINEAGE_SHA)?;
    let actual = common::read_bound(backend, &lineage, "第 93 次原数据集血缘")?;
    if actual["format_version"] != 1
        || actual["kind"] != "restore-source-derived-dataset-lineage"
        || actual["status"] != "derived_dataset_verified"
        || actual["source_registration"] != *registration
        || actual["current_image"] != *before
        || actual["restore_qualified"] != false
    {
        return Err("第 93 次原数据集血缘没有绑定同一原来源和完整前像".into());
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
            return Err("第 93 次原始前后像与第 92 次封存的完整逻辑像不同".into());
        }
    }
    Ok(archived.clone())
}

fn bound(backend: &Path, path: &Path, sha: &str) -> Result<Value> {
    let binding = common::binding(path)?;
    common::bound_file(backend, &binding, "第 93 次固定原文件")?;
    if binding["sha256"] != sha {
        return Err("第 93 次固定原文件字节不同".into());
    }
    Ok(binding)
}

pub(in crate::recovery::source::evidence) fn require_stopped(
    backend: &Path,
    proof: &Value,
) -> Result<()> {
    common::require_recorded_stopped(&proof["owner"]["identity"])?;
    roles::require_stopped(backend, &proof["roles"])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_exact_adjacent_failed_dual_start_can_be_selected() {
        let sources = json!({"snapshot":{"head":HEAD},"worktree_fingerprint":FINGERPRINT});
        let prior = json!({"number":PRIOR,"stage":"seed-runtime","mode":RECOVER,"status":"passed",
            "error_type":null,"sources":sources,"result":{"sha256":PRIOR_SHA}});
        let start = json!({"number":ATTEMPT,"stage":"seed-runtime","mode":START,"status":"failed",
            "error_type":"StageError","result":null,"started_at":STARTED,"finished_at":FINISHED,"sources":sources});
        assert!(candidate(&[prior.clone(), start.clone()]));
        assert!(!candidate(&[prior.clone(), json!({}), start.clone()]));
        assert!(!candidate(&[prior.clone(), start.clone(), json!({})]));
        for (key, unexpected) in [
            ("status", json!("passed")),
            ("number", json!(94)),
            ("error_type", json!("ValueError")),
            ("finished_at", json!(STARTED)),
            ("result", json!({})),
        ] {
            let mut changed = start.clone();
            changed[key] = unexpected;
            assert!(!candidate(&[prior.clone(), changed]), "{key}");
        }
        let mut wrong_prior = prior;
        wrong_prior["result"]["sha256"] = json!(CONTROLLER_SHA);
        assert!(!candidate(&[wrong_prior, start]));
    }
}
