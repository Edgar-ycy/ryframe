//! 由同代 SQL 观察派生精确配额输入。只发布新文件，不认领身份账本，也不执行配额写入。
use super::{capture, document, evidence, measurement_plan, plan, private_file, source};
use crate::{
    Result,
    data::performance_identities::measurement_quota,
    local_test_path::{LocalTestPathKind as Kind, validate_local_test_path},
    recovery::{inputs::document::Document, monitoring::execution::ProtectedInputs},
};
use serde_json::{Value, json};
use std::path::Path;

#[cfg(test)]
#[path = "../../../../tests/unit/data/performance_identities/measurement_refine.rs"]
mod tests;

fn bound(root: &Path, binding: &Value) -> Result<Document> {
    let (_, file) = document::bound_file(root, binding, "精确配额原件")?;
    capture::single_file(&file.path)?;
    Ok(file)
}

struct First {
    completed: Document,
    started: Document,
    input: Document,
    environment: Document,
    identity: Document,
    observe: Document,
    sql: Document,
}

impl First {
    fn load(root: &Path, request: &Value) -> Result<Self> {
        let completed = bound(root, &request["first_inputs"])?;
        let value = &completed.value;
        let started = bound(root, &value["started"])?;
        let input = bound(root, &started.value["request"])?;
        let directory = super::decode(&input.value)?;
        let environment = bound(root, &value["environment"])?;
        let identity = bound(root, &value["identity_plan"])?;
        let observe = bound(root, &value["observation_request"])?;
        let sql = bound(root, &request["observation"])?;
        let expected = json!({"format_version":1,"status":"inputs_ready","started":document::binding(&started),
            "environment":document::binding(&environment),"identity_plan":document::binding(&identity),
            "observation_request":document::binding(&observe),"quota":environment.value["quota"]});
        if value != &expected
            || directory.parent() != Some(root.join(".local-tests").as_path())
            || completed.path != directory.join("completed.json")
            || started.path != directory.join("started.json")
            || environment.path != directory.join("environment.json")
            || identity.path != directory.join("plan.json")
            || observe.path != directory.join("observe.json")
            || directory.join("failed.json").try_exists()?
            || started.value
                != json!({"format_version":1,"kind":"measurement-inputs","request":document::binding(&input)})
            || identity.value["configuration"] != document::binding(&environment)
            || observe.value
                != json!({"format_version":1,"driver":root,"identity_plan":document::binding(&identity),
                "original_root":input.value["original_root"],"reserve_plan":input.value["reserve_plan"]})
        {
            return Err("首轮身份输入未完整签收或原始绑定不同".into());
        }
        measurement_plan::decode(&observe.value)?;
        Ok(Self {
            completed,
            started,
            input,
            environment,
            identity,
            observe,
            sql,
        })
    }

    fn files(&self) -> [&Document; 7] {
        [
            &self.completed,
            &self.started,
            &self.input,
            &self.environment,
            &self.identity,
            &self.observe,
            &self.sql,
        ]
    }

    fn check(&self, root: &Path, request: &Document, guard: &ProtectedInputs) -> Result<()> {
        guard.assert_unchanged()?;
        for file in [request, &self.input, &self.environment, &self.observe] {
            capture::private(&file.path)?;
        }
        for file in self.files().into_iter().chain([request]) {
            capture::single_file(&file.path)?;
            file.assert_unchanged()?;
        }
        let scope = plan::text(&self.environment.value, "scope_id")?;
        let claimed = root
            .join(".local-tests")
            .join(format!("measurement-quota-{}", evidence::hash(scope)));
        if claimed.try_exists()?
            || self
                .completed
                .path
                .with_file_name("failed.json")
                .try_exists()?
        {
            return Err("目标已认领身份计划或首轮已登记失败，拒绝派生".into());
        }
        Ok(())
    }

    fn exact(&self, root: &Path) -> Result<Value> {
        let original = &self.environment.value;
        let directory = super::decode(&self.input.value)?;
        if plan::load(&self.identity.value, root).map_err(|_| "首轮私有环境复核失败")? != *original
            || source::project(root, &self.input.value, directory, &original["passwords"])?
                != *original
        {
            return Err("首轮私有环境、凭据或原始代次不符".into());
        }
        // 首轮 SQL 仅由 stdout 提供，不单凭调用者登记的摘要采信。正式命令没有临时时间或执行序号。
        let live = measurement_plan::request(root, &self.observe.path)
            .map_err(|_| "同代只读 SQL 观察失败，未生成精确计划")?;
        project(&self.identity.value, original, &self.sql.value, &live)
    }
}

fn project(identity: &Value, original: &Value, saved: &Value, live: &Value) -> Result<Value> {
    if saved != live
        || saved["status"] != "observed"
        || saved["remote_writes"] != 0
        || saved["authority"]["generation"].is_null()
        || saved["authority"]["scope_id"] != original["scope_id"]
        || saved["authority"]["receipts"]["runtime_receipt"]
            != original["runtime"]["restore_receipt"]
    {
        return Err("首轮 SQL 结果与当前代次完整观察不同".into());
    }
    let targets = measurement_quota::targets(identity)?;
    let rows = plan::array(&saved["observations"])?;
    if targets.len() != 11 || rows.len() != targets.len() {
        return Err("首轮观察必须完整覆盖十一组".into());
    }
    let mut tenants = json!({});
    let mut system = Value::Null;
    let mut changed = false;
    for (i, (target, row)) in targets.iter().zip(rows).enumerate() {
        let slot = plan::text(target, "slot")?;
        let limit =
            measurement_quota::required_limit(target, &row["current_max_users"], &row["users"])?;
        if row["slot"] != slot
            || row["tenant_id"] != target["tenant_id"]
            || row["proposed_max_users"] != limit
        {
            return Err("首轮 SQL 槽位、用量或精确上限不符".into());
        }
        changed |= target["max_users"] != limit;
        if i == 0 {
            system = json!(limit);
        } else {
            tenants[slot] = json!(limit);
        }
    }
    if !changed {
        return Err("首轮各组上限已精确匹配，请直接使用原观察".into());
    }
    let mut exact = original.clone();
    exact["quota"]["system_max_users"] = system;
    exact["quota"]["tenant_max_users"] = tenants;
    measurement_quota::validate_limits(&exact)?;
    Ok(exact)
}

fn output<'a>(root: &Path, request: &'a Value) -> Result<&'a Path> {
    document::exact(
        request,
        &["format_version", "first_inputs", "observation", "output"],
        "精确配额派生请求",
    )?;
    if request["format_version"].as_u64() != Some(1) {
        return Err("精确配额派生请求版本无效".into());
    }
    let path = Path::new(plan::text(request, "output")?);
    if path.parent() != Some(root.join(".local-tests").as_path()) {
        return Err("精确配额输出须为协调根 .local-tests 的全新直接子目录".into());
    }
    validate_local_test_path(path, root, Kind::NewDirectory)?;
    Ok(path)
}

pub(in crate::data::performance_identities) fn generate(root: &Path, path: &Path) -> Result<Value> {
    if std::env::var("APP_ENV").as_deref() != Ok("test") {
        return Err("精确配额输入仅允许 APP_ENV=test".into());
    }
    capture::private(path)?;
    let request = document::read(path, root, "精确配额派生请求")?;
    let directory = output(root, &request.value)?;
    let first = First::load(root, &request.value)?;
    let guard = ProtectedInputs::open(
        first
            .files()
            .into_iter()
            .chain([&request])
            .map(|file| file.path.clone()),
    )?;
    first.check(root, &request, &guard)?;
    capture::create_directory(directory)?;
    let start = capture::record(
        root,
        &directory.join("started.json"),
        &json!({"format_version":1,
        "kind":"measurement-quota-refine","request":document::binding(&request)}),
    )?;
    let result = (|| -> Result<Value> {
        let exact = first.exact(root)?;
        first.check(root, &request, &guard)?;
        let private = private_file(root, &directory.join("environment.json"), &exact)
            .map_err(|_| "精确私有环境发布或回读失败")?;
        let path = directory.join("plan.json");
        plan::write(&private.path, &path, root).map_err(|_| "精确计划生成失败")?;
        let identity = document::read(&path, root, "精确计划")?;
        let outputs =
            ProtectedInputs::open([start.path.clone(), private.path.clone(), path.clone()])?;
        let loaded = plan::load(&identity.value, root).map_err(|_| "精确计划回读失败")?;
        verify_output(&exact, &loaded)?;
        let mut observe = first.observe.value.clone();
        observe["identity_plan"] = document::binding(&identity);
        measurement_plan::decode(&observe)?;
        let saved = private_file(root, &directory.join("observe.json"), &observe)?;
        first.check(root, &request, &guard)?;
        outputs.assert_unchanged()?;
        for file in [&private, &saved] {
            capture::private(&file.path)?;
        }
        for file in [&start, &private, &identity, &saved] {
            capture::single_file(&file.path)?;
            file.assert_unchanged()?;
        }
        let summary = json!({"format_version":1,"status":"exact_inputs_ready","started":document::binding(&start),
            "first_inputs":document::binding(&first.completed),"observation":document::binding(&first.sql),
            "environment":document::binding(&private),"identity_plan":document::binding(&identity),
            "observation_request":document::binding(&saved),"quota":exact["quota"]});
        capture::record(root, &directory.join("completed.json"), &summary)?;
        Ok(summary)
    })();
    if result.is_err() {
        capture::record(
            root,
            &directory.join("failed.json"),
            &json!({"format_version":1,"status":"failed","started":document::binding(&start)}),
        )?;
    }
    result
}

fn verify_output(expected: &Value, actual: &Value) -> Result<()> {
    if actual != expected {
        return Err("精确计划回读存在额外变更或缺少目标上限".into());
    }
    Ok(())
}
