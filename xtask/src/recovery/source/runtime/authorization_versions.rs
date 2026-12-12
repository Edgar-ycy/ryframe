//! 原控制库的授权版本只读合同。身份和版本输出绑定已登记的业务主体，不采集凭据。
use std::collections::{BTreeMap, BTreeSet};

use serde::Deserialize;
use serde_json::{Value, json};

use super::model;
use crate::{
    Result,
    recovery::{clone::native::json as document, inputs::domain::identifier},
};

#[path = "authorization_versions/evidence.rs"]
mod evidence;
pub(super) use evidence::{capture, capture_candidate, read, read_candidate};

pub(super) type RedisMirrors = BTreeMap<String, String>;

pub(super) struct Captured {
    pub(super) binding: Value,
    rows: Value,
}

impl Captured {
    pub(super) fn candidate_mirrors(
        &self,
        namespace: &str,
        subjects: &Value,
        before: &Value,
    ) -> Result<RedisMirrors> {
        let baseline = document::object(&before["existing"], "候选 Redis 完整前像")?;
        let mut new = self.mirrors(namespace, subjects)?;
        for (key, expected) in &new {
            if let Some(entry) = baseline.get(key)
                && (entry["kind"] != "string"
                    || !entry["expires_at_ms"].is_null()
                    || entry["sha256"] != crate::contract::sha256_hex(expected.as_bytes()))
            {
                return Err("候选 Redis 原授权值与同代控制库证据不同".into());
            }
        }
        new.retain(|key, _| !baseline.contains_key(key));
        Ok(new)
    }

    pub(super) fn mirrors(&self, namespace: &str, subjects: &Value) -> Result<RedisMirrors> {
        let plan = model::cache_plan(&json!({"namespace":namespace,"subjects":subjects}))?;
        let mut mirrors = RedisMirrors::new();
        for (subject, row) in document::array(&plan, "来源授权镜像计划")?
            .iter()
            .zip(document::array(&self.rows, "来源控制库授权版本")?)
        {
            for field in ["tenant_id", "user_id", "user_authorization_version"] {
                if subject[field] != row[field] {
                    return Err("实际登录主体或授权版本与原控制库不同".into());
                }
            }
            for (kind, field) in [
                ("tenant_epoch", "tenant_authorization_epoch"),
                ("user_version", "user_authorization_version"),
            ] {
                let key = document::text(&subject["keys"][kind], "来源授权镜像键")?;
                mirrors.insert(key.to_owned(), row[field].to_string());
            }
        }
        if mirrors.len() != 22 {
            return Err("原控制库必须证明十一主体恰好二十二个授权镜像键".into());
        }
        Ok(mirrors)
    }
}

#[derive(Deserialize)]
struct Subject {
    tenant_id: String,
    username: String,
}

pub(super) struct Query {
    sql: String,
    subjects: Vec<Subject>,
}

impl Query {
    pub(super) fn new(database: &str, tenants: &Value) -> Result<Self> {
        identifier(database)?;
        let subjects: Vec<Subject> = serde_json::from_value(tenants.clone())?;
        let mut unique_tenants = BTreeSet::new();
        if subjects.len() != 11
            || subjects.iter().any(|subject| {
                [&subject.tenant_id, &subject.username]
                    .into_iter()
                    .any(|value| value.is_empty() || value.len() > 255)
                    || !unique_tenants.insert(&subject.tenant_id)
            })
        {
            return Err("来源授权版本查询须绑定十一位不同租户的已登记主体".into());
        }
        // 使用精确字节比较；输入只以十六进制拼入只读查询。
        let selection = subjects
            .iter()
            .map(|subject| {
                let (tenant, user) = subject.hex();
                format!("('{tenant}','{user}')")
            })
            .collect::<Vec<_>>()
            .join(",");
        let sql = format!(
            "SELECT HEX(t.tenant_id),HEX(u.username),CAST(u.id AS CHAR),\
             CAST(t.authorization_epoch AS CHAR),CAST(u.authorization_version AS CHAR) \
             FROM `{database}`.`sys_tenant` t JOIN `{database}`.`sys_user` u \
             ON HEX(u.tenant_id)=HEX(t.tenant_id) \
             WHERE u.del_flag='0' AND (HEX(t.tenant_id),HEX(u.username)) IN ({selection}) \
             ORDER BY HEX(t.tenant_id),HEX(u.username),u.id;"
        );
        Ok(Self { sql, subjects })
    }

    pub(super) fn sql(&self) -> &str {
        &self.sql
    }

    pub(super) fn rows(&self, raw: &str) -> Result<Value> {
        let mut by_subject = BTreeMap::new();
        let mut unique_ids = BTreeSet::new();
        for line in raw.lines() {
            if by_subject.len() == self.subjects.len() {
                return Err("来源授权版本查询返回登记范围外的额外行".into());
            }
            let columns: Vec<_> = line.split('\t').collect();
            let [tenant, user, id, epoch, version] = columns.as_slice() else {
                return Err("来源授权版本行的字段数量不符".into());
            };
            let user_id = positive::<i64>(id)?;
            let epoch = positive::<i32>(epoch)?;
            let version = positive::<i32>(version)?;
            if !unique_ids.insert(user_id)
                || by_subject
                    .insert(
                        (tenant.to_string(), user.to_string()),
                        (user_id, epoch, version),
                    )
                    .is_some()
            {
                return Err("来源授权版本查询返回重复主体".into());
            }
        }
        if by_subject.len() != self.subjects.len() {
            return Err("来源授权版本查询未返回全部十一位且仅限登记主体".into());
        }
        self.subjects
            .iter()
            .map(|subject| {
                let (id, epoch, version) = by_subject
                    .remove(&subject.hex())
                    .ok_or("来源授权版本查询返回的租户或用户超出登记范围")?;
                Ok(
                    json!({"tenant_id":subject.tenant_id,"username":subject.username,
                    "user_id":id.to_string(),"tenant_authorization_epoch":epoch,
                    "user_authorization_version":version}),
                )
            })
            .collect::<Result<Vec<_>>>()
            .map(Value::Array)
    }
}

impl Subject {
    fn hex(&self) -> (String, String) {
        (
            hex::encode_upper(&self.tenant_id),
            hex::encode_upper(&self.username),
        )
    }
}

fn positive<T: std::str::FromStr>(value: &str) -> Result<T> {
    if value.is_empty()
        || value.len() > 19
        || value.starts_with('0')
        || !value.bytes().all(|c| c.is_ascii_digit())
    {
        return Err("来源授权版本查询返回非规范正整数".into());
    }
    value
        .parse()
        .map_err(|_| "来源授权版本查询返回超范围整数".into())
}

#[cfg(test)]
#[path = "../../../../tests/unit/recovery/source/runtime/authorization_versions.rs"]
mod tests;
