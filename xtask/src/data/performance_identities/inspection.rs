//! 复用共享运行来源核验；身份数据库检查全部使用原生只读连接。
use super::plan::{self, array, text};
use crate::{
    Result,
    devex::{
        job_evidence::protocol::Session,
        runtime_native::{mysql::Mysql, process::Cancellation},
    },
    recovery::clone::native::post_process,
};
use serde_json::{Value, json};
use std::{
    path::{Path, PathBuf},
    time::Duration,
};

#[path = "inspection/user_create.rs"]
mod user_create;
pub(super) use user_create::{observe_activated_user, observe_created_user};

pub(super) const QUOTA_PHASE: &str = "quota";

pub(super) struct DepartmentApi(VerifiedApi);

#[derive(Clone)]
pub(super) struct VerifiedApi {
    coordinator: PathBuf,
    run: PathBuf,
    attempt: u64,
    proof: Value,
    read: ApiProofReader,
}

pub(crate) type ApiProofReader = fn(&Path, &Path, u64, &Value) -> Result<Option<Value>>;

impl DepartmentApi {
    /// 只由已授权的部门子进程建立，保持身份计划和私有配置的原始绑定。
    pub(super) fn select(
        coordinator: &Path,
        run: &Path,
        attempt: u64,
        plan: &Value,
    ) -> Result<Option<Self>> {
        let product = Path::new(text(&plan["environment"], "backend_dir")?);
        let environment = plan::load(plan, product)?;
        Ok(VerifiedApi::select(
            coordinator,
            run,
            attempt,
            &environment,
            post_process::department_api_proof,
        )?
        .map(Self))
    }

    pub(super) fn into_verified(self) -> VerifiedApi {
        self.0
    }
}

impl VerifiedApi {
    pub(super) fn select_identity(
        coordinator: &Path,
        run: &Path,
        attempt: u64,
        environment: &Value,
    ) -> Result<Option<Self>> {
        Self::select(
            coordinator,
            run,
            attempt,
            environment,
            post_process::identity_verification_api_proof,
        )
    }

    pub(super) fn select(
        coordinator: &Path,
        run: &Path,
        attempt: u64,
        environment: &Value,
        read: ApiProofReader,
    ) -> Result<Option<Self>> {
        let proof = read(coordinator, run, attempt, environment)?;
        Ok(proof.map(|proof| Self {
            coordinator: coordinator.to_owned(),
            run: run.to_owned(),
            attempt,
            proof,
            read,
        }))
    }

    pub(super) fn observe(&self, environment: &Value) -> Result<Value> {
        let observed = (self.read)(&self.coordinator, &self.run, self.attempt, environment)?;
        self.require_same(observed)
    }

    fn require_same(&self, observed: Option<Value>) -> Result<Value> {
        let observed = observed.ok_or("已绑定的 API 后继不再可用")?;
        if observed != self.proof {
            return Err("API 后继运行合同或进程身份变化".into());
        }
        Ok(observed)
    }
}

pub(super) fn inspect(
    plan: &Value,
    phase: &str,
    api: Option<&VerifiedApi>,
) -> Result<(Value, PathBuf)> {
    inspect_with_admin(plan, phase, api, None)
}

/// 仅接受原激活链已验主体；控制库归属、系统账号和配额前像共用只读事务。
pub(super) fn measurement_admin(plan: &Value, subject_id: &str) -> Result<Value> {
    let subject = json!(subject_id);
    let id = super::state::id(&subject)?.parse::<i64>()?;
    if !plan["environment"]["runtime"]["restore_receipt"].is_object() {
        return Err("测量管理员必须绑定独立恢复副本".into());
    }
    let (observed, _) = inspect_with_admin(plan, QUOTA_PHASE, None, Some(id))?;
    Ok(json!({"subject_id":subject,"scope_id":observed["scope_id"],
        "server_uuid":observed["server_uuid"],"api_process":observed["api_process"],
        "tenants":observed["tenants"]}))
}

fn inspect_with_admin(
    plan: &Value,
    phase: &str,
    api: Option<&VerifiedApi>,
    admin: Option<i64>,
) -> Result<(Value, PathBuf)> {
    if !matches!(phase, "apply" | "verify" | QUOTA_PHASE) || (api.is_some() && phase != "verify") {
        return Err("身份环境检查阶段无效".into());
    }
    let backend = Path::new(text(&plan["environment"], "backend_dir")?);
    let private = plan::load(plan, backend)?;
    let environment = &private;
    if api.is_some() && environment["runtime"].get("restore_receipt").is_some() {
        return Err("独立测量身份不能使用种子 API 后继".into());
    }
    let proof = match api {
        Some(api) => api.observe(environment)?,
        None => runtime_proof(environment)?,
    };
    let directory = PathBuf::from(text(&proof["runtime"], "api_config_dir")?);
    let table = crate::rate_limit::load_app_table(backend, Some(&directory), "test")
        .map_err(|error| error.message().to_owned())?;
    let table = serde_json::to_value(table)?;
    bindings(environment, &table)?;
    let database = &environment["database"];
    let mut control = open(database, &database["control"])?;
    let result: Result<Vec<Value>> = (|| {
        ownership(&mut control, &database["control"], environment, "control")?;
        if let Some(id) = admin {
            let schema = text(&database["control"], "database")?;
            let users = control
                .query(&format!(
                    "SELECT JSON_OBJECT('subject_id',CAST(id AS CHAR),'tenant_id',tenant_id,
                    'username',username,'status',status,'del_flag',del_flag)
                 FROM `{schema}`.sys_user WHERE tenant_id='system' AND id={id}"
                ))
                .map_err(|_| "独立测量副本系统管理员只读查询失败")?;
            match_admin(&users, id, &environment["system_admin"])?;
            let conflicts = control
                .query(&pending_identity_sql(schema, array(&plan["groups"])?)?)
                .map_err(|_| "独立测量身份冲突只读查询失败")?;
            if conflicts.as_slice() != [json!({"roles":0,"users":0})] {
                return Err("独立测量身份角色或用户名已出现，拒绝采集新配额计划".into());
            }
        }
        let mut rows = Vec::new();
        for group in array(&plan["groups"])? {
            let found = control
                .query(&quota_sql(
                    text(&database["control"], "database")?,
                    text(group, "tenant_id")?,
                ))
                .map_err(|_| "身份租户配额只读查询失败")?;
            let [row] = found.as_slice() else {
                return Err("身份租户配额记录缺失或重复".into());
            };
            quota(row, group, environment, phase)?;
            rows.push(json!({"slot":group["slot"],"tenant":row}));
        }
        Ok(rows)
    })();
    let closed = control.close().map_err(|_| "身份控制库只读会话关闭失败");
    let tenants = result?;
    closed?;
    for target in array(&database["targets"])? {
        let mut session = open(database, &target["connection"])?;
        let result = ownership(
            &mut session,
            &target["connection"],
            environment,
            "tenant-data",
        );
        let closed = session.close().map_err(|_| "身份目标库只读会话关闭失败");
        result?;
        closed?;
    }
    if private != plan::load(plan, backend)? {
        return Err("身份环境检查期间来源变化".into());
    }
    if let Some(api) = api {
        api.observe(environment)?;
    }
    if admin.is_some() && runtime_proof(environment)? != proof {
        return Err("系统管理员核验期间测量副本代次发生变化".into());
    }
    Ok((
        json!({
            "scope_id": environment["scope_id"],
            "server_uuid": database["server_uuid"],
            "api_process": proof["api_process"],
            "tenants": tenants
        }),
        directory,
    ))
}
fn pending_identity_sql(schema: &str, groups: &[Value]) -> Result<String> {
    let literal = |value: &str| format!("CONVERT(X'{}' USING utf8mb4)", hex::encode(value));
    let mut roles = Vec::new();
    let mut users = Vec::new();
    for group in groups {
        let tenant = literal(text(group, "tenant_id")?);
        roles.push(format!("({tenant},{})", literal(text(group, "role_code")?)));
        for user in array(&group["users"])? {
            users.push(format!("({tenant},{})", literal(text(user, "username")?)));
        }
    }
    if roles.len() != 11 || users.len() != 200 {
        return Err("独立测量身份必须覆盖 11 组角色及 200 个用户名".into());
    }
    Ok(format!(
        "SELECT JSON_OBJECT(
        'roles',(SELECT COUNT(*) FROM `{schema}`.sys_role WHERE (tenant_id,code) IN ({})),
        'users',(SELECT COUNT(*) FROM `{schema}`.sys_user WHERE (tenant_id,username) IN ({})))",
        roles.join(","),
        users.join(",")
    ))
}

fn match_admin(users: &[Value], id: i64, admin: &Value) -> Result<()> {
    let [row] = users else {
        return Err("测量副本系统管理员缺失或重复".into());
    };
    if admin["tenant_id"] != "system"
        || row["tenant_id"] != "system"
        || super::state::id(&row["subject_id"])?.parse::<i64>()? != id
        || row["username"] != text(admin, "username")?
        || row["status"] != "1"
        || row["del_flag"] != "0"
    {
        return Err("测量副本系统管理员与原主体、计划账号或有效状态不一致".into());
    }
    Ok(())
}

fn runtime_proof(environment: &Value) -> Result<Value> {
    let backend = Path::new(text(environment, "backend_dir")?);
    if environment["runtime"].get("restore_receipt").is_some() {
        return crate::recovery::runtime::performance::identity_proof(backend, environment);
    }
    let request = json!({
        "backend": backend,
        "directory": environment["runtime"]["directory"],
        "scope_id": environment["scope_id"],
        "api_url": environment["api_url"]
    });
    post_process::runtime_proof(&request)
}

fn open(database: &Value, control: &Value) -> Result<Mysql> {
    let mut session = Mysql::open(
        &json!({"control":control,"mysql_client":database["mysql_client"]}),
        Cancellation::default(),
        Duration::from_secs(15),
    )
    .map_err(|_| "身份只读 MySQL 连接失败；检查绑定文件的连接、客户端及 TLS")?;
    session
        .query("SET SESSION TRANSACTION READ ONLY; START TRANSACTION READ ONLY")
        .map_err(|_| "身份只读事务未建立")?;
    Ok(session)
}
fn ownership(
    session: &mut impl Session,
    connection: &Value,
    environment: &Value,
    kind: &str,
) -> Result<()> {
    let schema = text(connection, "database")?;
    let scope = text(environment, "scope_id")?;
    let statement = format!(
        "SELECT JSON_OBJECT('server_uuid',@@server_uuid,'scope_id',scope_id,'marker',marker)
         FROM `{schema}`.ryframe_resource_ownership WHERE resource_kind='{kind}'"
    );
    let rows = session
        .query(&statement)
        .map_err(|_| "身份资源 ownership 读取失败")?;
    let [row] = rows.as_slice() else {
        return Err("身份资源 ownership 缺失或重复".into());
    };
    if row["server_uuid"] != environment["database"]["server_uuid"]
        || row["scope_id"] != scope
        || row["marker"] != format!("ryframe-owner:v1:{scope}:{kind}")
    {
        return Err("身份资源 ownership 或服务器 UUID 不匹配".into());
    }
    Ok(())
}
pub(super) fn bindings(environment: &Value, table: &Value) -> Result<()> {
    if table["scope_id"] != environment["scope_id"] {
        return Err("身份 scope 与文件配置不同".into());
    }
    let control = &environment["database"]["control"];
    for key in [
        "host", "port", "database", "username", "password", "tls_mode",
    ] {
        if control[key] != table["database"]["primary"][key] {
            return Err("身份控制库连接与已绑定运行配置不同".into());
        }
    }
    let frontend = url::Url::parse(text(environment, "frontend_url")?)?
        .origin()
        .ascii_serialization();
    if table["cors"]["allow_origins"] != json!([frontend]) {
        return Err("身份前端原点与已绑定 CORS 配置不同".into());
    }
    let empty = json!([]);
    let targets = array(table["tenant_data"].get("targets").unwrap_or(&empty))?;
    for declared in array(&environment["database"]["targets"])? {
        let actual = targets
            .iter()
            .find(|target| target["key"] == declared["key"]);
        if declared["key"] == "shared-control" {
            if declared["mode"] != "shared"
                || declared["connection"] != *control
                || actual
                    .is_some_and(|target| target["kind"] != "control" || target["mode"] != "shared")
            {
                return Err("身份控制库目标配置不匹配".into());
            }
            continue;
        }
        let actual = actual.ok_or("身份目标未登记在运行配置中")?;
        if actual["kind"] != "mysql" || actual["mode"] != declared["mode"] {
            return Err("身份目标模式或类型不同".into());
        }
        for key in [
            "host", "port", "database", "username", "password", "tls_mode",
        ] {
            if actual[key] != declared["connection"][key] {
                return Err("身份目标连接与运行配置不同".into());
            }
        }
        if ["tls_ca", "tls_client_cert", "tls_client_key"]
            .iter()
            .any(|key| actual[*key].as_str().is_some_and(|value| !value.is_empty()))
        {
            return Err("身份目标尚不接受未绑定的独立 TLS 文件".into());
        }
    }
    Ok(())
}
fn quota_sql(schema: &str, tenant: &str) -> String {
    format!(
        "SELECT JSON_OBJECT(
            'tenant_id',t.tenant_id,'status',t.status,
            'max_users',t.max_users,'max_roles',t.max_roles,
            'users',(SELECT COUNT(*) FROM `{schema}`.sys_user u
                WHERE u.tenant_id=t.tenant_id AND u.del_flag='0'),
            'roles',(SELECT COUNT(*) FROM `{schema}`.sys_role r
                WHERE r.tenant_id=t.tenant_id AND r.del_flag='0'),
            'target_key',p.current_target_key,'placement_state',p.state)
         FROM `{schema}`.sys_tenant t
         LEFT JOIN `{schema}`.sys_tenant_data_placement p ON p.tenant_id=t.tenant_id
         WHERE t.tenant_id='{tenant}'"
    )
}
pub(super) fn quota(row: &Value, group: &Value, environment: &Value, phase: &str) -> Result<()> {
    let quotas = &environment["quota"];
    let kind = text(group, "kind")?;
    let maximum = super::measurement_quota::maximum(environment, group)?;
    let required = if phase == "apply" {
        group["count"].as_u64().ok_or("身份组计数无效")?
    } else {
        0
    } + if kind == "tenant" {
        quotas["import_headroom_per_tenant"]
            .as_u64()
            .ok_or("导入余量无效")?
    } else {
        0
    };
    let users = row["users"].as_u64().ok_or("实际用户计数无效")?;
    let roles = row["roles"].as_u64().ok_or("实际角色计数无效")?;
    let role_max = row["max_roles"].as_u64().ok_or("实际角色配额无效")?;
    let current_maximum = row["max_users"].as_u64();
    let limits_match = if phase == QUOTA_PHASE {
        // 配额流程自己对照真实前像与计划目标，仅在已确认的应用阶段增加配额。
        current_maximum.is_some_and(|value| value > 0)
    } else {
        current_maximum == Some(maximum)
    };
    if row["tenant_id"] != group["tenant_id"]
        || row["status"] != "enabled"
        || !limits_match
        || maximum
            .checked_sub(users)
            .is_none_or(|space| space < required)
        || (phase == "apply" && role_max > 0 && roles >= role_max)
    {
        return Err("实际租户、用户或角色配额与计划不同".into());
    }
    if kind == "tenant" {
        let tenant = array(&environment["tenants"])?
            .iter()
            .find(|tenant| tenant["slot"] == group["slot"])
            .ok_or("租户放置映射缺失")?;
        if row["target_key"] != tenant["target_key"] || row["placement_state"] != "active" {
            return Err("租户放置目标或状态不同".into());
        }
    }
    Ok(())
}

#[cfg(test)]
#[test]
fn measurement_conflicts_require_every_role_and_username() {
    let mut groups = (0..=10)
        .map(|i| {
            json!({"tenant_id":format!("tenant-{i}"),"role_code":"dv-fixture",
       "users":vec![json!({"username":"fixture-user"});if i==0{100}else{10}]})
        })
        .collect::<Vec<_>>();
    let query = pending_identity_sql("fixture", &groups).unwrap();
    assert_eq!(
        query.matches(hex::encode("dv-fixture").as_str()).count(),
        11
    );
    assert_eq!(
        query.matches(hex::encode("fixture-user").as_str()).count(),
        200
    );
    assert!(!query.contains("del_flag"));
    groups[5]["users"].as_array_mut().unwrap().pop();
    assert!(pending_identity_sql("fixture", &groups).is_err());
}

#[cfg(test)]
#[test]
fn independent_admin_requires_one_enabled_original_system_subject() -> Result<()> {
    let admin = json!({"tenant_id":"system","username":"admin"});
    let user = json!({"subject_id":"17","tenant_id":"system","username":"admin","status":"1","del_flag":"0"});
    match_admin(std::slice::from_ref(&user), 17, &admin)?;
    assert!(match_admin(&[], 17, &admin).is_err());
    assert!(match_admin(&[user.clone(), user.clone()], 17, &admin).is_err());
    for (key, value) in [
        ("subject_id", "18"),
        ("tenant_id", "tenant-01"),
        ("username", "other"),
        ("status", "0"),
        ("status", "must_reset_password"),
        ("del_flag", "2"),
    ] {
        let mut changed = user.clone();
        changed[key] = json!(value);
        assert!(match_admin(&[changed], 17, &admin).is_err());
    }
    assert!(measurement_admin(&json!({}), "17").is_err());
    assert!(
        measurement_admin(
            &json!({"environment":{"runtime":{"restore_receipt":{}}}}),
            "017"
        )
        .is_err()
    );
    Ok(())
}

#[cfg(test)]
#[test]
fn api_successor_requires_the_same_proof_and_the_read_only_inspection_phase() -> Result<()> {
    let proof = json!({"runtime":{"scope_id":"fixture"},"api_process":{"pid":31,"started":"40"}});
    let api = VerifiedApi {
        coordinator: PathBuf::new(),
        run: PathBuf::new(),
        attempt: 51,
        proof: proof.clone(),
        read: post_process::department_api_proof,
    };
    assert_eq!(api.require_same(Some(proof.clone()))?, proof);
    assert!(api.require_same(None).is_err());
    let mut reused_pid = proof.clone();
    reused_pid["api_process"]["started"] = json!("41");
    assert!(api.require_same(Some(reused_pid)).is_err());
    let mut changed_contract = proof;
    changed_contract["runtime"]["scope_id"] = json!("other");
    assert!(api.require_same(Some(changed_contract)).is_err());
    for phase in ["apply", QUOTA_PHASE] {
        assert_eq!(
            inspect(&Value::Null, phase, Some(&api))
                .unwrap_err()
                .to_string(),
            "身份环境检查阶段无效"
        );
    }
    Ok(())
}
