//! 只从已签收的独立后继环境构造候选请求。请求绑定首代服务，不代替实时准入。
use super::{
    RequestFields, Service, configuration_digest, database_bindings, digest, document,
    portable_path, publish, query, request, request_review,
};
use crate::{
    Result,
    cli::{FixtureRequestFile, FixtureSuccessorRequest},
    local_test_path::{LocalTestPathKind, validate_local_test_path},
    recovery::{
        clone::native::{
            cache::binding::source::relationship,
            input,
            resources::common,
            target_verify::{guard::Inputs, input::request_configuration},
        },
        fixture_control::{environment::prepare::runtime, path_text_canonical},
        inputs::document as receipt,
    },
};
use serde_json::{Value, json};
use std::{fs, path::Path};

fn descriptor(file: &FixtureRequestFile) -> Value {
    json!({"path":file.path,"bytes":file.bytes,"sha256":file.sha256})
}

pub(super) fn run(root: &Path, options: &FixtureSuccessorRequest) -> Result<Value> {
    let backend = portable_path(&fs::canonicalize(root)?);
    input::name(&options.id)?;
    let relation = descriptor(&options.relationship);
    let runtime = descriptor(&options.runtime);
    let directory =
        validate_local_test_path(&options.output, &backend, LocalTestPathKind::NewDirectory)?;
    let directory = directory.components().collect::<std::path::PathBuf>();
    let parent = directory.parent().ok_or("请求目录缺少父目录")?;
    if Some(parent) != options.relationship.path.parent() || !safe_name(&options.output) {
        return Err("后继请求仅允许关系文件同级的新目录".into());
    }
    path_text_canonical(parent, "关系文件目录")?;
    for file in [&options.relationship, &options.runtime] {
        let path = validate_local_test_path(&file.path, &backend, LocalTestPathKind::ExistingFile)?;
        if file.bytes == 0
            || file.bytes > receipt::MAX_JSON_BYTES
            || fs::symlink_metadata(path)?.len() != file.bytes
        {
            return Err("后继请求输入长度不符或超限".into());
        }
    }
    let originals = Inputs::open([
        options.relationship.path.clone(),
        options.runtime.path.clone(),
    ])?;
    let parent_guard = Inputs::directory(parent)?;
    let output = directory.join("request.json");
    let mut owned: Option<Inputs> = None;
    let mut initial: Option<Verified> = None;
    let result = publish(&output, || {
        if let Some(prior) = &initial {
            let guard = owned.as_ref().ok_or("后继请求目录未登记")?;
            parent_guard.check()?;
            originals.check()?;
            guard.check()?;
            #[cfg(unix)]
            secure_file(&output)?;
            let summary = readback(&backend, &output, prior.request())?;
            let received = read_unsealed(&backend, &summary["request"])?;
            guard.check()?;
            if !prior.agrees(&received) {
                return Err("后继请求重建时原件或目录身份变化".into());
            }
            return Ok(received.request);
        }
        let material = reconstruct(&backend, &directory, &relation, &runtime, &options.id, true)?;
        parent_guard.check()?;
        originals.check()?;
        fs::create_dir(&directory)?;
        owned = Some(Inputs::directory(&directory)?);
        protect(&backend, &directory)?;
        owned.as_ref().ok_or("后继请求目录未登记")?.check()?;
        private_directory(&directory)?;
        let request = material.request().clone();
        initial = Some(material);
        Ok(request)
    })
    .and_then(|expected| {
        let held = Inputs::open([output.clone()])?;
        let result = readback(&backend, &output, &expected)?;
        held.check()?;
        originals.check()?;
        parent_guard.check()?;
        owned.as_ref().ok_or("后继请求目录未登记")?.check()?;
        // 成功标记是最后一次发布，之前任何中断只能留下不可采用的请求。
        document::publish_new(
            &directory.join("published.json"),
            &seal(&result["request"]),
            "后继请求签收",
        )?;
        Ok(result)
    });
    if result.is_err()
        && let Some(guard) = owned
    {
        parent_guard.check()?;
        guard.check()?;
        private_directory(&directory)?;
        document::write_new(
            &directory.join("failed.json"),
            &json!({"status":"failed","remote_writes":0}),
        )?;
    }
    result
}

/// 只向恢复层借出从签收文件重建的值，不能从调用方 JSON 构造准入。
pub(in crate::recovery) struct Verified {
    request: Value,
    relation: Value,
    environment: Value,
    temporary: Value,
    service_run: std::path::PathBuf,
}

impl Verified {
    pub(in crate::recovery) fn request(&self) -> &Value {
        &self.request
    }
    pub(in crate::recovery) fn relation(&self) -> &Value {
        &self.relation
    }
    pub(in crate::recovery) fn environment(&self) -> &Value {
        &self.environment
    }
    pub(in crate::recovery) fn temporary(&self) -> &Value {
        &self.temporary
    }
    pub(in crate::recovery) fn service_run(&self) -> &Path {
        &self.service_run
    }

    fn agrees(&self, other: &Self) -> bool {
        self.request() == other.request()
            && self.relation() == other.relation()
            && self.environment() == other.environment()
            && self.temporary() == other.temporary()
            && self.service_run() == other.service_run()
    }
}

/// 首验使用签发结果中的完整文件绑定。后续只能传入原登记绑定。
pub(in crate::recovery) fn read(
    backend: &Path,
    request_binding: &Value,
    first: bool,
) -> Result<Verified> {
    let path = bound_path(backend, request_binding, "后继请求")?;
    let directory = path.parent().ok_or("请求缺少父目录")?;
    let parent = Inputs::directory(directory)?;
    check_members(&path, true)?;
    let marker = directory.join("published.json");
    validate_local_test_path(&marker, backend, LocalTestPathKind::ExistingFile)?;
    let held = Inputs::open([path.clone(), marker])?;
    check_seal(backend, &path, request_binding)?;
    let verified = rebuild_request(backend, request_binding, first, directory)?;
    check_seal(backend, &path, request_binding)?;
    held.check()?;
    parent.check()?;
    Ok(verified)
}

// 只有签发器可以在最终签收前回读，且首次临时目录必须为空。
fn read_unsealed(backend: &Path, request_binding: &Value) -> Result<Verified> {
    let path = bound_path(backend, request_binding, "待签发后继请求")?;
    let directory = path.parent().ok_or("请求缺少父目录")?;
    let parent = Inputs::directory(directory)?;
    let held = Inputs::open([path.clone()])?;
    check_members(&path, false)?;
    let verified = rebuild_request(backend, request_binding, true, directory)?;
    check_members(&path, false)?;
    held.check()?;
    parent.check()?;
    Ok(verified)
}

fn rebuild_request(
    backend: &Path,
    request_binding: &Value,
    first: bool,
    directory: &Path,
) -> Result<Verified> {
    let (_, written) = receipt::bound_file(backend, request_binding, "后继请求")?;
    let request = &written.value;
    let id = validate_envelope(request)?;
    if written.raw != receipt::canonical_bytes(request)? {
        return Err("后继请求不是签发时的规范字节".into());
    }
    let verified = reconstruct(
        backend,
        directory,
        &request["candidate_relationship"],
        &request["successor_runtime"],
        id,
        first,
    )?;
    if verified.request() != request {
        return Err("后继请求与实际原件重建结果不符".into());
    }
    Ok(verified)
}

fn validate_envelope(request: &Value) -> Result<&str> {
    let mut keys = request::fields(request);
    keys.push("successor_runtime");
    document::exact(request, &keys, "后继专用请求")?;
    if request["format_version"].as_u64() != Some(2)
        || request["kind"] != "devex-clone-fresh-target-successor"
        || request["side"] != "candidate"
        || !request["execution_backend"].is_object()
        || !request["candidate_relationship"].is_object()
        || !request["successor_runtime"].is_object()
    {
        return Err("必须使用候选侧专用的第二版后继请求".into());
    }
    input::name(document::text(&request["id"], "请求 ID")?)
}

fn bound_path(backend: &Path, descriptor: &Value, label: &str) -> Result<std::path::PathBuf> {
    let file = receipt::binding_shape(descriptor, label)?;
    let path = validate_local_test_path(&file.path, backend, LocalTestPathKind::ExistingFile)?;
    let meta = fs::symlink_metadata(&path)?;
    if file.bytes > receipt::MAX_JSON_BYTES
        || file.bytes != meta.len()
        || common::link_count_for(&path, &meta)? != 1
        || path
            .components()
            .collect::<std::path::PathBuf>()
            .as_os_str()
            != path.as_os_str()
        || path_text_canonical(&path, label)?
            != descriptor["path"].as_str().ok_or("文件绑定路径无效")?
    {
        return Err("请求或其依赖不是规范的单链接受管文件".into());
    }
    Ok(path)
}

fn reconstruct(
    backend: &Path,
    directory: &Path,
    relation_binding: &Value,
    runtime_binding: &Value,
    id: &str,
    first: bool,
) -> Result<Verified> {
    let original = bound_path(backend, relation_binding, "候选关系")?;
    let file = bound_path(backend, runtime_binding, "运行环境收据")?;
    let runtime_dir = file.parent().ok_or("运行环境目录缺失")?;
    if !safe_name(directory)
        || directory.parent() != original.parent()
        || runtime_dir.parent() != original.parent()
        || relationship::paths_overlap(&directory.to_string_lossy(), &runtime_dir.to_string_lossy())
    {
        return Err("后继请求、运行环境和候选关系必须位于独立同级位置".into());
    }
    let tmp = runtime_dir.join("tmp");
    let temporary_guard = Inputs::directory(&tmp)?;
    let env_file = runtime_dir.join("environment.json");
    validate_local_test_path(&env_file, backend, LocalTestPathKind::ExistingFile)?;
    if fs::symlink_metadata(&env_file)?.len() > receipt::MAX_JSON_BYTES {
        return Err("后继运行环境文件超限".into());
    }
    let files = Inputs::open([original, file, env_file])?;
    let (relation, environment, temporary) =
        runtime::read(backend, runtime_binding, relation_binding, first)?;
    disjoint(&relation, directory)?;
    let (request, service_run) = build(
        backend,
        &relation,
        &environment,
        relation_binding,
        runtime_binding,
        id,
    )?;
    if common::directory_identity(backend, &temporary)? != tmp
        || (first && fs::read_dir(&tmp)?.next().transpose()?.is_some())
    {
        return Err("后继请求的临时目录身份或首次空目录条件变化".into());
    }
    temporary_guard.check()?;
    files.check()?;
    Ok(Verified {
        request,
        relation,
        environment,
        temporary,
        service_run,
    })
}

pub(in crate::recovery) fn safe_name(directory: &Path) -> bool {
    let Some(name) = directory.file_name().and_then(|s| s.to_str()) else {
        return false;
    };
    !name.ends_with('.')
        && name
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_' | b'.'))
        && directory
            .components()
            .collect::<std::path::PathBuf>()
            .to_string_lossy()
            .replace('\\', "/")
            == directory.to_string_lossy().replace('\\', "/")
}

pub(in crate::recovery) fn disjoint(relation: &Value, output: &Path) -> Result<()> {
    for side in ["seed", "previous_candidate", "measurement", "candidate"] {
        let paths = document::array(
            &relation["collision_projection"][side]["paths"],
            "后继保护路径",
        )?;
        if paths.is_empty() {
            return Err("后继保护路径为空".into());
        }
        for item in paths {
            if relationship::paths_overlap(
                document::text(&item["identity"], "保护路径")?,
                &output.to_string_lossy(),
            ) {
                return Err("后继请求输出与保护资源重叠".into());
            }
        }
    }
    Ok(())
}

pub(in crate::recovery) fn protect(backend: &Path, directory: &Path) -> Result<()> {
    validate_local_test_path(directory, backend, LocalTestPathKind::ExistingDirectory)?;
    path_text_canonical(directory, "后继请求目录")?;
    #[cfg(windows)]
    crate::windows_acl::secure_directory(directory)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(directory, fs::Permissions::from_mode(0o700))?;
    }
    if fs::read_dir(directory)?.next().transpose()?.is_some() {
        return Err("独占请求目录出现额外成员".into());
    }
    Ok(())
}

pub(in crate::recovery) fn private_directory(directory: &Path) -> Result<()> {
    #[cfg(windows)]
    crate::windows_acl::read(directory)?.verify_mysql(true)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if fs::symlink_metadata(directory)?.permissions().mode() & 0o7777 != 0o700 {
            return Err("后继请求目录不属于私有权限范围".into());
        }
    }
    Ok(())
}

#[cfg(unix)]
fn secure_file(output: &Path) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let held = Inputs::open([output.to_owned()])?;
    if common::link_count_for(output, &fs::symlink_metadata(output)?)? != 1 {
        return Err("后继请求不允许额外链接".into());
    }
    fs::set_permissions(output, fs::Permissions::from_mode(0o600))?;
    held.check()
}

fn seal(binding: &Value) -> Value {
    json!({"format_version":1,"kind":"fresh-successor-request-published",
        "request":{"path":binding["path"],"bytes":binding["bytes"],"sha256":binding["sha256"]},
        "remote_writes":0})
}

fn check_seal(backend: &Path, output: &Path, binding: &Value) -> Result<()> {
    check_members(output, true)?;
    let marker = output.with_file_name("published.json");
    private_file(&marker)?;
    let actual = receipt::read(&marker, backend, "后继请求签收")?;
    if actual.raw != receipt::canonical_bytes(&seal(binding))? {
        return Err("后继请求签收与路径、长度或摘要不符".into());
    }
    Ok(())
}

fn check_members(output: &Path, published: bool) -> Result<()> {
    if output.file_name() != Some(std::ffi::OsStr::new("request.json")) {
        return Err("后继请求必须是签收目录内的 request.json".into());
    }
    let directory = output.parent().ok_or("后继请求缺少父目录")?;
    private_directory(directory)?;
    let mut members = fs::read_dir(directory)?
        .map(|e| e.map(|entry| entry.file_name()))
        .collect::<std::io::Result<Vec<_>>>()?;
    members.sort_unstable();
    if members.iter().any(|name| name == "failed.json") {
        return Err("后继请求已登记失败，禁止采用".into());
    }
    let expected: &[&str] = if published {
        &["published.json", "request.json"]
    } else {
        &["request.json"]
    };
    if members
        .iter()
        .map(|name| name.to_str())
        .ne(expected.iter().copied().map(Some))
    {
        return Err("请求目录缺少签收或出现额外成员，保留现场".into());
    }
    private_file(output)
}

fn private_file(output: &Path) -> Result<()> {
    let meta = fs::symlink_metadata(output)?;
    if !meta.is_file() || digest::linked(&meta) || common::link_count_for(output, &meta)? != 1 {
        return Err("后继请求与签收必须是单链接普通文件".into());
    }
    #[cfg(windows)]
    crate::windows_acl::read(output)?.verify_mysql(false)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if fs::symlink_metadata(output)?.permissions().mode() & 0o7777 != 0o600 {
            return Err("后继请求文件权限不符".into());
        }
    }
    Ok(())
}

fn readback(backend: &Path, output: &Path, expected: &Value) -> Result<Value> {
    check_members(output, false)?;
    let written = receipt::read(output, backend, "后继请求")?;
    if written.raw != receipt::canonical_bytes(expected)? {
        return Err("后继请求回读字节不一致".into());
    }
    Ok(json!({"status":"requested","request":receipt::binding(&written),"remote_writes":0}))
}

fn build(
    backend: &Path,
    relation: &Value,
    environment: &Value,
    relation_binding: &Value,
    runtime_binding: &Value,
    id: &str,
) -> Result<(Value, std::path::PathBuf)> {
    let config = common::read_bound(
        backend,
        &relation["candidate_environment"],
        "后继私有配置收据",
    )?;
    let review = common::read_bound(backend, &config["review"], "后继审阅")?;
    validate_scope(&review, &config, relation)?;
    let selected = &review["scopes"]["candidate"];
    let execution = Path::new(document::text(&selected["backend_dir"], "候选执行根")?);
    let configuration = Path::new(document::text(&config["config_dir"], "候选配置目录")?);
    let hash = configuration_digest(configuration)?;
    if config["configuration_sha256"] != hash {
        return Err("后继配置摘要不同".into());
    }
    let settings = serde_json::to_value(
        crate::rate_limit::load_app_table(execution, Some(configuration), "test")
            .map_err(|_| "后继请求不能读取测试配置")?,
    )?;
    let databases = database_bindings(backend, selected)?;
    let service = original_service(backend, relation)?;
    let fields = RequestFields {
        review: &review,
        review_binding: &relation["review"],
        sources: &config,
        execution,
        configuration,
        configuration_sha256: &hash,
        databases: &databases,
        settings: &settings,
    };
    let value = fields.render(
        id,
        "candidate",
        &service.storage,
        Some((relation_binding, runtime_binding)),
    )?;
    request::target(backend, &value["target"], selected)?;
    request::reset(&value, selected)?;
    request::tools(&value["tools"], &review)?;
    let (execution_backend, observed) = request::execution_backend(
        backend,
        value.get("execution_backend"),
        &request::SystemSourceObserver,
    )?;
    if execution_backend != execution {
        return Err("后继执行树与审阅不同".into());
    }
    let binding = request::Binding {
        selected: selected.clone(),
        execution_backend,
        execution: observed,
    };
    let env = common::environment(backend, environment)?;
    request_configuration::validate(backend, &value, &binding, &env)?;
    service.guard(backend)?;
    if common::read_bound(backend, &relation["candidate_environment"], "后继配置")? != config
        || common::read_bound(backend, &config["review"], "后继审阅")? != review
        || configuration_digest(configuration)? != hash
    {
        return Err("构造后继请求期间审阅或私有配置变化".into());
    }
    let run = std::path::PathBuf::from(document::text(&service.context["run"], "首代服务账本")?);
    Ok((value, run))
}

fn validate_scope(review: &Value, config: &Value, relation: &Value) -> Result<()> {
    let mut binding = config["review"].clone();
    binding["canonical_sha256"] = json!(digest::plan_hash(review)?);
    let scope = &review["scopes"]["candidate"]["scope_id"];
    if review["format_version"] != 2
        || review["ready_for_execution"] != false
        || !review["successor"].is_object()
        || config["ready_for_execution"] != false
        || config["side"] != "candidate"
        || config["app_env"] != "test"
        || config["execution_source"] != review["execution_source"]
        || binding != relation["review"]
        || scope != &config["scope_id"]
        || scope != &relation["target"]["scope_id"]
    {
        return Err("后继请求须绑定同一候选审阅、原来源和新范围".into());
    }
    Ok(())
}

fn original_service(backend: &Path, relation: &Value) -> Result<Service> {
    let binding = &relation["original_review"];
    let original = request_review::read(backend, binding)?;
    if request_review::Kind::read(&original)? != request_review::Kind::CandidateRecovery {
        return Err("后继请求未绑定首代候选审阅".into());
    }
    let run = query::dispatch(backend, "service-run", &json!({"review":original}))?;
    let run = common::local_directory(
        backend,
        Path::new(document::text(&run, "首代服务账本")?),
        "首代服务账本",
    )?;
    let service = Service::load(
        backend,
        &run,
        Path::new(document::text(&binding["path"], "首代审阅路径")?),
    )?;
    let source = &relation["source_export"];
    let published = common::read_bound(backend, &source["result"], "原导出")?;
    let intent = common::read_bound(backend, &published["intent"], "原导出意图")?;
    if service.context["history"]["active_generation"]["kind"] != "initial"
        || published["source_generation"] != source["source_generation"]
        || intent["snapshot"]["stop"] != source["source_generation"]
    {
        return Err("后继请求必须重建原首代服务和同一正式停止代次".into());
    }
    require_storage(&service.storage, &intent["snapshot"]["storage"])?;
    Ok(service)
}

fn require_storage(storage: &Value, snapshot: &Value) -> Result<()> {
    let original = &snapshot["rustfs"];
    if !original["identity"].is_object()
        || !snapshot["redis"].is_object()
        || !original["sha256"].is_string()
        || !original["process_receipt"].is_object()
        || !original["launch_receipt"].is_object()
    {
        return Err("原导出存储前像缺少必要身份".into());
    }
    let rustfs = json!({"identity":original["identity"],"sha256":original["sha256"],
        "process_receipt":original["process_receipt"],"launch_receipt":original["launch_receipt"]});
    if storage["rustfs"] != rustfs || storage["redis"] != snapshot["redis"] {
        return Err("后继请求首代存储与原导出前像不一致".into());
    }
    Ok(())
}

#[cfg(test)]
#[path = "../../../tests/unit/recovery/fixture_control/request_successor.rs"]
mod tests;
