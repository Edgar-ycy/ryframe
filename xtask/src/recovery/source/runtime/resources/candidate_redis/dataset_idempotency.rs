//! 核对原数据准备短期幂等响应的请求指纹、岗位结果及原绝对期限。
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
};

use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::{
    Result,
    recovery::{
        clone::native::{json as document, target_verify::redis::Client},
        inputs::document as inputs,
        source::evidence::reference_workflow::DatasetProof,
    },
};

const PREFIX: &str = "v0.7:idempotency:";

impl crate::recovery::source::evidence::VerifiedCandidateRuntime {
    /// 仅从已封口原代次取证，调用方另行对照测量副本控制库及登录主体。
    pub(in crate::recovery) fn measurement_admin(&self, username: &str) -> Result<Value> {
        let backend = &self.admission.backend;
        let execution = &self.admission.runtime.execution;
        let proof = &self.admission.dataset;
        let plan = &proof.plan.value;
        let dataset = &proof.dataset.value;
        let actor = system_actor(plan, dataset, username)?;
        let scope = document::text(&plan["source"]["scope_id"], "原数据准备 scope")?;
        let dir = proof.dataset.path.parent().ok_or("原数据准备目录缺失")?;
        let (_, before) = inputs::bound_file(backend, &self.receipt["before"], "原候选前像")?;
        let verification = before
            .path
            .parent()
            .and_then(Path::parent)
            .ok_or("原验证目录缺失")?;
        if before.path != verification.join("before/image.json") {
            return Err("原候选前像路径不属于受验代次".into());
        }
        let audit = inputs::read(
            &verification.join("audit/dataset-redis-expiry.json"),
            backend,
            "原数据激活审计",
        )?;
        super::verify_saved(
            &audit.value,
            execution,
            proof,
            &before.value["image"]["storage"]["redis"],
        )?;
        let (subject, papers) = activation(execution, dir, plan, actor, scope, 0)?;
        let bindings = papers.each_ref().map(inputs::binding);
        let saved = document::array(&audit.value["activations"], "原激活审计绑定")?;
        if saved.get(..3) != Some(bindings.as_slice()) {
            return Err("系统管理员激活三份原件与受验审计不同".into());
        }
        proof.check()?;
        for paper in &papers {
            paper.assert_unchanged()?;
        }
        before.assert_unchanged()?;
        audit.assert_unchanged()?;
        Ok(json!({"subject_id":subject,"activations":bindings}))
    }
}

fn system_actor<'a>(plan: &Value, dataset: &'a Value, username: &str) -> Result<&'a Value> {
    let admin = &plan["dataset"]["admin"];
    let tenants = document::array(&dataset["tenants"], "原数据准备租户")?;
    let actor = tenants.first().ok_or("原数据准备缺少系统组")?;
    if username.trim().is_empty()
        || admin["tenant_id"] != "system"
        || admin["username"] != username
        || tenants.len() != 11
        || actor["tenant_id"] != "system"
        || actor["username"] != username
        || tenants[1..]
            .iter()
            .any(|other| other["tenant_id"] == "system")
        || dataset["source_scope_id"] != plan["source"]["scope_id"]
    {
        return Err("原数据集第零组与计划或测量系统管理员不一致".into());
    }
    Ok(actor)
}

pub(super) struct Expected {
    pub(super) posts: BTreeMap<String, Value>,
    pub(super) activations: Vec<inputs::Document>,
    pub(super) snapshots: BTreeSet<String>,
}

pub(super) fn expected(
    execution: &Path,
    proof: &DatasetProof,
    namespace: &str,
) -> Result<Expected> {
    let plan = &proof.plan.value;
    let scope = document::text(&plan["source"]["scope_id"], "原数据准备 scope")?;
    let data = &proof.dataset.value;
    let id = document::text(&plan["id"], "原数据准备 ID")?;
    let count = plan["dataset"]["api_validation_posts"]
        .as_u64()
        .filter(|value| (1..=10).contains(value))
        .ok_or("原数据准备 API 岗位数量无效")?;
    let dir = proof
        .dataset
        .path
        .parent()
        .ok_or("原数据准备文件目录缺失")?;
    let saved = document::array(&data["tenants"], "原数据准备租户")?;
    let mut expected = Expected {
        posts: BTreeMap::new(),
        activations: Vec::new(),
        snapshots: BTreeSet::new(),
    };
    for (index, actor) in saved.iter().enumerate() {
        let tenant = document::text(&actor["tenant_id"], "原数据准备幂等租户")?;
        let (user, papers) = activation(execution, dir, plan, actor, scope, index)?;
        expected.activations.extend(papers);
        expected.snapshots.insert(format!(
            "{namespace}authorization:{{{tenant}}}:user:{user}:snapshots:v4"
        ));
        for index in 0..count {
            let code = format!("{id}-{index}");
            let body = json!({"name":format!("恢复样本{index}"),"code":code,"sort":index%1000});
            let sample = document::array(&actor["posts"], "原数据准备岗位记录")?
                .iter()
                .find(|post| post["code"] == body["code"]);
            // 原数据准备公开范围固定为每租户 2 项；如果配置更大，缺少实际回包的项不能认领。
            let sample = sample.ok_or("原数据准备缺少 API 岗位确认样本")?;
            let fingerprint = fingerprint(tenant, &user, &body)?;
            if expected.posts.insert(fingerprint, sample.clone()).is_some() {
                return Err("候选原数据岗位幂等指纹重复".into());
            }
        }
    }
    Ok(expected)
}

fn activation(
    execution: &Path,
    dir: &Path,
    plan: &Value,
    actor: &Value,
    scope: &str,
    index: usize,
) -> Result<(String, [inputs::Document; 3])> {
    let [intent, confirmed, completed] = ["intent", "confirmed", "completed"].map(|kind| {
        inputs::read(
            &dir.join(format!("activation-{index:02}.{kind}.json")),
            execution,
            "原数据激活确认链",
        )
    });
    let [intent, confirmed, completed] = [intent?, confirmed?, completed?];
    let user = document::text(&intent.value["subject_id"], "原激活用户")?;
    if !user
        .parse::<i64>()
        .is_ok_and(|value| value > 0 && value.to_string() == user)
        || intent.value
            != json!({"format_version":1,"kind":"dataset-password-intent",
            "plan_sha256": hash(&serde_json::to_vec(plan)?), "scope_id":scope,
            "tenant_id":actor["tenant_id"],"username":actor["username"],"subject_id":user,
            "administrator_credentials":plan["dataset"]["administrator_credentials"],
            "operation":"put_auth_profile_password"})
        || confirmed.value
            != json!({"format_version":1,"kind":"dataset-password-confirmed",
            "intent_sha256":hash(&serde_json::to_vec(&intent.value)?),"subject_id":user})
        || completed.value
            != json!({"format_version":1,"kind":"dataset-password-activated",
            "intent_sha256":hash(&serde_json::to_vec(&intent.value)?),
            "confirmed_sha256":hash(&serde_json::to_vec(&confirmed.value)?),"subject_id":user})
    {
        return Err("候选数据准备的密码激活确认链不能绑定原主体".into());
    }
    Ok((user.to_owned(), [intent, confirmed, completed]))
}

fn fingerprint(tenant: &str, user: &str, body: &Value) -> Result<String> {
    let body = hash(&serde_json::to_vec(body)?);
    Ok(hash(
        format!("{tenant}\n{user}\nPOST\n/api/v1/system/posts\n{body}").as_bytes(),
    ))
}

fn hash(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

pub(super) fn valid_base(namespace: &str, base: &str) -> bool {
    base.strip_prefix(namespace)
        .and_then(|key| key.strip_prefix(PREFIX))
        .is_some_and(super::super::valid_sha)
}

pub(super) fn pairs(namespace: &str, keys: &BTreeSet<&str>) -> Result<BTreeSet<String>> {
    let mut pairs = BTreeSet::new();
    for key in keys {
        let Some(relative) = key
            .strip_prefix(namespace)
            .and_then(|key| key.strip_prefix(PREFIX))
        else {
            continue;
        };
        let (id, kind) = relative.split_once(':').ok_or("候选幂等键形状无效")?;
        if !super::super::valid_sha(id)
            || !matches!(kind, "meta" | "response")
            || !keys.contains(format!("{namespace}{PREFIX}{id}:meta").as_str())
            || !keys.contains(format!("{namespace}{PREFIX}{id}:response").as_str())
        {
            return Err("候选幂等终态未保留同一摘要的完整两键，不认领该状态".into());
        }
        pairs.insert(format!("{namespace}{PREFIX}{id}"));
    }
    Ok(pairs)
}

pub(super) fn read(
    client: &mut Client,
    base: &str,
    posts: &BTreeMap<String, Value>,
    now: i64,
) -> Result<Option<Value>> {
    let meta = format!("{base}:meta");
    let body = format!("{base}:response");
    let original_expiry = expiry(client, &meta, &body)?;
    if original_expiry == -2 {
        return Ok(None);
    }
    if !(now..=now.saturating_add(300_000)).contains(&original_expiry)
        || client.transaction_command(&["HLEN", &meta])? != 2
        || client.transaction_command(&["HGET", &meta, "state"])? != "completed"
        || !client
            .transaction_command(&["STRLEN", &body])?
            .as_u64()
            .is_some_and(|n| (1..=16_384).contains(&n))
    {
        return Err("候选幂等记录不是受限的原数据写入完成回包".into());
    }
    let fingerprint = client.transaction_command(&["HGET", &meta, "fingerprint"])?;
    let fingerprint = document::text(&fingerprint, "候选幂等原请求指纹")?;
    let expected = posts
        .get(fingerprint)
        .ok_or("候选幂等指纹未对应原数据准备中的岗位写入")?;
    let response = client.transaction_command(&["GET", &body])?;
    let response = document::text(&response, "候选幂等原回包")?;
    check_response(response, expected)?;
    if expiry(client, &meta, &body)? != original_expiry {
        return Err("候选幂等两键在只读记录期间发生变化".into());
    }
    Ok(Some(
        json!({"kind":"idempotency","expires_at_ms":original_expiry,
        "fingerprint":fingerprint,"sha256":hash(response.as_bytes())}),
    ))
}

fn expiry(client: &mut Client, meta: &str, body: &str) -> Result<i64> {
    let original = client
        .transaction_command(&["PEXPIRETIME", meta])?
        .as_i64()
        .ok_or("候选原幂等元数据缺少期限")?;
    if client.transaction_command(&["PEXPIRETIME", body])?.as_i64() != Some(original) {
        return Err("候选幂等元数据和原回包绝对期限不同".into());
    }
    Ok(original)
}

fn check_response(response: &str, expected: &Value) -> Result<()> {
    let cached = document::parse_fragment(response, "候选幂等回包缓存")?;
    document::exact(&cached, &["status", "body", "headers"], "候选幂等缓存")?;
    let status = cached["status"].as_u64().ok_or("候选幂等缓存状态无效")?;
    if !(200..300).contains(&status) {
        return Err("候选幂等缓存不是原成功回包".into());
    }
    let body: Vec<u8> = serde_json::from_value(cached["body"].clone())?;
    let value = document::parse_fragment(std::str::from_utf8(&body)?, "候选岗位幂等缓存正文")?;
    if ["id", "code", "name"]
        .into_iter()
        .any(|key| value["data"][key] != expected[key])
    {
        return Err("候选原幂等回包与原岗位样本不匹配".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn measurement_admin_requires_unique_original_system_slot() {
        let plan = json!({"source":{"scope_id":"source"},"dataset":{"admin":{"tenant_id":"system","username":"admin"}}});
        let mut tenants = vec![plan["dataset"]["admin"].clone()];
        tenants.extend(
            (1..=10).map(|n| json!({"tenant_id":format!("tenant-{n}"),"username":"owner"})),
        );
        let mut dataset = json!({"source_scope_id":"source","tenants":tenants});
        assert!(system_actor(&plan, &dataset, "admin").is_ok());
        assert!(system_actor(&plan, &dataset, "other").is_err());
        dataset["source_scope_id"] = json!("copy");
        assert!(system_actor(&plan, &dataset, "admin").is_err());
        dataset["source_scope_id"] = json!("source");
        dataset["tenants"][1] = plan["dataset"]["admin"].clone();
        assert!(system_actor(&plan, &dataset, "admin").is_err());
        dataset["tenants"][0] = json!({"tenant_id":"tenant-1","username":"owner"});
        assert!(system_actor(&plan, &dataset, "admin").is_err());
    }

    #[test]
    fn candidate_dataset_idempotency_pairs_require_complete_same_digest() -> Result<()> {
        let namespace = "ryframe:{candidate-seed}:";
        let key = format!("{namespace}{PREFIX}{}", "a".repeat(64));
        let meta = format!("{key}:meta");
        let body = format!("{key}:response");
        assert!(pairs(namespace, &BTreeSet::from([meta.as_str()])).is_err());
        assert_eq!(
            pairs(namespace, &BTreeSet::from([meta.as_str(), body.as_str()]))?,
            BTreeSet::from([key])
        );
        Ok(())
    }

    #[test]
    fn candidate_dataset_idempotency_proves_actual_original_result() -> Result<()> {
        let expected = json!({"id":"7","code":"seed-0","name":"恢复样本0"});
        let body = serde_json::to_vec(&json!({"code":200,"data":expected}))?;
        let valid = json!({"status":200,"body":body,"headers":[]}).to_string();
        check_response(&valid, &expected)?;
        assert!(
            check_response(
                &valid,
                &json!({"id":"8","code":"seed-0","name":"恢复样本0"})
            )
            .is_err()
        );
        Ok(())
    }
}
