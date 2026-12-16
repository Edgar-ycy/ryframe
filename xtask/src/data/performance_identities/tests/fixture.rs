use super::{
    evidence,
    execution::{Context, IdentitySession},
    plan,
};
use crate::Result;
use serde_json::{Value, json};
use std::{
    cell::RefCell,
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    rc::Rc,
};

pub(crate) struct Fixture {
    pub(crate) directory: PathBuf,
    pub(crate) plan: Value,
    pub(crate) context: FakeContext,
}
impl Fixture {
    pub(crate) fn new() -> Self {
        let backend = crate::workspace::root_dir();
        let directory = backend
            .join(".local-tests")
            .join(format!("identity-native-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(directory.join("runtime")).unwrap();
        fs::write(directory.join("environment.md"), "独立测试").unwrap();
        for name in ["runtime.json", "api.json"] {
            fs::write(directory.join("runtime").join(name), "{}").unwrap();
        }
        let connection = |database| json!({"host":"127.0.0.1","port":3306,"username":"fixture","password":"Fixture-Database!123","database":database,"tls_mode":"required"});
        let admin = |tenant: &str, index| json!({"tenant_id":tenant,"username":"admin","password":"Fixture-Admin!123","client_address":format!("198.18.30.{index}")});
        let environment = json!({"format_version":1,"plan_id":"native","scope_id":"native-fixture","backend_dir":backend,"frontend_dir":backend.parent().unwrap().join("ryframe-vue3"),"api_url":"http://127.0.0.1:18999/","frontend_url":"http://127.0.0.1:4199/",
            "environment_document":{"path":directory.join("environment.md"),"sha256":evidence::hash("独立测试")},"runtime":{"directory":directory.join("runtime"),"receipt_sha256":evidence::hash("{}"),"api_process_sha256":evidence::hash("{}")},
            "database":{"mysql_client":backend.join("mysql-fixture"),"server_uuid":"11111111-1111-1111-1111-111111111111","control":connection("identity_control"),"targets":[{"key":"shared","mode":"shared","connection":connection("identity_shared")}]},
            "system_admin":admin("system",1),"tenants":(1..=10).map(|index|json!({"slot":format!("tenant-{index:02}"),"tenant_id":format!("fixture-{index}"),"target_key":"shared","admin":admin(&format!("fixture-{index}"), index+1)})).collect::<Vec<_>>(),"passwords":{"system":"Fixture-User!123","tenant":"Fixture-User!123"},"quota":{"system_max_users":1000,"tenant_max_users":1000,"import_headroom_per_tenant":100},
            "pacing":{"contract":{"authority_sha256":"a".repeat(64),"request_interval_ms":1000,"operation_intervals_ms":{"post_auth_login":12250},"sample_prepare_wait_ms":60250},"bindings":{"login_budget_state":directory.join("budget.json")}}});
        let source = directory.join("private.json");
        evidence::new(&source, &environment).unwrap();
        let plan = plan::create(&environment, &backend, &source).unwrap();
        let context = FakeContext {
            data: Rc::new(RefCell::new(FakeData::default())),
            plan: plan.clone(),
        };
        Self {
            directory,
            plan,
            context,
        }
    }
    pub(crate) fn root(&self) -> PathBuf {
        self.directory.join("state")
    }
    pub(crate) fn ledger(&self) -> Value {
        evidence::parse(&fs::read(self.root().join("ledger.json")).unwrap()).unwrap()
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.directory).unwrap();
    }
}

#[derive(Default)]
pub(crate) struct FakeData {
    pub(crate) roles: BTreeMap<String, Value>,
    pub(crate) users: BTreeMap<String, Value>,
    pub(crate) permissions: BTreeMap<String, Value>,
    pub(crate) resets: BTreeMap<String, String>,
    pub(crate) writes: usize,
    pub(crate) sessions: usize,
    pub(crate) closed: usize,
    pub(crate) inspections: usize,
    pub(crate) created_observations: usize,
    pub(crate) activated_observations: usize,
    pub(crate) fail_inspection: Option<usize>,
    pub(crate) drift_inspection: Option<usize>,
    pub(crate) fail_operation: Option<String>,
    pub(crate) fail_close_at: Option<usize>,
    pub(crate) bad_fragment: bool,
    pub(crate) bad_ordinary: bool,
    pub(crate) bad_created_id: bool,
    pub(crate) bad_created_password_flag: bool,
    pub(crate) bad_activated_password_flag: bool,
    pub(crate) creation_response_password_flag: Option<bool>,
    pub(crate) detail_response_password_flag: Option<bool>,
    pub(crate) tenant_templates: bool,
    pub(crate) misreport_department: bool,
}
impl FakeData {
    fn observe_user(
        &self,
        group: &Value,
        user: &Value,
        role_id: &str,
        id: &str,
        password_change_required: bool,
    ) -> Result<()> {
        let row = self.users.get(id).ok_or("测试数据库用户缺失")?;
        if row["id"] != id
            || row["tenant_id"] != group["tenant_id"]
            || row["username"] != user["username"]
            || row["status"] != "1"
            || row["roles"] != json!([{"id":role_id,"is_super":0}])
            || row["password_change_required"] != password_change_required
        {
            return Err("测试数据库用户状态与计划不符".into());
        }
        Ok(())
    }
}
pub(crate) struct FakeContext {
    pub(crate) data: Rc<RefCell<FakeData>>,
    pub(crate) plan: Value,
}
#[async_trait::async_trait(?Send)]
impl Context for FakeContext {
    async fn password(&mut self, slot: &str) -> Result<String> {
        let private = plan::load(&self.plan, &crate::workspace::root_dir())?;
        Ok(private["passwords"][slot].as_str().unwrap().to_owned())
    }
    async fn inspect(&mut self, _: &str) -> Result<Value> {
        let mut data = self.data.borrow_mut();
        data.inspections += 1;
        if data.fail_inspection == Some(data.inspections) {
            return Err("测试 ownership 失败".into());
        }
        Ok(
            json!({"scope_id":self.plan["environment"]["scope_id"],"server_uuid":self.plan["environment"]["database"]["server_uuid"],"api_process":{"generation":if data.drift_inspection==Some(data.inspections){2}else{1}}}),
        )
    }
    async fn session(&mut self, identity: &Value) -> Result<Box<dyn IdentitySession>> {
        self.data.borrow_mut().sessions += 1;
        let group = self.plan["groups"]
            .as_array()
            .unwrap()
            .iter()
            .find(|group| group["tenant_id"] == identity["tenant_id"])
            .unwrap()
            .clone();
        Ok(Box::new(FakeSession {
            data: self.data.clone(),
            identity: identity.clone(),
            group,
            closed: false,
        }) as Box<dyn IdentitySession>)
    }
    async fn observe_created_user(
        &mut self,
        group: &Value,
        user: &Value,
        role_id: &str,
        id: &str,
    ) -> Result<()> {
        let mut data = self.data.borrow_mut();
        data.created_observations += 1;
        data.observe_user(group, user, role_id, id, true)
    }
    async fn observe_activated_user(
        &mut self,
        group: &Value,
        user: &Value,
        role_id: &str,
        id: &str,
    ) -> Result<()> {
        let mut data = self.data.borrow_mut();
        data.activated_observations += 1;
        data.observe_user(group, user, role_id, id, false)
    }
}
struct FakeSession {
    data: Rc<RefCell<FakeData>>,
    identity: Value,
    group: Value,
    closed: bool,
}
#[async_trait::async_trait(?Send)]
impl IdentitySession for FakeSession {
    async fn login(&mut self) -> Result<()> {
        Ok(())
    }
    async fn request(&mut self, step: &Value) -> Result<Value> {
        self.respond(step).map(|data| json!({"data":data}))
    }
    async fn template(&mut self, path: &Path) -> Result<Value> {
        let data = self.data.borrow();
        let mut department = if data.tenant_templates {
            format!("总部/{}", plan::text(&self.group, "slot")?)
        } else {
            "总部/业务部".to_owned()
        };
        let digest = crate::import_samples_fixture::template(
            path,
            &department,
            &crate::devex::import_samples::HEADERS,
            None,
        );
        if data.misreport_department && self.group["slot"] == "tenant-02" {
            department = "不同部门".into();
        }
        Ok(
            json!({"template_sha256":digest, "department_path":department,
            "department_sha256":evidence::hash(&department)}),
        )
    }
    async fn template_data(&mut self) -> Result<Value> {
        Err("测试身份流程不读取内存模板".into())
    }
    fn token(&self) -> Option<&str> {
        Some("fixture-token")
    }
    async fn close(&mut self) -> Result<()> {
        assert!(!self.closed);
        self.closed = true;
        let mut data = self.data.borrow_mut();
        data.closed += 1;
        if data.fail_close_at == Some(data.closed) {
            return Err("测试 close 证据失败".into());
        }
        Ok(())
    }
}
impl FakeSession {
    fn respond(&self, step: &Value) -> Result<Value> {
        let mut data = self.data.borrow_mut();
        let operation = step["operation"].as_str().unwrap();
        let id = step["path"]["id"].as_str().unwrap_or("");
        let tenant = self.group["tenant_id"].as_str().unwrap();
        let result = match operation {
            "get_auth_csrf" => json!({}),
            "get_auth_context" => self.auth(&data)?,
            "get_system_roles" => json!({"total":data.roles.values().filter(|value|value["tenant_id"]==tenant).count()}),
            "get_system_users" => json!({"total":data.users.values().filter(|value|value["tenant_id"]==tenant).count()}),
            "get_system_perms_tree" => json!(self.group["permissions"].as_array().unwrap().iter().enumerate().map(|(index,code)|json!({"id":format!("{}",10000+index),"code":code,"status":"1","children":[]})).collect::<Vec<_>>()),
            "get_system_roles_by_id" => data.roles.get(id).ok_or("测试角色缺失")?.clone(),
            "get_system_roles_by_id_permissions" => data.permissions.get(id).ok_or("测试权限缺失")?.clone(),
            "get_system_users_by_id" => self.administrative_user(
                data.users.get(id).ok_or("测试用户缺失")?,
                data.detail_response_password_flag,
            ),
            _ => self.mutate(&mut data, step, tenant)?,
        };
        if data.fail_operation.as_deref() == Some(operation) {
            data.fail_operation = None;
            return Err("测试响应丢失".into());
        }
        Ok(result)
    }
    fn auth(&self, data: &FakeData) -> Result<Value> {
        if self.identity["username"] == "admin" {
            return Ok(
                json!({"user":self.identity,"password_change_required":false,"is_super_admin":true}),
            );
        }
        let user = data
            .users
            .values()
            .find(|value| {
                value["username"] == self.identity["username"]
                    && value["tenant_id"] == self.identity["tenant_id"]
            })
            .ok_or("测试登录用户缺失")?;
        Ok(
            json!({"user":user,"password_change_required":user["password_change_required"],"is_super_admin":data.bad_ordinary,"roles":[self.group["role_code"]],"permissions":self.group["permissions"]}),
        )
    }
    fn mutate(&self, data: &mut FakeData, step: &Value, tenant: &str) -> Result<Value> {
        data.writes += 1;
        let id = format!("{}", data.writes + 100);
        let target = step["path"]["id"].as_str().unwrap_or("");
        match step["operation"].as_str().unwrap() {
            "post_system_roles" => {
                let value = json!({"id":id,"tenant_id":tenant,"code":step["body"]["code"],"is_super":0,"status":"1","data_scope":"1"});
                data.roles.insert(id, value.clone());
                Ok(value)
            }
            "put_system_roles_by_id_permissions" => {
                data.permissions
                    .insert(target.into(), step["body"]["perm_ids"].clone());
                Ok(Value::Null)
            }
            "post_system_users" => {
                let mut row = json!({"id":id,"tenant_id":tenant,"username":step["body"]["username"],"status":"1","password_change_required":true,"roles":[{"id":step["body"]["role_ids"][0],"is_super":0}]});
                let response = self.administrative_user(&row, data.creation_response_password_flag);
                if data.bad_created_id {
                    row["id"] = json!("999999");
                }
                if data.bad_created_password_flag {
                    row["password_change_required"] = json!(false);
                }
                data.users.insert(id, row);
                Ok(response)
            }
            "post_system_users_by_id_password_reset_requests" => {
                data.resets.insert(id.clone(), target.into());
                Ok(
                    json!({"request_id":id,"expires_at":"2099-01-01T00:00:00Z","reset_url":format!("http://127.0.0.1:4199/reset-password#request_id={id}&tenant_id={tenant}&token=fixture-secret{}",if data.bad_fragment{"&extra=invalid"}else{""})}),
                )
            }
            "post_auth_password_reset_complete" => {
                let request = step["body"]["request_id"].as_str().unwrap();
                let user = data.resets.get(request).ok_or("测试重置请求缺失")?.clone();
                let required = data.bad_activated_password_flag;
                data.users.get_mut(&user).unwrap()["password_change_required"] = json!(required);
                Ok(Value::Null)
            }
            _ => Err("测试遇到未声明操作".into()),
        }
    }
    fn administrative_user(&self, row: &Value, explicit_password_flag: Option<bool>) -> Value {
        let mut response = json!({
            "id":row["id"], "username":row["username"], "nickname":"运行时性能普通用户",
            "email":"", "phone":"", "avatar":null, "status":row["status"],
            "dept_id":null, "dept_name":null, "remark":null, "created_at":"2026-11-25T12:00:00Z",
            "department":null, "roles":[{
                "id":row["roles"][0]["id"], "name":"运行时性能普通用户",
                "code":self.group["role_code"], "is_super":row["roles"][0]["is_super"]
            }]
        });
        if let Some(flag) = explicit_password_flag {
            response["password_change_required"] = json!(flag);
        }
        response
    }
}
