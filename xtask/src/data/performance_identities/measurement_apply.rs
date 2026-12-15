//! 独立目标的受管配额写入。意图先于 PUT，核对只读且绝不重发。
use super::{
    clone_bridge::quota::{self, Controller},
    evidence,
    execution::Context,
    inspection, measurement_capture as capture, measurement_plan,
    native::NativeContext,
    plan,
};
use crate::{
    Result,
    recovery::{
        clone::native::seed::capacity::model,
        inputs::document::{self, Document},
    },
};
use serde_json::{Value, json};
use std::{
    fs,
    path::{Path, PathBuf},
};

#[path = "measurement_apply/authority.rs"]
mod authority;
#[path = "measurement_apply/journal.rs"]
mod journal;
use authority::Inputs;
use journal::History;

pub(super) fn run(root: &Path, path: &Path, sha: &str, reconcile: bool) -> Result<Value> {
    let inputs = Inputs::read(root, path, sha)?;
    let driver = &inputs.driver;
    let (result, release) =
        capture::locked(driver, &inputs.identity.value, &inputs.state, |directory| {
            inputs.check()?;
            capture::check_publication(driver, directory)?;
            let output = directory.join("writes");
            let grant = document::binding(&inputs.grant);
            let claim = directory.join("write-claim.json");
            if !output.try_exists()? {
                if reconcile {
                    return Err("没有已登记写入意图".into());
                }
                capture::record(driver, &claim, &grant)?;
                capture::create_directory(&output)?;
                capture::create_directory(&output.join("entries"))?;
                capture::create_directory(&output.join("sessions"))?;
            }
            for directory in [&output, &output.join("entries"), &output.join("sessions")] {
                crate::local_test_path::validate_local_test_path(
                    directory,
                    driver,
                    crate::local_test_path::LocalTestPathKind::ExistingDirectory,
                )?;
            }
            let approval = document::read(&claim, driver, "已登记配额授权")?;
            if approval.value != grant || output.join("complete.json").try_exists()? {
                return Err("测量配额授权不同或已有完成原件".into());
            }
            let execution = Execution {
                inputs: &inputs,
                output,
                approval,
                lock: document::read(&directory.join("lock"), driver, "测量配额锁")?,
                lock_handle: same_file::Handle::from_path(directory.join("lock"))?,
                state: document::read(&directory.join("state.json"), driver, "测量身份状态绑定")?,
                actions: plan::array(&inputs.candidate.value["actions"])?,
                seal: document::binding(&inputs.seal),
            };
            execution.execute(reconcile)
        })?;
    if result["status"] == "verified" {
        let (_, session) = document::bound_file(driver, &result["session"], "测量会话关闭")?;
        let directory = inputs
            .seal
            .path
            .parent()
            .and_then(Path::parent)
            .ok_or("授权缺少测量目录")?;
        let path = directory.join("writes/complete.json");
        let complete = capture::record(
            driver,
            &path,
            &json!({"kind":"measurement-quota-verified",
            "grant":document::binding(&inputs.grant),"seal":document::binding(&inputs.seal),
            "session":document::binding(&session),"release":release}),
        )?;
        before_identities(driver, directory, &inputs.identity.value)?;
        return Ok(json!({"status":"verified","receipt":document::binding(&complete)}));
    }
    Ok(json!({"result":result,"release":release}))
}

pub(super) fn before_identities(root: &Path, directory: &Path, identity: &Value) -> Result<()> {
    let output = directory.join("writes");
    let claim = directory.join("write-claim.json");
    if claim.try_exists()? != output.try_exists()? {
        return Err("独立测量配额登记与执行目录不完整".into());
    }
    if !output.try_exists()? && !directory.join("capture").try_exists()? {
        return Ok(());
    }
    let seal = document::read(&directory.join("capture/sealed.json"), root, "配额封口")?;
    let (_, candidate) = document::bound_file(root, &seal.value["candidate"], "配额候选")?;
    let actions = plan::array(&candidate.value["actions"])?;
    let rows = Value::Array(
        actions
            .iter()
            .map(|item| item["observed"].clone())
            .collect(),
    );
    let quota = &identity["environment"]["quota"];
    let recomputed = super::measurement_quota::actions(
        identity,
        plan::array(&rows)?,
        quota["import_headroom_per_tenant"]
            .as_u64()
            .ok_or("缺少配额余量")?,
    )?;
    if recomputed != actions {
        return Err("已封口配额动作与身份计划不符".into());
    }
    if !output.try_exists()? {
        if actions.iter().any(|item| item["before"] != item["after"]) {
            return Err("封口计划要求提额，身份准备前缺少完整配额写入证明".into());
        }
        return Ok(());
    }
    let completion = output.join("complete.json");
    capture::single_file(&completion)?;
    let complete = document::read(&completion, root, "已完成配额记录")?.value;
    capture::single_file(&claim)?;
    let grant = document::read(&claim, root, "独立配额授权登记")?.value;
    let (_, session) = document::bound_file(root, &complete["session"], "配额终态会话")?;
    let (_, release) = document::bound_file(root, &complete["release"], "配额终态释放")?;
    let history = journal::read(
        root,
        &output.join("entries"),
        &document::binding(&seal),
        actions,
    )?;
    let count = journal::sessions(root, &output.join("sessions"), &grant, &history)?;
    if complete["kind"] != "measurement-quota-verified"
        || complete["grant"] != grant
        || complete["seal"] != document::binding(&seal)
        || history.done != 11
        || count == 0
        || session.path
            != output
                .join("sessions")
                .join((count - 1).to_string())
                .join("session.json")
        || session.value["status"] != "verified"
        || session.value["owner_token"] != release.value["lock"]["owner_token"]
        || release.value["kind"] != "devex-identity-run-lock-release"
        || release.path.parent() != Some(directory.join("lock-releases").as_path())
    {
        return Err("测量身份开始前必须确认原授权、逐槽后像、会话关闭及锁释放".into());
    }
    Ok(())
}

#[cfg(test)]
#[test]
fn sealed_increase_requires_its_own_write_receipt_before_identities() -> Result<()> {
    let temporary = tempfile::tempdir()?;
    let root = temporary.path();
    let (identity, mut rows) = super::measurement_quota::tests::fixture();
    for needs_increase in [false, true] {
        let directory = root.join(".local-tests").join(if needs_increase {
            "insufficient"
        } else {
            "sufficient"
        });
        before_identities(root, &directory, &identity)?;
        let capture_dir = directory.join("capture");
        fs::create_dir_all(&capture_dir)?;
        for (index, row) in rows.iter_mut().enumerate() {
            let limit = if index == 0 && needs_increase {
                100
            } else {
                1000
            };
            row["tenant"]["data"]["max_users"] = json!(limit);
            row["tenant"]["data"]["usage"]["users"]["limit"] = json!(limit);
            row["usage"]["data"]["users"]["limit"] = json!(limit);
        }
        let actions = super::measurement_quota::actions(&identity, &rows, 960)?;
        let candidate = capture::record(
            root,
            &capture_dir.join("candidate.json"),
            &json!({"actions":actions}),
        )?;
        capture::record(
            root,
            &capture_dir.join("sealed.json"),
            &json!({"candidate":document::binding(&candidate)}),
        )?;
        assert_eq!(
            before_identities(root, &directory, &identity).is_err(),
            needs_increase
        );
        assert!(!directory.join("writes").exists());
        assert!(!directory.join("write-claim.json").exists());
    }
    Ok(())
}

struct Execution<'a> {
    inputs: &'a Inputs,
    output: PathBuf,
    approval: Document,
    state: Document,
    lock: Document,
    lock_handle: same_file::Handle,
    actions: &'a [Value],
    seal: Value,
}

impl Execution<'_> {
    fn check(&self) -> Result<()> {
        self.inputs.check()?;
        for file in [&self.approval, &self.state, &self.lock] {
            capture::single_file(&file.path)?;
            file.assert_unchanged()?;
        }
        if same_file::Handle::from_path(&self.lock.path)? != self.lock_handle {
            return Err("测量配额锁文件身份变化".into());
        }
        Ok(())
    }

    fn history(&self) -> Result<History> {
        journal::read(
            &self.inputs.driver,
            &self.output.join("entries"),
            &self.seal,
            self.actions,
        )
    }

    fn execute(&self, reconcile: bool) -> Result<Value> {
        self.check()?;
        let original = self.history()?;
        journal::require_mode(&original, reconcile)?;
        let root = &self.inputs.driver;
        let sessions = self.output.join("sessions");
        let count = journal::sessions(root, &sessions, &self.approval.value, &original)?;
        let previous = if count == 0 {
            Value::Null
        } else {
            document::binding(&document::read(
                &sessions.join((count - 1).to_string()).join("session.json"),
                root,
                "上次测量会话",
            )?)
        };
        let mut images = self
            .actions
            .iter()
            .enumerate()
            .map(|(i, item)| item[if i < original.done { "after" } else { "before" }].clone())
            .collect::<Vec<_>>();
        let pending = original
            .pending
            .then(|| (original.done, &self.actions[original.done]));
        self.inputs.check_sql(&mut images, pending)?;
        let directory = sessions.join(count.to_string());
        capture::create_directory(&directory)?;
        let mut context =
            NativeContext::new_at(&self.inputs.identity.value, directory.join("window"), None)?;
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        let mut closed = false;
        let result: Result<&str> = runtime.block_on(async {
            context.inspect(inspection::QUOTA_PHASE).await?;
            self.inputs.live(&images).await?;
            self.check()?;
            let mut session = Controller::measurement(
                &mut context,
                &self.inputs.identity.value,
                &self.inputs.candidate.value,
                reconcile,
            )
            .await?;
            let result = self
                .process(&mut session, &original, &mut images, &directory)
                .await;
            session.close().await?;
            closed = true;
            result
        });
        let result = result.and_then(|status| {
            self.inputs.check_sql(&mut images, None)?;
            self.check()?;
            Ok(status)
        });
        let final_state = self.history()?;
        let unresolved = if directory.join("before.json").try_exists()? {
            Some(document::binding(&document::read(
                &directory.join("before.json"),
                root,
                "只读和解前像",
            )?))
        } else {
            None
        };
        let proof = capture::record(
            root,
            &directory.join("session.json"),
            &json!({
                "owner_token":self.lock.value["owner_token"],"closed":closed,"previous":previous,"unresolved":unresolved,
                "grant":self.approval.value,"files":final_state.files,"reconcile_only":reconcile,
                "status":result.as_ref().copied().unwrap_or("failed")
            }),
        )?;
        let status = result.map_err(|_| {
            if closed {
                "配额执行未确认，请核对原始意图和响应，禁止重放"
            } else {
                "配额会话关闭未确认，保留现场"
            }
        })?;
        Ok(
            json!({"status":status,"confirmed":final_state.done,"session":document::binding(&proof)}),
        )
    }

    async fn verify_all(&self, session: &mut Controller, images: &[Value]) -> Result<()> {
        for (item, image) in self.actions.iter().zip(images) {
            let observed = session.observe(&item["target"]["tenant_id"]).await?;
            let expected = if *image == item["after"] {
                "after"
            } else {
                "before"
            };
            if model::classification(item, &observed)? != expected {
                return Err("任一配额前后像漂移，禁止继续".into());
            }
        }
        self.inputs.live(images).await?;
        self.check()
    }

    async fn process(
        &self,
        session: &mut Controller,
        history: &History,
        images: &mut [Value],
        directory: &Path,
    ) -> Result<&'static str> {
        self.verify_all(session, images).await?;
        if self.history()? != *history {
            return Err("登录期间配额日志发生变化".into());
        }
        let root = &self.inputs.driver;
        let entries = self.output.join("entries");
        let mut retained = history.files.clone();
        for (i, item) in self.actions.iter().enumerate().skip(history.done) {
            let path = |name: &str| entries.join(format!("{i}.{name}.json"));
            let tenant = &item["target"]["tenant_id"];
            let before = session.observe(tenant).await?;
            let class = model::classification(item, &before)?;
            if class == "mismatch" {
                return Err("测量配额出现非预期像".into());
            }
            self.inputs.live(images).await?;
            self.check()?;
            let current = self.history()?;
            if current.done != i || current.pending != history.pending || current.files != retained
            {
                return Err("逐槽写入前缀或未决意图变化".into());
            }
            let proof = if history.pending {
                let intent = document::read(&path("intent"), root, "未决配额意图")?;
                let response = if path("response").try_exists()? {
                    Some(document::read(&path("response"), root, "原配额响应")?)
                } else {
                    None
                };
                if class == "before" {
                    if response.is_some() || images[i] != item["before"] {
                        return Err("原响应或 SQL 与当前前像冲突".into());
                    }
                    capture::record(
                        root,
                        &directory.join("before.json"),
                        &json!({"intent":document::binding(&intent),"state":"before","observed":before}),
                    )?;
                    return Ok("unresolved_before");
                }
                if images[i] != item["after"] {
                    return Err("SQL 未确认配额后像".into());
                }
                journal::confirmation(
                    &self.seal,
                    "reconciled",
                    Some(&intent),
                    response.as_ref(),
                    &before,
                )
            } else if item["before"] == item["after"] {
                journal::confirmation(&self.seal, "unchanged", None, None, &before)
            } else {
                let value = journal::intent(&self.seal, item, &before)?;
                let intent = capture::record(root, &path("intent"), &value)?;
                self.check()?;
                intent.assert_unchanged()?;
                let mut response = None;
                session
                    .increase(
                        plan::text(&item["target"], "tenant_id")?,
                        &value["body"],
                        &self.inputs.candidate.value,
                        |raw| {
                            response = Some(capture::record(root, &path("response"), raw)?);
                            journal::check_response(item, raw)
                        },
                    )
                    .await?;
                let after = session.observe(tenant).await?;
                if model::classification(item, &after)? != "after" {
                    return Err("配额更新缺少精确后像".into());
                }
                images[i] = item["after"].clone();
                self.inputs.live(images).await?;
                journal::confirmation(
                    &self.seal,
                    "applied",
                    Some(&intent),
                    response.as_ref(),
                    &after,
                )
            };
            self.check()?;
            let confirmed = capture::record(root, &path("confirmed"), &proof)?;
            let updated = self.history()?;
            if !updated.files.starts_with(&retained)
                || updated.files.last() != Some(&document::binding(&confirmed))
            {
                return Err("确认配额时原历史或本次收据变化".into());
            }
            retained = updated.files;
            if history.pending {
                break;
            }
        }
        self.verify_all(session, images).await?;
        Ok(if self.history()?.done == 11 {
            "verified"
        } else {
            "reconciled"
        })
    }
}
