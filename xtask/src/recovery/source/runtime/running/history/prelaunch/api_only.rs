//! 第 89 次只启动了原 API；第 90 次正常停止，第 91 次和接续只复核与观察。
use super::{RECOVER, START, audited, failed, missing, partial, read_controller, revalidated};
use crate::{
    Result,
    local_test_path::validate_external_existing_file,
    recovery::{
        clone::native::{digest, json as document, resources::common},
        fixture_control::{self, services::lifecycle::readonly},
        source::evidence::{
            images,
            running::{history::lineage::failure::inputs::exact_directory, roles},
        },
    },
};
use serde_json::{Value, json};
use std::{
    collections::BTreeSet,
    fs,
    path::{Path, PathBuf},
};

#[path = "api_only/attempts.rs"]
mod attempts;
use attempts::adjacent;

const ATTEMPT: u64 = 89;
const RECOVERY: u64 = 90;
const OBSERVATION: u64 = 91;
const PREVIOUS: u64 = 88;
const STARTED: &str = "2026-11-27T09:41:38.920304+00:00";
const FINISHED: &str = "2026-11-27T10:32:41.871857+00:00";
const HEAD: &str = "40638110f3fb8c84c25afbb49d5dc3ae3d697c85";
const TREE: &str = "cb39ee7be9500e07728e3e7150bcc3d9943b5462";
const FINGERPRINT: &str = "sha256:d7c6e21ebf3a45c3272427797699fc3e183a24f44dbed6680ee52c99519f30aa";
const PRIOR_SHA: &str = "56fdb2d27a1b6022d7f54082f6449e8f62a7700aab81689011745f725ea72806";
const CONTROLLER_SHA: &str = "dad84548fa69106f33e390e529079f49499b76f05788fa03baa6592e977756f9";
const FAILURE_SHA: &str = "93eed4af5cf0bc3ac462a8950fd414144676ac9e06443f1aff5b9b6d25d15c6f";
const EXECUTABLE_SHA: &str = "ef265e75582e773100d769c714afa47c1a6d11d5012b15ff4f655367b3a44951";
const INTENT_SHA: &str = "ec62e58317e8ec967b8b44d2e7e13165a49a24acf8981a789f6dc1b7331e5099";
const BEFORE_SHA: &str = "608635a14aff1ca04c66f06e071f95b876d217387206d1a58230f87eda7e6507";
const IMAGE_SHA: &str = "91bded5bf0d30dc8eedf6163f81b511c97456a7e768911a3a3ad69866a92bf54";
const LINEAGE_SHA: &str = "246cfaf518d3921e1f8a98cbaf9833183126d0e5390b445376b20a36b54c66fb";
const RUNTIME_SHA: &str = "8416d26902c5695a442b7584c6938efab0d03a32efdffcb10284081e9b6f9da0";
const BINARIES_SHA: &str = "17941e549b33ae09e28ed5061b535a4d8980077ac8c130b64b23f5f5fdbf01ae";
const API_SHA: &str = "cab2627c0aafa028c21b7515a3de40e72e4eaded059ad4dfa4e99919e5a3cfb6";
const TREE_SHA: &str = "c4bcc8d8f96da845bc036ad315cea4ea60ae72f73615919e96ac00b09269dffc";
const READY_SHA: &str = "2b0b6e4a8a760e3299a1da2af7380ccb4203b9fd4a98057cd917de329eba8d8d";
const RECOVERY_STARTED: &str = "2026-11-27T12:11:51.807076+00:00";
const RECOVERY_FINISHED: &str = "2026-11-27T12:33:04.103428+00:00";
const RECOVERY_CONTROLLER_SHA: &str =
    "9b9a9f23eab6f916d6a6722c71795d55d6584fa81c5cf2617c0d0dcbfce2cef7";
const RECOVERY_FAILURE_SHA: &str =
    "b28cbbe83bb20ba28fd00a92bcabe86fee9d4f2b687f8a2cec4979f45d87b9af";
const RECOVERY_EXECUTABLE_SHA: &str =
    "2360ce0ed9c94beba100846e12e64c7264cbf0fea04cb11555351192038a2f35";
const STOP_CONTROL_SHA: &str = "2d2a28e95048262f34727edc5d05016f8d23f479b5063ddf105202132c186372";
const STOP_MEMBERS_SHA: &str = "804f2a20457bcbca5360ebe13876656ab5f9e165f1b689f2f26f6246f2757a35";
const PRODUCT_RESULT_SHA: &str = "a460bd06b5663aa0860ef1e9a0644565bc727cb3bc442a40fe39aaddc08ef26a";
const API_OPERATION: &str = "e6ba182bf44f47a9a0538e2f58c3a9af";
const WORKER_RESERVATION: &str = "adbb49a42d3c4a13ba4aecf07126c4b5";
const TEMP_NAME: &str = ".tmpAL0wgE";
const START_FILES: &[(&str, &str)] = &[
    (
        "owner.json",
        "cacf23a2e9511918e67437c059d7bd2caf95135df5f4cf6f7e8cad8d6adec49c",
    ),
    (
        "request.json",
        "0fd2140ae9882e8e6d38e9fd869f7a0959f5bb1044761104749d7ad614e0dd1e",
    ),
    (
        "candidate.json",
        "e7b5262232ae361ea8e1534bbbec34f3ae132612679fed9874b90968b3c6e5fb",
    ),
    (
        "supervisor.json",
        "02c6911205e997f28949287f8c0eb0cc3d85d64d216825e69847902416f18d2a",
    ),
    (
        "progress.json",
        "046f3199bf598bfb0f90b7c3b883152ed9464762dd636eac92695bb210cb5bbb",
    ),
    (
        "result.json",
        "1d4d779dfdf363b807f9e3110e9bfbe4923544c9a2a371c4ef7bd980c6d205d9",
    ),
];

pub(super) const STATUS: &str = "seed_source_api_only_start_closed";

pub(super) struct Original {
    pub start: Value,
    pub proof: Value,
    pub before: Value,
    pub image: Value,
}

fn applies(start: &Value) -> bool {
    start["number"] == ATTEMPT
        && start["started_at"] == STARTED
        && start["finished_at"] == FINISHED
        && start["sources"]["snapshot"]["head"] == HEAD
        && start["sources"]["worktree_fingerprint"] == FINGERPRINT
        && failed(start, START, "StageError").is_ok()
}

fn interrupted_close_applies(row: &Value) -> bool {
    row["number"] == RECOVERY
        && row["started_at"] == RECOVERY_STARTED
        && row["finished_at"] == RECOVERY_FINISHED
        && row["sources"]["snapshot"]["head"] == HEAD
        && row["sources"]["worktree_fingerprint"] == FINGERPRINT
        && failed(row, RECOVER, "StageError").is_ok()
}

pub(super) fn observe_only(number: u64) -> bool {
    matches!(number, OBSERVATION | attempts::OBSERVATION_RETRY)
}

fn runtime_path(run: &Path) -> PathBuf {
    run.join("g0089").join("runtime")
}

pub(super) fn load(
    backend: &Path,
    run: &Path,
    prefix: &[Value],
    number: u64,
    request: &Value,
    archive: &Value,
) -> Result<Original> {
    let (prior, start, failures) = adjacent(prefix, number, archive)?;
    if archive["receipt"]["request"] != *request
        || common::bound_file(backend, &prior["result"], "第 88 次原封存")?
            != run.join("results/0088.json")
        || common::read_bound(backend, &prior["result"], "第 88 次原封存")? != archive["receipt"]
    {
        return Err("原 API 收口没有继承第 88 次封存及同一请求".into());
    }
    audited(backend, &start["sources"], TREE)?;
    let (controller, owner) = read_controller(run, start)?;
    if controller["sha256"] != CONTROLLER_SHA {
        return Err("第 89 次原控制器摘要不同".into());
    }
    let failure = bound(backend, &run.join("failure-0089.json"), FAILURE_SHA)?;
    if common::read_bound(backend, &failure, "第 89 次原失败")?
        != json!({"format_version":2,"kind":"devex-stage-failure","attempt":ATTEMPT,
            "stage":"seed-runtime","mode":START,"operation_id":"clone.seed-runtime.source-generation-start",
            "error_type":"StageError","controller":controller})
    {
        return Err("第 89 次原失败未绑定同一失败控制器".into());
    }
    let executable_path = Path::new(document::text(
        &owner["identity"]["executable"],
        "第 89 次冻结控制器",
    )?);
    validate_external_existing_file(executable_path)?;
    let executable = common::binding(executable_path)?;
    if executable["sha256"] != EXECUTABLE_SHA || executable["bytes"] != 75_639_296 {
        return Err("第 89 次原冻结控制器字节不同".into());
    }
    common::require_recorded_stopped(&owner["identity"])?;
    let output = run.join("g0089");
    let runtime = runtime_path(run);
    let fixed = OriginalFiles::read(backend, run, &output, request, archive)?;
    let api = startup(backend, &runtime)?;
    let image = original_image(backend, &runtime, request, &fixed.before, archive)?;
    runtime_phase(backend, &runtime)?;
    if read_controller(run, start)? != (controller.clone(), owner.clone())
        || startup(backend, &runtime)? != api
    {
        return Err("第 89 次控制器或 API 原始收据在前像复核期间变化".into());
    }
    common::require_recorded_stopped(&owner["identity"])?;
    common::bound_file(backend, &failure, "第 89 次原失败")?;
    fixed.recheck(backend)?;
    let mut proof = json!({
        "attempt":digest::plan_hash(start)?,"prior":prior["result"],"failure":failure,
        "controller":controller,"executable":executable,"source":start["sources"],"head":HEAD,"tree":TREE,
        "external_request":request,"request":fixed.request,"intent":fixed.intent,
        "before":fixed.before,"lineage":fixed.lineage,"api":api
    });
    if let Some(row) = failures.first() {
        proof["interrupted_close"] = read_interrupted_close(backend, run, row)?;
    }
    if let Some(row) = failures.get(1) {
        proof["failed_observation"] = attempts::read_failed_observation(backend, run, row)?;
        missing(backend, &run.join("g0092"))?;
    }
    Ok(Original {
        start: start.clone(),
        proof,
        before: fixed.before,
        image,
    })
}

fn read_interrupted_close(backend: &Path, run: &Path, row: &Value) -> Result<Value> {
    for path in ["results/0090.json", "seed-runtime/attempt-0090", "g0090"] {
        missing(backend, &run.join(path))?;
    }
    // 相邻历史已确认其完整源码值等于此前经 audited 核对的第 89 次。
    let (controller, owner) = read_controller(run, row)?;
    if controller["sha256"] != RECOVERY_CONTROLLER_SHA {
        return Err("第 90 次原控制器摘要不同".into());
    }
    let failure = bound(
        backend,
        &run.join("failure-0090.json"),
        RECOVERY_FAILURE_SHA,
    )?;
    if common::read_bound(backend, &failure, "第 90 次原失败")?
        != json!({"format_version":2,"kind":"devex-stage-failure","attempt":RECOVERY,
            "stage":"seed-runtime","mode":RECOVER,"operation_id":"clone.seed-runtime.source-generation-recover",
            "error_type":"StageError","controller":controller})
    {
        return Err("第 90 次原失败未绑定同一失败控制器".into());
    }
    let executable_path = Path::new(document::text(
        &owner["identity"]["executable"],
        "第 90 次原冻结控制器",
    )?);
    validate_external_existing_file(executable_path)?;
    let executable = common::binding(executable_path)?;
    if executable["sha256"] != RECOVERY_EXECUTABLE_SHA || executable["bytes"] != 75_970_560 {
        return Err("第 90 次原冻结控制器字节不同".into());
    }
    common::require_recorded_stopped(&owner["identity"])?;
    let stop = verify_stop(backend, run)?;
    let result = interrupted_stop_result(backend, run, &stop)?;
    if read_controller(run, row)? != (controller.clone(), owner.clone())
        || common::binding(executable_path)? != executable
    {
        return Err("第 90 次原冻结控制器在停止证据复核期间变化".into());
    }
    common::require_recorded_stopped(&owner["identity"])?;
    common::bound_file(backend, &controller, "第 90 次原控制器")?;
    common::bound_file(backend, &failure, "第 90 次原失败")?;
    for path in ["results/0090.json", "seed-runtime/attempt-0090", "g0090"] {
        missing(backend, &run.join(path))?;
    }
    Ok(
        json!({"attempt":digest::plan_hash(row)?,"controller":controller,
        "executable":executable,"failure":failure,"api_stop":stop,"product_result":result}),
    )
}

fn interrupted_stop_result(backend: &Path, run: &Path, stop: &Value) -> Result<Value> {
    if stop["control"]["sha256"] != STOP_CONTROL_SHA
        || stop["members"]["sha256"] != STOP_MEMBERS_SHA
    {
        return Err("第 90 次原停止命令或完整成员收据摘要不同".into());
    }
    let control = common::read_bound(backend, &stop["control"], "第 90 次原 API 停止命令")?;
    let tree = common::read_bound(backend, &stop["tree"], "第 89 次原 API 树")?;
    let result = bound(
        backend,
        &runtime_path(run).join(format!("api-tree-{API_OPERATION}-result.json")),
        PRODUCT_RESULT_SHA,
    )?;
    let value = common::read_bound(backend, &result, "第 90 次原 API 产品退出结果")?;
    validate_interrupted_stop(&tree, &control, &value)?;
    for binding in [&stop["tree"], &stop["control"], &stop["members"], &result] {
        common::bound_file(backend, binding, "第 90 次原 API 结束证据")?;
    }
    Ok(result)
}

fn validate_interrupted_stop(tree: &Value, control: &Value, result: &Value) -> Result<()> {
    let start = timestamp_ns(RECOVERY_STARTED)?;
    let finish = timestamp_ns(RECOVERY_FINISHED)?;
    if !control["requested_at_ns"]
        .as_u64()
        .is_some_and(|requested| (start..finish).contains(&requested))
    {
        return Err("原 API 停止命令未在第 90 次控制器持锁期间发布".into());
    }
    // Windows 正常控制请求由原监督器终止本 Job 的产品进程，原结果如实记录 forced。
    if *result
        != json!({"format_version":1,"kind":"full-stack-process-tree-result","operation_id":tree["operation_id"],
            "process":tree["process"],"exit_code":1,"termination":"forced"})
    {
        return Err("第 90 次原 API 产品退出结果不属于该登记进程".into());
    }
    Ok(())
}

struct OriginalFiles {
    request: Value,
    intent: Value,
    before: Value,
    lineage: Value,
}

impl OriginalFiles {
    fn read(
        backend: &Path,
        run: &Path,
        output: &Path,
        request: &Value,
        archive: &Value,
    ) -> Result<Self> {
        missing(backend, &run.join("results/0089.json"))?;
        missing(backend, &run.join("seed-runtime/attempt-0089"))?;
        exact_directory(
            backend,
            output,
            &["intent.json", "request.json", "dataset-lineage.json"],
            &["before", "runtime", "runtime-configuration"],
        )?;
        let configuration = output.join("runtime-configuration");
        exact_directory(backend, &configuration, &[], &["config", "worker-config"])?;
        for role in ["config", "worker-config"] {
            exact_directory(
                backend,
                &configuration.join(role),
                &["app.toml", "app.test.toml"],
                &[],
            )?;
        }
        let internal = partial::verify_request(backend, run, request, output)?;
        let intent = bound(backend, &output.join("intent.json"), INTENT_SHA)?;
        let start = common::read_bound(backend, &intent, "第 89 次启动意图")?;
        let runtime = output.join("runtime");
        partial::verify_intent(&start, &internal, &runtime)?;
        if start["operations"] != operations() {
            return Err("第 89 次两角色预留与审计不一致".into());
        }
        let before = bound(backend, &output.join("before/image.json"), BEFORE_SHA)?;
        let lineage = bound(backend, &output.join("dataset-lineage.json"), LINEAGE_SHA)?;
        let value = common::read_bound(backend, &lineage, "第 89 次原数据集血缘")?;
        if value["format_version"] != 1
            || value["kind"] != "restore-source-derived-dataset-lineage"
            || value["status"] != "derived_dataset_verified"
            || value["source_registration"] != archive["receipt"]["source_registration"]
            || value["current_image"] != before
            || value["restore_qualified"] != false
        {
            return Err("第 89 次原血缘未绑定同一前像和来源登记".into());
        }
        let generation = common::read_bound(backend, request, "第 89 次原显式请求")?;
        let execution = Path::new(document::text(
            &generation["execution_backend"],
            "第 89 次执行根",
        )?);
        fixture_control::verify_full_stack_runtime(execution, &runtime)?;
        Ok(Self {
            request: internal,
            intent,
            before,
            lineage,
        })
    }

    fn recheck(&self, backend: &Path) -> Result<()> {
        for binding in [&self.request, &self.intent, &self.before, &self.lineage] {
            common::bound_file(backend, binding, "第 89 次原证据")?;
        }
        Ok(())
    }
}

fn original_image(
    backend: &Path,
    runtime: &Path,
    request: &Value,
    before: &Value,
    archive: &Value,
) -> Result<Value> {
    let generation = common::read_bound(backend, request, "第 89 次原生成请求")?;
    let registration = &generation["source_registration"];
    let outer = common::read_bound(backend, registration, "第 89 次原来源登记结果")?;
    if generation["format_version"] != 2
        || outer["status"] != "seed_source_registered"
        || registration != &archive["receipt"]["source_registration"]
    {
        return Err("第 89 次原请求与第 88 次封存的来源范围不同".into());
    }
    let previous = common::read_bound(backend, &outer["source_request"], "原已登记来源请求")?;
    let mut selected = previous["source"].clone();
    document::object(&selected, "第 89 次原物理来源")?;
    selected["runtime_dir"] = json!(runtime);
    selected["s3"]["configuration"] = generation["configuration"].clone();
    let value = images::verify(backend, before, &selected, &previous, registration)?;
    if value["image_sha256"] != IMAGE_SHA || value["image"] != archive["image"] {
        return Err("第 89 次完整前像与第 88 次封存逻辑像不同".into());
    }
    Ok(value["image"].clone())
}

fn operations() -> Value {
    json!({"api":API_OPERATION,"worker":WORKER_RESERVATION})
}

fn bound(backend: &Path, path: &Path, expected: &str) -> Result<Value> {
    let binding = common::binding(path)?;
    common::bound_file(backend, &binding, "第 89 次固定原文件")?;
    if binding["sha256"] != expected {
        return Err("第 89 次固定原文件字节已变化".into());
    }
    Ok(binding)
}

fn startup(backend: &Path, runtime: &Path) -> Result<Value> {
    let root = runtime.join("api-control-receipts");
    exact_directory(backend, &root, &[], &[API_OPERATION])?;
    let archive = root.join(API_OPERATION);
    let names = START_FILES
        .iter()
        .map(|(name, _)| *name)
        .collect::<Vec<_>>();
    exact_directory(backend, &archive, &names, &[])?;
    let mut control = serde_json::Map::new();
    for (name, sha) in START_FILES {
        control.insert(
            (*name).to_owned(),
            bound(backend, &archive.join(name), sha)?,
        );
    }
    let tree = bound(backend, &runtime.join("api-tree.json"), TREE_SHA)?;
    let role = common::read_bound(backend, &tree, "第 89 次原 API 树")?;
    let process = bound(backend, &runtime.join("api.json"), API_SHA)?;
    let ready = bound(
        backend,
        &runtime.join(format!("api-members-{API_OPERATION}-ready.json")),
        READY_SHA,
    )?;
    let start = common::read_bound(backend, &control["result.json"], "第 89 次原 API 启动结果")?;
    if role["role"] != "api"
        || role["operation_id"] != API_OPERATION
        || role["runtime_directory"] != json!(runtime)
        || start["operation"] != "start"
        || start["outcome"] != "succeeded"
        || start["state"] != "running"
        || start["identity"] != role["process"]
    {
        return Err("第 89 次原 API 归档没有绑定已就绪的同一产品监督树".into());
    }
    let guard = common::common_file(
        backend,
        &runtime.join("api-control.guard"),
        "第 89 次原 API 控制守卫",
    )?;
    if fs::read(guard)? != [0] {
        return Err("第 89 次原 API 互斥文件内容不同".into());
    }
    Ok(json!({
        "runtime":bound(backend, &runtime.join("runtime.json"), RUNTIME_SHA)?,
        "binaries":bound(backend, &runtime.join("binaries.json"), BINARIES_SHA)?,
        "tree":tree,"process":process,"ready":ready,"control":control
    }))
}

fn runtime_phase(backend: &Path, runtime: &Path) -> Result<()> {
    let log = format!("api-{API_OPERATION}.log");
    let ready = format!("api-members-{API_OPERATION}-ready.json");
    let mut files = vec![
        "binaries.json",
        "runtime.json",
        "api-control.guard",
        "api.json",
        "api-tree.json",
        log.as_str(),
        ready.as_str(),
    ];
    let temp = runtime.join(TEMP_NAME);
    let control = format!("api-tree-{API_OPERATION}-control.json");
    let members = format!("api-members-{API_OPERATION}-stopped.json");
    let result = format!("api-tree-{API_OPERATION}-result.json");
    match fs::symlink_metadata(&temp) {
        Ok(metadata) if !digest::linked(&metadata) && pending_input(&metadata) => {
            files.push(TEMP_NAME)
        }
        Ok(_) => return Err("第 89 次已审计的 API 启动暂存文件身份或类型变化".into()),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            files.extend([control.as_str(), members.as_str(), result.as_str()]);
            roles::directory(runtime, &operations())?;
        }
        Err(err) => return Err(err.into()),
    }
    exact_directory(backend, runtime, &files, &["api-control-receipts"])?;
    Ok(())
}

#[cfg(windows)]
fn pending_input(metadata: &fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    const FILE_ATTRIBUTE_TEMPORARY: u32 = 0x100;
    metadata.is_file()
        && metadata.len() == 508
        && metadata.file_attributes() & FILE_ATTRIBUTE_TEMPORARY != 0
}

#[cfg(not(windows))]
fn pending_input(_: &fs::Metadata) -> bool {
    false
}

pub(super) fn verify_stop(backend: &Path, run: &Path) -> Result<Value> {
    let runtime = runtime_path(run);
    missing(backend, &runtime.join(TEMP_NAME))?;
    runtime_phase(backend, &runtime)?;
    let tree = bound(backend, &runtime.join("api-tree.json"), TREE_SHA)?;
    let control = common::binding(&runtime.join(format!("api-tree-{API_OPERATION}-control.json")))?;
    let members =
        common::binding(&runtime.join(format!("api-members-{API_OPERATION}-stopped.json")))?;
    let stop = common::read_bound(backend, &control, "原 API 正常停止控制")?;
    let proof = common::read_bound(backend, &members, "原 API 完整成员停止证明")?;
    let role = common::read_bound(backend, &tree, "原 API 监督树")?;
    validate_stop(&role, &stop, &proof)?;
    for member in document::array(&proof["members"], "原 API 完整停止成员")? {
        common::require_recorded_stopped(member)?;
    }
    common::require_recorded_stopped(&role["monitor"])?;
    common::bound_file(backend, &control, "原 API 正常停止控制")?;
    common::bound_file(backend, &members, "原 API 完整成员停止证明")?;
    common::bound_file(backend, &tree, "原 API 监督树")?;
    Ok(json!({"tree":tree,"control":control,"members":members}))
}

fn validate_stop(tree: &Value, control: &Value, members: &Value) -> Result<()> {
    document::exact(
        control,
        &[
            "format_version",
            "kind",
            "operation_id",
            "mode",
            "requested_at_ns",
        ],
        "原 API 正常停止控制",
    )?;
    let finished = timestamp_ns(FINISHED)?;
    if control["format_version"] != 1
        || control["kind"] != "full-stack-process-tree-control"
        || control["operation_id"] != API_OPERATION
        || control["operation_id"] != tree["operation_id"]
        || control["mode"] != "normal"
        || !control["requested_at_ns"]
            .as_u64()
            .is_some_and(|n| n > finished)
    {
        return Err("第 89 次 API 停止命令不属于同一原操作或并非正常停止".into());
    }
    readonly::check_restore_completion(tree, members)?;
    let rows = document::array(&members["members"], "原 API 完整停止成员")?;
    let mut pids = BTreeSet::new();
    if !rows.contains(&tree["process"])
        || rows.contains(&tree["monitor"])
        || !rows.iter().all(|row| pids.insert(row["pid"].as_u64()))
    {
        return Err("第 89 次 API 停止证明缺少原产品、混入外部监督器或含重复成员".into());
    }
    Ok(())
}

fn timestamp_ns(timestamp: &str) -> Result<u64> {
    let (seconds, nanos) = crate::utc_timestamp::rfc3339_order_key(timestamp)?;
    u64::try_from(seconds)?
        .checked_mul(1_000_000_000)
        .and_then(|seconds| seconds.checked_add(u64::from(nanos)))
        .ok_or_else(|| "原历史时间超出控制协议范围".into())
}

#[cfg(test)]
#[path = "../../../../../../../tests/unit/recovery/source/runtime/history/api_only.rs"]
mod tests;
