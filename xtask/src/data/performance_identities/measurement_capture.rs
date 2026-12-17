//! 独立测量配额只采集前像。封口链不授予更新权限。
use super::{
    clone_bridge::quota,
    evidence,
    execution::Context,
    inspection, measurement_plan, measurement_quota,
    native::NativeContext,
    plan,
    run_lock::{RunLock, finish},
};
use crate::{
    Result,
    local_test_path::{LocalTestPathKind as Kind, validate_local_test_path},
    recovery::{
        clone::native::resources::common,
        inputs::document::{self, Document},
    },
};
use serde_json::{Value, json};
use std::{fs, path::Path};

#[cfg(test)]
#[path = "../../../tests/unit/data/performance_identities/identity_window.rs"]
mod tests;

pub(super) fn single_file(path: &Path) -> Result<()> {
    let meta = fs::symlink_metadata(path)?;
    if !meta.is_file() || document::linked(&meta) || common::link_count_for(path, &meta)? != 1 {
        return Err("测量输入或证据必须是单链接普通文件".into());
    }
    Ok(())
}

pub(super) fn private(path: &Path) -> Result<()> {
    single_file(path)?;
    #[cfg(windows)]
    crate::windows_acl::read(path)?.verify_mysql(false)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let meta = fs::symlink_metadata(path)?;
        if meta.uid() != nix::unistd::geteuid().as_raw() || meta.mode() & 0o777 != 0o600 {
            return Err("测量请求及配置必须由当前用户独占".into());
        }
    }
    Ok(())
}

pub(super) fn create_directory(path: &Path) -> Result<()> {
    let builder = fs::DirBuilder::new();
    #[cfg(unix)]
    let mut builder = builder;
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(path)?;
    #[cfg(windows)]
    crate::windows_acl::secure_directory(path)?;
    Ok(())
}

pub(super) fn record(root: &Path, path: &Path, value: &Value) -> Result<Document> {
    validate_local_test_path(path, root, Kind::OutputFile)?;
    evidence::new(path, value)?;
    single_file(path)?;
    let saved = document::read(path, root, "测量配额收据")?;
    if saved.raw != evidence::encode(value)? {
        return Err("测量配额收据字节不符".into());
    }
    Ok(saved)
}

pub(super) fn unstarted(root: &Path, state: &Path) -> Result<()> {
    validate_local_test_path(state, root, Kind::StateDirectory)?;
    if state.try_exists()? && fs::read_dir(state)?.next().transpose()?.is_some() {
        return Err("身份状态目录已存在执行记录或未决意图".into());
    }
    Ok(())
}

fn with_binding(
    lock: &RunLock,
    binding: &Document,
    held: &same_file::Handle,
    execute: impl FnOnce() -> Result<Value>,
) -> Result<Value> {
    let check_binding = || -> Result<()> {
        single_file(&binding.path)?;
        binding.assert_unchanged()?;
        if held != &same_file::Handle::from_path(&binding.path)?
            || evidence::regular(&binding.path)?.as_deref() != Some(binding.raw.as_slice())
            || held != &same_file::Handle::from_path(&binding.path)?
        {
            return Err("测量目标的账本绑定文件在锁内被替换或修改".into());
        }
        single_file(&binding.path)
    };
    let check = || finish(lock.check(), check_binding(), "测量账本绑定核验");
    check()?;
    finish(execute(), check(), "测量窗口终检")
}

/// 与独立测量 apply/verify 共用同一目标锁；同一目标只能认领一次身份账本路径。
pub(super) fn locked(
    root: &Path,
    identity: &Value,
    state: &Path,
    execute: impl FnOnce(&Path) -> Result<Value>,
) -> Result<(Value, Value)> {
    let environment = &identity["environment"];
    if !environment["runtime"]["restore_receipt"].is_object()
        || Path::new(plan::text(environment, "backend_dir")?) != root
    {
        return Err("测量锁缺少本协调根的独立目标".into());
    }
    crate::recovery::runtime::performance::identity_proof(root, environment)?;
    let scope = plan::text(environment, "scope_id")?;
    let directory = root
        .join(".local-tests")
        .join(format!("measurement-quota-{}", evidence::hash(scope)));
    validate_local_test_path(&directory, root, Kind::StateDirectory)?;
    validate_local_test_path(state, root, Kind::StateDirectory)?;
    let created = !directory.try_exists()?;
    if created {
        create_directory(&directory)?;
    }
    validate_local_test_path(&directory, root, Kind::ExistingDirectory)?;
    let owner = uuid::Uuid::new_v4().to_string();
    let lock = RunLock::acquire(&directory, identity, &owner)?;
    let result: Result<Value> = (|| {
        let expected = json!({"format_version":1,"scope_id":scope,"identity_state":state,
            "plan_sha256":identity["plan_sha256"],"restore_receipt":environment["runtime"]["restore_receipt"]});
        let path = directory.join("state.json");
        let (binding, held) = if created {
            unstarted(root, state)?;
            (
                record(root, &path, &expected)?,
                same_file::Handle::from_path(&path)?,
            )
        } else {
            single_file(&path)?;
            let held = same_file::Handle::from_path(&path)?;
            (document::read(&path, root, "测量身份账本绑定")?, held)
        };
        if binding.raw != evidence::encode(&expected)? {
            return Err("测量目标的账本、身份计划或恢复代次已变化".into());
        }
        with_binding(&lock, &binding, &held, || execute(&directory))
    })();
    let mut release = Value::Null;
    let released = lock
        .release_with(&mut |stage, path| {
            if stage == "released" {
                single_file(path)?;
                let proof = document::read(path, root, "测量锁释放")?;
                if proof.value["lock"]["owner_token"] != owner {
                    return Err("测量锁释放 owner 不符".into());
                }
                release = document::binding(&proof);
            }
            Ok(())
        })
        .and_then(|()| {
            if release.is_null() {
                return Err("测量锁释放未确认".into());
            }
            Ok(())
        });
    let value = finish(result, released, "测量锁释放")?;
    Ok((value, release))
}

#[cfg(test)]
#[test]
fn capture_refuses_unsealed_candidate_started_state_and_duplicate_evidence() -> Result<()> {
    let temporary = tempfile::tempdir()?;
    let root = temporary.path();
    let directory = root.join(".local-tests/quota");
    let state = root.join(".local-tests/identity");
    fs::create_dir_all(&directory)?;
    unstarted(root, &state)?;
    fs::create_dir(&state)?;
    unstarted(root, &state)?;
    fs::write(state.join("ledger.json"), b"{}")?;
    assert!(unstarted(root, &state).is_err());
    check_publication(root, &directory)?;
    let output = directory.join("capture");
    fs::create_dir(&output)?;
    let candidate = output.join("candidate.json");
    let value = json!({"kind":"measurement-quota-api-plan"});
    record(root, &candidate, &value)?;
    assert!(record(root, &candidate, &value).is_err());
    assert!(check_publication(root, &directory).is_err());
    fs::hard_link(&candidate, output.join("alias.json"))?;
    assert!(single_file(&candidate).is_err());
    Ok(())
}

#[cfg(test)]
#[test]
fn quota_seal_binds_closed_session_and_original_lock_release() -> Result<()> {
    let temporary = tempfile::tempdir()?;
    let root = temporary.path();
    let directory = root.join(".local-tests/quota");
    let output = directory.join("capture");
    fs::create_dir_all(&output)?;
    let owner = uuid::Uuid::new_v4().to_string();
    let plan = json!({"plan_sha256":"a".repeat(64)});
    let lock = RunLock::acquire(&directory, &plan, &owner)?;
    assert!(RunLock::acquire(&directory, &plan, &uuid::Uuid::new_v4().to_string()).is_err());
    let intent = record(
        root,
        &output.join("intent.json"),
        &json!({"owner_token":owner,"request":{"bytes":5}}),
    )?;
    let session = record(
        root,
        &output.join("session.json"),
        &json!({"intent":document::binding(&intent),
        "closed":true,"observation_complete":true,"quota_puts":0}),
    )?;
    let candidate = record(
        root,
        &output.join("candidate.json"),
        &json!({
        "kind":"measurement-quota-api-plan","write_authorized":false,
        "session":document::binding(&session),"request":intent.value["request"]}),
    )?;
    let mut release = Value::Null;
    lock.release_with(&mut |stage, path| {
        if stage == "released" {
            release = document::binding(&document::read(path, root, "测试释放收据")?);
        }
        Ok(())
    })?;
    record(
        root,
        &output.join("sealed.json"),
        &json!({
        "kind":"measurement-quota-api-plan-sealed","write_authorized":false,
        "candidate":document::binding(&candidate),"release":release}),
    )?;
    check_publication(root, &directory)?;
    fs::write(&session.path, b"{}")?;
    assert!(check_publication(root, &directory).is_err());
    Ok(())
}

fn compare_window(sql: &Value, targets: &[Value], window: &Value) -> Result<()> {
    if window["scope_id"] != sql["authority"]["scope_id"]
        || window["api_process"] != sql["authority"]["api_process"]
        || window["server_uuid"] != sql["server_uuid"]
        || json!(measurement_plan::project(targets, &window["tenants"])?) != sql["observations"]
    {
        return Err("API 配额采集环境或 SQL 观察漂移".into());
    }
    Ok(())
}

pub(super) fn check_publication(root: &Path, directory: &Path) -> Result<()> {
    let output = directory.join("capture");
    if !output.try_exists()? {
        return Ok(());
    }
    let seal = document::read(&output.join("sealed.json"), root, "测量配额封口")?;
    single_file(&seal.path)?;
    let (_, candidate) = document::bound_file(root, &seal.value["candidate"], "测量配额候选")?;
    let (_, release) = document::bound_file(root, &seal.value["release"], "测量配额锁释放")?;
    let (_, session) = document::bound_file(root, &candidate.value["session"], "测量配额会话")?;
    let (_, intent) = document::bound_file(root, &session.value["intent"], "测量配额意图")?;
    for item in [&candidate, &release, &session, &intent] {
        single_file(&item.path)?;
    }
    if seal.value["kind"] != "measurement-quota-api-plan-sealed"
        || seal.value["write_authorized"] != false
        || candidate.path != output.join("candidate.json")
        || session.path != output.join("session.json")
        || intent.path != output.join("intent.json")
        || candidate.value["kind"] != "measurement-quota-api-plan"
        || candidate.value["write_authorized"] != false
        || session.value["closed"] != true
        || session.value["observation_complete"] != true
        || session.value["quota_puts"] != 0
        || candidate.value["request"] != intent.value["request"]
        || release.path.parent() != Some(directory.join("lock-releases").as_path())
        || release.value["lock"]["owner_token"] != intent.value["owner_token"]
        || release.value["kind"] != "devex-identity-run-lock-release"
    {
        return Err("配额前像候选缺少同一 owner 的会话关闭和锁释放封口".into());
    }
    Ok(())
}

pub(super) fn exact_actions(identity: &Value, sql: &Value, rows: &Value) -> Result<Vec<Value>> {
    let targets = measurement_quota::targets(identity)?;
    let actions = measurement_quota::actions(
        identity,
        plan::array(rows)?,
        sql["reserve"]["import_headroom_per_tenant"]
            .as_u64()
            .ok_or("缺少已绑定余量")?,
    )?;
    let mut observed = Vec::new();
    for (target, item) in targets.iter().zip(&actions) {
        if item["target"] != *target {
            return Err("测量身份计划与实际所需配额不同".into());
        }
        let mut tenant = item["before"]["tenant"].clone();
        tenant["users"] = item["before"]["users"].clone();
        tenant["roles"] = item["before"]["roles"].clone();
        observed.push(json!({"slot":target["slot"],"tenant":tenant}));
    }
    if json!(measurement_plan::project(&targets, &json!(observed))?) != sql["observations"] {
        return Err("API 详情或用量不同于同代 SQL 前像".into());
    }
    Ok(actions)
}

fn check_sources(
    root: &Path,
    request: &Document,
    source: &Document,
    sql: &Document,
    identity: &Document,
) -> Result<()> {
    private(&request.path)?;
    private(Path::new(plan::text(
        &identity.value["configuration"],
        "path",
    )?))?;
    if measurement_plan::request(root, &source.path)? != sql.value {
        return Err("原配额观察与本次独立副本 SQL、余量或代次不同".into());
    }
    for input in [request, source, sql, identity] {
        input.assert_unchanged()?;
        single_file(&input.path)?;
    }
    Ok(())
}

fn observe_api(
    driver: &Path,
    output: &Path,
    intent: &Document,
    identity: &Document,
    targets: &[Value],
    sql: &Document,
) -> Result<(Value, Document)> {
    let mut context = NativeContext::new_at(&identity.value, output.join("window"), None)?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let mut closed = false;
    let result = runtime.block_on(async {
        let before = context.inspect(inspection::QUOTA_PHASE).await?;
        compare_window(&sql.value, targets, &before)?;
        let observation = quota::collect(
            &mut context,
            &identity.value,
            &sql.value["authority"]["source"]["administrator"]["subject_id"],
            targets,
            &mut closed,
        )
        .await?;
        let after = context.inspect(inspection::QUOTA_PHASE).await?;
        compare_window(&sql.value, targets, &after)?;
        if before != after {
            return Err("配额采集窗口的数据库或租户分配变化".into());
        }
        Ok::<_, Box<dyn std::error::Error>>(observation)
    });
    let session = record(
        driver,
        &output.join("session.json"),
        &json!({"format_version":1,
            "intent":document::binding(intent),"closed":closed,"observation_complete":result.is_ok(),"quota_puts":0}),
    )?;
    let api = result.map_err(|_| {
        if closed {
            "测量配额观察失败，已关闭会话"
        } else {
            "测量配额观察失败，未确认会话关闭"
        }
    })?;
    Ok((api, session))
}

pub(super) fn capture(root: &Path, path: &Path) -> Result<Value> {
    let request = document::read(path, root, "配额前像采集请求")?;
    private(path)?;
    let value = &request.value;
    document::exact(
        value,
        &[
            "format_version",
            "observation_request",
            "observation",
            "identity_state",
        ],
        "配额前像请求",
    )?;
    if value["format_version"] != 1 {
        return Err("配额前像请求版本无效".into());
    }
    let (_, source) = document::bound_file(root, &value["observation_request"], "原配额观察请求")?;
    let (_, sql) = document::bound_file(root, &value["observation"], "原配额观察")?;
    let (driver, _) = measurement_plan::decode(&source.value)?;
    let (_, identity) =
        document::bound_file(driver, &source.value["identity_plan"], "测量身份计划")?;
    let state = Path::new(plan::text(value, "identity_state")?);
    unstarted(driver, state)?;
    let targets = measurement_quota::targets(&identity.value)?;
    let observed = plan::array(&sql.value["observations"])?;
    if observed.len() != targets.len()
        || targets
            .iter()
            .zip(observed)
            .any(|(target, row)| target["max_users"] != row["proposed_max_users"])
    {
        return Err("身份计划必须预先登记逐组精确用户上限".into());
    }
    let check = || check_sources(root, &request, &source, &sql, &identity);
    let config = Path::new(plan::text(&identity.value["configuration"], "path")?);
    validate_local_test_path(config, driver, Kind::ExistingFile)?;
    private(config)?;
    plan::load(&identity.value, driver)?;
    if sql.value["identity_plan"] != source.value["identity_plan"]
        || sql.value["authority"]["scope_id"] != identity.value["environment"]["scope_id"]
    {
        return Err("原 SQL 观察未绑定本测量身份计划".into());
    }
    let (candidate, release) = locked(driver, &identity.value, state, |directory| {
        let output = directory.join("capture");
        validate_local_test_path(&output, driver, Kind::NewDirectory)?;
        unstarted(driver, state)?;
        check()?;
        create_directory(&output)?;
        let lock = document::read(&directory.join("lock"), driver, "测量配额锁")?;
        let intent = record(
            driver,
            &output.join("intent.json"),
            &json!({
                "owner_token":lock.value["owner_token"],
                "format_version":1,"kind":"measurement-quota-observation-intent","request":document::binding(&request),
                "identity_state":state,"authority":sql.value["authority"],"write_authorized":false
            }),
        )?;
        lock.assert_unchanged()?;
        let (api, session) = observe_api(driver, &output, &intent, &identity, &targets, &sql)?;
        lock.assert_unchanged()?;
        let actions = exact_actions(&identity.value, &sql.value, &api["rows"])?;
        check()?;
        unstarted(driver, state)?;
        for input in [&session, &intent, &lock] {
            input.assert_unchanged()?;
            single_file(&input.path)?;
        }
        let candidate = record(
            driver,
            &output.join("candidate.json"),
            &json!({
                "format_version":1,"kind":"measurement-quota-api-plan","write_authorized":false,
                "request":document::binding(&request),"observation":document::binding(&sql),
                "session":document::binding(&session),"authorization":api["authorization"],
                "authority":sql.value["authority"],"identity_plan":sql.value["identity_plan"],
                "actions":actions,"reserve":sql.value["reserve"]
            }),
        )?;
        Ok(document::binding(&candidate))
    })?;
    let (file, _) = document::bound_file(driver, &candidate, "配额前像候选")?;
    single_file(&file.path)?;
    document::bound_file(driver, &release, "测量锁释放收据")?;
    let seal = record(
        driver,
        &file.path.with_file_name("sealed.json"),
        &json!({"format_version":1,
        "kind":"measurement-quota-api-plan-sealed","candidate":candidate,"release":release,"write_authorized":false}),
    )?;
    check_publication(
        driver,
        file.path
            .parent()
            .and_then(Path::parent)
            .ok_or("缺少配额根目录")?,
    )?;
    Ok(
        json!({"status":"sealed","seal":document::binding(&seal),"quota_puts":0,"write_authorized":false}),
    )
}
