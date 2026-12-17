use std::collections::BTreeMap;

use super::{
    PathBuf, TempDir, Value, common, document, fs, identity, json, model, observed, stage, state,
};
use crate::{
    Result,
    recovery::clone::native::seed::capacity::orchestration::{Port, Prepared},
};

struct Run {
    _dir: TempDir,
    backend: PathBuf,
    run: PathBuf,
    post: Value,
    request: Value,
}

impl Run {
    fn new() -> Self {
        let backend = crate::workspace::root_dir();
        fs::create_dir_all(backend.join(".local-tests")).unwrap();
        let directory = tempfile::Builder::new()
            .prefix("seed-quota-orchestration-")
            .tempdir_in(backend.join(".local-tests"))
            .unwrap();
        let run = directory.path().join("run");
        fs::create_dir_all(run.join("seed-runtime")).unwrap();
        document::write_new(&run.join("manifest.json"), &json!({})).unwrap();
        state::initialize(&run).unwrap();
        let post =
            json!({"source_admin":{"subject_id":"101","tenant_id":"system","username":"admin"}});
        document::write_new(&run.join("post-copy.json"), &post).unwrap();
        let registration = common::binding(&run.join("post-copy.json")).unwrap();
        stage(
            &run,
            "post-copy",
            "register",
            &json!({"status":"post_copy_registered","registration":registration}),
        );
        let path = run.join("identity-plan.json");
        document::write_new(&path, &identity()).unwrap();
        let request = json!({"identity_plan":common::binding(&path).unwrap(),"post_copy":registration,
            "identity_state":run.join("seed-runtime/identities")});
        document::write_new(&run.join("seed-runtime.json"), &request).unwrap();
        Self {
            _dir: directory,
            backend,
            run,
            post,
            request,
        }
    }

    fn execute(&self, mode: &str, port: &mut Fake) -> Result<Value> {
        self.execute_with_outer_error(mode, port, None)
    }

    fn execute_with_outer_error(
        &self,
        mode: &str,
        port: &mut Fake,
        outer_error: Option<&str>,
    ) -> Result<Value> {
        let number = state::begin(&self.run, "seed-runtime", mode, &json!({}))
            .unwrap()
            .0;
        let output = self
            .run
            .join("seed-runtime")
            .join(format!("attempt-{number:04}"));
        fs::create_dir(&output).unwrap();
        let result = Prepared::load(
            &self.backend,
            &self.run,
            &output,
            number,
            &self.post,
            &self.request,
            mode,
        )
        .and_then(|prepared| prepared.run(port));
        match &result {
            Ok(value) => state::finish(&self.run, number, Some(value), outer_error).unwrap(),
            Err(_) => state::finish(&self.run, number, None, Some("QuotaFailure")).unwrap(),
        }
        result
    }

    fn attempt(&self, number: usize) -> PathBuf {
        self.run
            .join(format!("seed-runtime/quotas/system/{number:04}"))
    }

    fn confirmations(&self, applied: &Value) -> Vec<Value> {
        assert_eq!(applied["status"], "seed_quotas_verified");
        let proof = super::evidence(&self.backend, &self.run, &self.request, None).unwrap();
        assert_eq!(proof["plan"], applied["plan"]);
        assert_eq!(proof["confirmed"], applied["confirmed"]);
        let entries = proof["confirmed"].as_array().unwrap();
        assert_eq!(entries.len(), 11);
        entries
            .iter()
            .map(|entry| common::read_bound(&self.backend, entry, "配额确认").unwrap())
            .collect()
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Reply {
    Normal,
    MissingBefore,
    MissingAfter,
    WrongSubject,
}

struct Fake {
    quotas: BTreeMap<String, u64>,
    reply: Reply,
    renamed_system: bool,
    fail_on_observation: Option<PathBuf>,
    admin_checks: usize,
    logins: usize,
    reads: usize,
    updates: Vec<String>,
}

impl Fake {
    fn new() -> Self {
        let quotas = model::targets(&identity())
            .unwrap()
            .iter()
            .map(|item| {
                let tenant = item["tenant_id"].as_str().unwrap();
                (tenant.to_owned(), if tenant == "system" { 20 } else { 100 })
            })
            .collect();
        Self {
            quotas,
            reply: Reply::Normal,
            renamed_system: false,
            fail_on_observation: None,
            admin_checks: 0,
            logins: 0,
            reads: 0,
            updates: Vec::new(),
        }
    }

    fn all_pending() -> Self {
        let mut port = Self::new();
        for maximum in port.quotas.values_mut() {
            *maximum = 20;
        }
        port
    }

    fn tenant(&self, tenant: &str) -> Value {
        let mut data = observed(tenant, self.quotas[tenant])["tenant"]["data"].clone();
        for key in ["usage", "expiration_status", "capacity_status"] {
            data.as_object_mut().unwrap().remove(key);
        }
        data
    }
}

fn tenants() -> Vec<String> {
    std::iter::once("system".to_owned())
        .chain((1..=10).map(|i| format!("capacity-{i:02}")))
        .collect()
}

fn auth() -> Value {
    json!({"subject_id":"101","tenant_id":"system","username":"admin","is_super_admin":true,"permissions":[]})
}

impl Port for Fake {
    fn check(&self) -> Result<()> {
        if let Some(path) = &self.fail_on_observation
            && path.try_exists()?
        {
            return Err("模拟更新后观察已落盘、确认前守卫失败".into());
        }
        Ok(())
    }
    fn verify_administrator(&mut self) -> Result<()> {
        self.admin_checks += 1;
        Ok(())
    }
    fn login(&mut self, tenant_ids: &Value) -> Result<Value> {
        assert_eq!(tenant_ids, &json!(tenants()));
        self.logins += 1;
        Ok(auth())
    }
    fn get(&mut self, tenant: &str) -> Result<Value> {
        self.reads += 1;
        let mut response = observed(tenant, self.quotas[tenant])["tenant"].clone();
        if self.renamed_system && tenant == "system" {
            response["data"]["name"] = json!("变化");
        }
        Ok(response)
    }
    fn usage(&mut self, tenant: &str) -> Result<Value> {
        self.reads += 1;
        Ok(observed(tenant, self.quotas[tenant])["usage"].clone())
    }
    fn update(&mut self, tenant: &str, body: &Value) -> Result<Value> {
        assert_eq!(self.quotas[tenant], 20, "不得重复或无变化写入 {tenant}");
        let maximum = if tenant == "system" { 200 } else { 100 };
        assert_eq!(
            body,
            &json!({
                "name":"原租户","domain":null,"expire_at":null,"max_users":maximum,
                "max_roles":10,"max_storage_mb":1024,"max_requests_per_min":1000
            })
        );
        self.updates.push(tenant.into());
        if self.reply != Reply::MissingBefore {
            self.quotas.insert(tenant.into(), maximum);
        }
        if matches!(self.reply, Reply::MissingBefore | Reply::MissingAfter) {
            return Err("模拟未知 PUT".into());
        }
        let mut authorization = auth();
        if self.reply == Reply::WrongSubject {
            authorization["subject_id"] = json!("999");
        }
        Ok(
            json!({"response":{"code":200,"data":self.tenant(tenant)},"authorization":authorization}),
        )
    }
}

#[test]
fn plan_preserves_raw_tenant_images_and_apply_updates_all_eleven_only_once() {
    let run = Run::new();
    let mut port = Fake::all_pending();
    let planned = run.execute("quotas-plan", &mut port).unwrap();
    assert_eq!(planned["status"], "seed_quotas_planned");
    assert_eq!(planned["remote_writes"], 0);
    assert!(port.updates.is_empty());
    let plan = common::read_bound(&run.backend, &planned["plan"], "配额计划").unwrap();
    let actions = plan["actions"].as_array().unwrap();
    assert_eq!(actions.len(), 11);
    for (item, tenant) in actions.iter().zip(tenants()) {
        assert_eq!(item["target"]["tenant_id"], tenant);
        assert_eq!(
            item["target"]["import_headroom"],
            if tenant == "system" { 0 } else { 60 }
        );
        assert_eq!(item["before"]["tenant"], port.tenant(&tenant));
        assert_eq!(item["observed"], observed(&tenant, 20));
        assert_eq!(item["observed"]["tenant"]["message"], "成功");
    }

    let applied = run.execute("quotas-apply", &mut port).unwrap();
    assert_eq!(applied["plan"], planned["plan"]);
    assert_eq!(port.updates, tenants());
    for (item, confirmation) in actions.iter().zip(run.confirmations(&applied)) {
        assert_eq!(confirmation["target"], item["target"]);
        assert_eq!(confirmation["put_attempted"], true);
        assert_eq!(confirmation["api_response_proven"], true);
        let tenant = item["target"]["tenant_id"].as_str().unwrap();
        assert_eq!(port.tenant(tenant), item["after"]["tenant"]);
    }
    assert_eq!(run.execute("quotas-apply", &mut port).unwrap(), applied);
    assert_eq!(port.updates, tenants());
}

#[test]
fn failed_outer_plan_can_publish_only_the_original_unchanged_before_images() {
    let run = Run::new();
    let mut port = Fake::all_pending();
    let first = run
        .execute_with_outer_error("quotas-plan", &mut port, Some("Interrupted"))
        .unwrap();
    let path = run.run.join("seed-runtime/quota-plan.json");
    let raw = fs::read(&path).unwrap();
    let saved = state::load(&run.run, true).unwrap();
    let error = super::super::load_plan(
        &mut super::Reads::new(&run.backend),
        &run.run,
        &run.request,
        &saved,
        None,
    )
    .unwrap_err();
    assert!(error.to_string().contains("最新必需阶段尚未通过外层"));
    assert_eq!(run.execute("quotas-plan", &mut port).unwrap(), first);
    assert_eq!(fs::read(&path).unwrap(), raw);
    port.renamed_system = true;
    let error = run.execute("quotas-plan", &mut port).unwrap_err();
    assert!(error.to_string().contains("已有配额计划的完整前像变化"));
    assert_eq!(fs::read(&path).unwrap(), raw);
    assert_eq!(common::binding(&path).unwrap(), first["plan"]);
    assert!(port.updates.is_empty());
}

#[test]
fn failed_outer_apply_and_later_failed_reconcile_block_confirmed_capacity() {
    let run = Run::new();
    let mut port = Fake::all_pending();
    run.execute("quotas-plan", &mut port).unwrap();
    let first = run
        .execute_with_outer_error("quotas-apply", &mut port, Some("Interrupted"))
        .unwrap();
    assert_eq!(first["confirmed"].as_array().unwrap().len(), 11);
    assert_eq!(port.updates, tenants());
    let require_blocked = || {
        let error = super::evidence(&run.backend, &run.run, &run.request, None).unwrap_err();
        assert!(error.to_string().contains("最新必需阶段尚未通过外层"));
    };
    require_blocked();
    let retried = run.execute("quotas-apply", &mut port).unwrap();
    assert_eq!(retried, first);
    assert_eq!(run.confirmations(&retried).len(), 11);
    assert_eq!(port.updates, tenants());
    let number = state::begin(&run.run, "seed-runtime", "quotas-reconcile", &json!({}))
        .unwrap()
        .0;
    state::finish(&run.run, number, None, Some("Interrupted")).unwrap();
    require_blocked();
}

#[test]
fn all_satisfied_tenants_publish_only_readonly_confirmations() {
    let run = Run::new();
    let mut port = Fake::new();
    port.quotas.insert("system".into(), 200);
    run.execute("quotas-plan", &mut port).unwrap();
    let applied = run.execute("quotas-apply", &mut port).unwrap();
    assert!(port.updates.is_empty());
    for (confirmation, tenant) in run.confirmations(&applied).into_iter().zip(tenants()) {
        assert_eq!(confirmation["target"]["tenant_id"], tenant);
        assert_eq!(confirmation["put_attempted"], false);
        assert_eq!(confirmation["api_response_proven"], false);
        assert!(confirmation["evidence"].get("api-response").is_none());
        assert!(confirmation["evidence"].get("intent").is_none());
    }
}

#[test]
fn lost_first_response_requires_readonly_reconciliation_then_only_ten_remaining_writes() {
    let run = Run::new();
    let mut port = Fake::all_pending();
    run.execute("quotas-plan", &mut port).unwrap();
    port.reply = Reply::MissingAfter;
    let lost = run.execute("quotas-apply", &mut port).unwrap_err();
    assert_eq!(lost.to_string(), "模拟未知 PUT");
    assert_eq!(port.updates, ["system"]);
    assert_eq!(port.quotas["system"], 200);
    assert!(!run.attempt(1).join("api-response.json").exists());
    port.reply = Reply::Normal;
    let calls = (port.admin_checks, port.logins, port.reads);
    let blocked = run.execute("quotas-apply", &mut port).unwrap_err();
    assert!(blocked.to_string().contains("必须先显式核对"));
    assert_eq!((port.admin_checks, port.logins, port.reads), calls);
    assert_eq!(port.updates, ["system"]);

    let reconciled = run.execute("quotas-reconcile", &mut port).unwrap();
    assert_eq!(reconciled["status"], "seed_quotas_reconciled");
    assert_eq!(reconciled["remote_writes"], 0);
    assert_eq!(port.updates, ["system"]);
    assert_eq!(reconciled["confirmed"].as_array().unwrap().len(), 1);
    let first = common::read_bound(&run.backend, &reconciled["confirmed"][0], "首项核对").unwrap();
    assert_eq!(first["target"]["tenant_id"], "system");
    assert_eq!(first["put_attempted"], true);
    assert_eq!(first["api_response_proven"], false);
    assert!(first["evidence"].get("api-response").is_none());
    let incomplete = super::evidence(&run.backend, &run.run, &run.request, None).unwrap_err();
    assert!(incomplete.to_string().contains("尚未覆盖全部十一租户"));

    let applied = run.execute("quotas-apply", &mut port).unwrap();
    assert_eq!(port.updates, tenants());
    assert_eq!(applied["confirmed"][0], reconciled["confirmed"][0]);
    for confirmation in run.confirmations(&applied).into_iter().skip(1) {
        assert_eq!(confirmation["put_attempted"], true);
        assert_eq!(confirmation["api_response_proven"], true);
    }
    assert!(!run.attempt(2).exists());
}

#[test]
fn lost_put_followed_by_a_rename_rejects_reconciliation_and_never_retries() {
    let run = Run::new();
    let mut port = Fake::all_pending();
    run.execute("quotas-plan", &mut port).unwrap();
    port.reply = Reply::MissingAfter;
    let lost = run.execute("quotas-apply", &mut port).unwrap_err();
    assert_eq!(lost.to_string(), "模拟未知 PUT");
    assert_eq!(port.quotas["system"], 200);
    let attempt = run.attempt(1);
    let intent = common::binding(&attempt.join("intent.json")).unwrap();
    assert!(!attempt.join("api-response.json").exists());
    port.reply = Reply::Normal;
    port.renamed_system = true;
    let mismatch = run.execute("quotas-reconcile", &mut port).unwrap_err();
    assert!(mismatch.to_string().contains("既非完整前像也非完整后像"));
    let proof = document::read(&attempt.join("reconcile-0004.json")).unwrap();
    assert_eq!(proof["state"], "mismatch");
    assert_eq!(proof["intent"], intent);
    let observed = common::read_bound(&run.backend, &proof["observed"], "改名后的观察").unwrap();
    assert_eq!(observed["tenant"]["data"]["name"], "变化");
    assert_eq!(observed["tenant"]["data"]["max_users"], 200);
    let calls = (port.admin_checks, port.logins, port.reads);
    let blocked = run.execute("quotas-apply", &mut port).unwrap_err();
    assert!(blocked.to_string().contains("禁止新写入"));
    assert_eq!((port.admin_checks, port.logins, port.reads), calls);
    assert_eq!(port.updates, ["system"]);
    assert_eq!(
        common::binding(&attempt.join("intent.json")).unwrap(),
        intent
    );
    assert!(!attempt.join("confirmed.json").exists());
    assert!(!run.attempt(2).exists());
}

#[test]
fn wrong_put_subject_leaves_the_original_intent_unknown_without_retry() {
    let run = Run::new();
    let mut port = Fake::all_pending();
    run.execute("quotas-plan", &mut port).unwrap();
    port.reply = Reply::WrongSubject;
    let error = run.execute("quotas-apply", &mut port).unwrap_err();
    assert!(error.to_string().contains("必须保持登记的系统管理员"));
    assert_eq!(port.quotas["system"], 200);
    let attempt = run.attempt(1);
    let intent = common::binding(&attempt.join("intent.json")).unwrap();
    let response = common::binding(&attempt.join("api-response.json")).unwrap();
    let value = common::read_bound(&run.backend, &response, "错误主体的响应").unwrap();
    assert_eq!(value["authorization"]["subject_id"], "999");
    assert_eq!(value["response"]["data"], port.tenant("system"));
    port.reply = Reply::Normal;
    let calls = (port.admin_checks, port.logins, port.reads);
    let blocked = run.execute("quotas-apply", &mut port).unwrap_err();
    assert!(blocked.to_string().contains("必须先显式核对"));
    assert_eq!((port.admin_checks, port.logins, port.reads), calls);
    assert_eq!(port.updates, ["system"]);
    assert_eq!(
        common::binding(&attempt.join("intent.json")).unwrap(),
        intent
    );
    assert_eq!(
        common::binding(&attempt.join("api-response.json")).unwrap(),
        response
    );
    assert!(!attempt.join("confirmed.json").exists());
    assert!(!run.attempt(2).exists());
}

#[test]
fn guard_failure_after_put_observation_requires_readonly_reconcile_before_remaining_writes() {
    let run = Run::new();
    let mut port = Fake::all_pending();
    run.execute("quotas-plan", &mut port).unwrap();
    let attempt = run.attempt(1);
    let observed_path = attempt.join("observed-0003.json");
    port.fail_on_observation = Some(observed_path.clone());
    let error = run.execute("quotas-apply", &mut port).unwrap_err();
    assert!(error.to_string().contains("观察已落盘、确认前守卫失败"));
    assert_eq!(port.updates, ["system"]);
    assert!(!attempt.join("confirmed.json").exists());
    let response = common::binding(&attempt.join("api-response.json")).unwrap();
    let observation = common::binding(&observed_path).unwrap();
    assert_eq!(
        document::read(&observed_path).unwrap(),
        observed("system", 200)
    );
    port.fail_on_observation = None;
    let reconciled = run.execute("quotas-reconcile", &mut port).unwrap();
    assert_eq!(reconciled["remote_writes"], 0);
    assert_eq!(port.updates, ["system"]);
    assert_eq!(reconciled["confirmed"].as_array().unwrap().len(), 1);
    let first = common::read_bound(&run.backend, &reconciled["confirmed"][0], "首项核对").unwrap();
    assert_eq!(first["put_attempted"], true);
    assert_eq!(first["api_response_proven"], false);
    assert!(first["evidence"].get("api-response").is_none());
    assert_eq!(
        first["evidence"]["reconcile"],
        common::binding(&attempt.join("reconcile-0004.json")).unwrap()
    );
    let applied = run.execute("quotas-apply", &mut port).unwrap();
    assert_eq!(port.updates, tenants());
    assert_eq!(applied["confirmed"][0], reconciled["confirmed"][0]);
    assert_eq!(run.confirmations(&applied).len(), 11);
    assert_eq!(
        common::binding(&attempt.join("api-response.json")).unwrap(),
        response
    );
    assert_eq!(common::binding(&observed_path).unwrap(), observation);
    assert!(!run.attempt(2).exists());
}

#[test]
fn interrupted_readonly_observation_resumes_in_a_new_attempt_without_put() {
    let run = Run::new();
    let mut port = Fake::new();
    port.quotas.insert("system".into(), 200);
    let planned = run.execute("quotas-plan", &mut port).unwrap();
    let plan = common::read_bound(&run.backend, &planned["plan"], "只读计划").unwrap();
    let item = &plan["actions"][0];
    assert_eq!(item["target"]["tenant_id"], "system");
    assert_eq!(item["before"], item["after"]);
    // 只读路径在保存观察后直接发布确认。单独构造已写观察、尚未发布确认的中断现场。
    let number = state::begin(&run.run, "seed-runtime", "quotas-apply", &json!({}))
        .unwrap()
        .0;
    let output = run.run.join(format!("seed-runtime/attempt-{number:04}"));
    fs::create_dir(&output).unwrap();
    document::write_new(&output.join("authentication.json"), &auth()).unwrap();
    let first = run.attempt(1);
    fs::create_dir_all(&first).unwrap();
    let before = first.join("before.json");
    let observation = first.join(format!("observed-{number:04}.json"));
    document::write_new(&before, &item["observed"]).unwrap();
    document::write_new(&observation, &item["observed"]).unwrap();
    let original = [
        common::binding(&before).unwrap(),
        common::binding(&observation).unwrap(),
    ];
    state::finish(&run.run, number, None, Some("Interrupted")).unwrap();
    let resumed = run.execute("quotas-apply", &mut port).unwrap();
    assert!(port.updates.is_empty());
    for confirmation in run.confirmations(&resumed) {
        assert_eq!(confirmation["put_attempted"], false);
        assert_eq!(confirmation["api_response_proven"], false);
    }
    assert_eq!(
        resumed["confirmed"][0],
        common::binding(&run.attempt(2).join("confirmed.json")).unwrap()
    );
    assert!(!first.join("confirmed.json").exists());
    assert!(!first.join("intent.json").exists());
    assert!(!run.attempt(2).join("intent.json").exists());
    assert_eq!(
        [
            common::binding(&before).unwrap(),
            common::binding(&observation).unwrap()
        ],
        original
    );
}

#[test]
fn unknown_put_requires_reconcile_before_any_apply_login_and_after_is_never_replayed() {
    let run = Run::new();
    let mut port = Fake::new();
    run.execute("quotas-plan", &mut port).unwrap();
    port.reply = Reply::MissingAfter;
    assert!(run.execute("quotas-apply", &mut port).is_err());
    let intent = fs::read(run.attempt(1).join("intent.json")).unwrap();
    assert!(!run.attempt(1).join("confirmed.json").exists());
    let calls = (port.admin_checks, port.logins);
    assert!(run.execute("quotas-apply", &mut port).is_err());
    assert_eq!((port.admin_checks, port.logins), calls);

    let reconciled = run.execute("quotas-reconcile", &mut port).unwrap();
    assert_eq!(reconciled["remote_writes"], 0);
    let confirmation = document::read(&run.attempt(1).join("confirmed.json")).unwrap();
    assert_eq!(confirmation["put_attempted"], true);
    assert_eq!(confirmation["api_response_proven"], false);
    assert!(confirmation["evidence"].get("reconcile").is_some());
    let applied = run.execute("quotas-apply", &mut port).unwrap();
    assert_eq!(applied["status"], "seed_quotas_verified");
    assert_eq!(applied["confirmed"].as_array().unwrap().len(), 11);
    let proof = super::evidence(&run.backend, &run.run, &run.request, None).unwrap();
    assert_eq!(proof["confirmed"], applied["confirmed"]);
    assert_eq!(port.updates, ["system"]);
    assert_eq!(
        fs::read(run.attempt(1).join("intent.json")).unwrap(),
        intent
    );
    assert!(!run.attempt(2).exists());
}

#[test]
fn reconciled_before_allows_only_new_attempt_and_plan_replay_keeps_exact_raw_plan() {
    let run = Run::new();
    let mut port = Fake::new();
    let first = run.execute("quotas-plan", &mut port).unwrap();
    let path = run.run.join("seed-runtime/quota-plan.json");
    let raw = fs::read(&path).unwrap();
    assert_eq!(run.execute("quotas-plan", &mut port).unwrap(), first);
    assert_eq!(fs::read(&path).unwrap(), raw);
    assert!(port.updates.is_empty());
    port.reply = Reply::MissingBefore;
    assert!(run.execute("quotas-apply", &mut port).is_err());
    let old_intent = fs::read(run.attempt(1).join("intent.json")).unwrap();
    let calls = (port.admin_checks, port.logins, port.reads);
    let blocked = run.execute("quotas-apply", &mut port).unwrap_err();
    assert!(blocked.to_string().contains("必须先显式核对"));
    assert_eq!((port.admin_checks, port.logins, port.reads), calls);
    assert_eq!(port.updates, ["system"]);
    assert!(!run.attempt(2).exists());
    let result = run.execute("quotas-reconcile", &mut port).unwrap();
    assert_eq!(result["status"], "seed_quotas_reconciled");
    assert_eq!(result["confirmed"], json!([]));
    assert!(!run.attempt(1).join("confirmed.json").exists());
    port.reply = Reply::Normal;
    let result = run.execute("quotas-apply", &mut port).unwrap();
    assert_eq!(result["status"], "seed_quotas_verified");
    assert_eq!(port.updates, ["system", "system"]);
    let proof = super::evidence(&run.backend, &run.run, &run.request, None).unwrap();
    assert_eq!(proof["confirmed"], result["confirmed"]);
    assert_eq!(
        fs::read(run.attempt(1).join("intent.json")).unwrap(),
        old_intent
    );
    let confirm = document::read(&run.attempt(2).join("confirmed.json")).unwrap();
    assert_eq!(confirm["api_response_proven"], true);
    let mut attempts = fs::read_dir(run.attempt(1).parent().unwrap())
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .collect::<Vec<_>>();
    attempts.sort();
    assert_eq!(attempts, [run.attempt(1), run.attempt(2)]);
}

#[test]
fn mismatched_observation_is_saved_and_cannot_unlock_apply() {
    let run = Run::new();
    let mut port = Fake::new();
    run.execute("quotas-plan", &mut port).unwrap();
    port.reply = Reply::MissingBefore;
    assert!(run.execute("quotas-apply", &mut port).is_err());
    port.quotas.insert("system".into(), 30);
    assert!(run.execute("quotas-reconcile", &mut port).is_err());
    let receipt = document::read(&run.attempt(1).join("reconcile-0004.json")).unwrap();
    assert_eq!(receipt["state"], "mismatch");
    assert!(run.attempt(1).join("observed-0004.json").exists());
    let logins = port.logins;
    assert!(run.execute("quotas-apply", &mut port).is_err());
    assert_eq!(port.logins, logins);
    assert_eq!(port.updates, ["system"]);
}

#[test]
fn reconciled_before_rejects_identical_observation_borrowed_from_another_path() {
    let run = Run::new();
    let mut port = Fake::new();
    run.execute("quotas-plan", &mut port).unwrap();
    port.reply = Reply::MissingBefore;
    let lost = run.execute("quotas-apply", &mut port).unwrap_err();
    assert_eq!(lost.to_string(), "模拟未知 PUT");
    port.reply = Reply::Normal;
    let result = run.execute("quotas-reconcile", &mut port).unwrap();
    assert_eq!(result["remote_writes"], 0);
    let attempt = run.attempt(1);
    let path = attempt.join("reconcile-0004.json");
    let mut receipt = document::read(&path).unwrap();
    assert_eq!(receipt["state"], "before");
    let observed = attempt.join("observed-0004.json");
    assert_eq!(receipt["observed"], common::binding(&observed).unwrap());
    let borrowed = run.run.join("borrowed.json");
    fs::copy(&observed, &borrowed).unwrap();
    let binding = common::binding(&borrowed).unwrap();
    assert_eq!(binding["sha256"], receipt["observed"]["sha256"]);
    receipt["observed"] = binding;
    document::write_replace(&path, &receipt).unwrap();

    let calls = (port.admin_checks, port.logins, port.reads);
    let blocked = run.execute("quotas-apply", &mut port).unwrap_err();
    assert!(blocked.to_string().contains("同次意图的原完整前像"));
    assert_eq!((port.admin_checks, port.logins, port.reads), calls);
    assert_eq!(port.updates, ["system"]);
    assert!(!run.attempt(2).exists());
    assert_eq!(document::read(&path).unwrap(), receipt);
}
