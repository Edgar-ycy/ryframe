//! 精确校验授权、原封口、同代来源及权威 SQL 观察。
use super::*;
use crate::local_test_path::{LocalTestPathKind as Kind, validate_local_test_path};

pub(super) struct Inputs {
    pub driver: PathBuf,
    pub state: PathBuf,
    pub grant: Document,
    pub seal: Document,
    pub candidate: Document,
    pub identity: Document,
    pub observation: Document,
    pub source: Document,
    request: Document,
    root: PathBuf,
}

fn validate_grant(grant: &Document, sha: &str) -> Result<()> {
    let value = &grant.value;
    document::exact(
        value,
        &[
            "format_version",
            "kind",
            "driver",
            "seal",
            "candidate_sha256",
            "allow_max_users_increase",
        ],
        "测量配额授权",
    )?;
    if grant.sha256() != sha
        || value["format_version"] != 1
        || value["kind"] != "measurement-quota-approval"
        || value["allow_max_users_increase"] != true
    {
        return Err("需要与精确文件摘要一致的独立配额授权".into());
    }
    document::digest(&value["candidate_sha256"], "授权候选")?;
    Ok(())
}

impl Inputs {
    pub fn read(root: &Path, path: &Path, sha: &str) -> Result<Self> {
        let grant = document::read(path, root, "独立配额授权")?;
        capture::private(path)?;
        validate_grant(&grant, sha)?;
        let value = &grant.value;
        let driver = PathBuf::from(plan::text(value, "driver")?);
        let (_, seal) = document::bound_file(&driver, &value["seal"], "测量配额封口")?;
        let (_, candidate) =
            document::bound_file(&driver, &seal.value["candidate"], "测量配额候选")?;
        if value["candidate_sha256"] != candidate.sha256() {
            return Err("授权与封口候选不一致".into());
        }
        let (_, request) = document::bound_file(root, &candidate.value["request"], "配额前像请求")?;
        let state = PathBuf::from(plan::text(&request.value, "identity_state")?);
        let (_, source) =
            document::bound_file(root, &request.value["observation_request"], "原观察请求")?;
        let (_, observation) =
            document::bound_file(root, &request.value["observation"], "原 SQL 观察")?;
        let (registered, _) = measurement_plan::decode(&source.value)?;
        if registered != driver
            || candidate.value["observation"] != document::binding(&observation)
            || candidate.value["identity_plan"] != source.value["identity_plan"]
            || candidate.value["authority"] != observation.value["authority"]
            || candidate.value["reserve"] != observation.value["reserve"]
        {
            return Err("授权与原观察、身份计划或协调根不一致".into());
        }
        let (_, identity) =
            document::bound_file(&driver, &candidate.value["identity_plan"], "已登记身份计划")?;
        let config = Path::new(plan::text(&identity.value["configuration"], "path")?);
        validate_local_test_path(config, &driver, Kind::ExistingFile)?;
        capture::private(config)?;
        plan::load(&identity.value, &driver)?;
        let items = plan::array(&candidate.value["actions"])?;
        let rows = Value::Array(items.iter().map(|item| item["observed"].clone()).collect());
        if capture::exact_actions(&identity.value, &observation.value, &rows)? != items {
            return Err("候选动作与实际用量或完整前后像不符".into());
        }
        let directory = driver.join(".local-tests").join(format!(
            "measurement-quota-{}",
            evidence::hash(plan::text(&identity.value["environment"], "scope_id")?)
        ));
        if seal.path != directory.join("capture/sealed.json") {
            return Err("只能使用同一独立副本的原始封口".into());
        }
        capture::unstarted(&driver, &state)?;
        capture::check_publication(&driver, &directory)?;
        Ok(Self {
            driver,
            state,
            grant,
            seal,
            candidate,
            identity,
            observation,
            source,
            request,
            root: root.to_owned(),
        })
    }

    pub fn check(&self) -> Result<()> {
        for input in [
            &self.grant,
            &self.seal,
            &self.candidate,
            &self.identity,
            &self.observation,
            &self.source,
            &self.request,
        ] {
            input.assert_unchanged()?;
            capture::single_file(&input.path)?;
        }
        capture::private(&self.grant.path)?;
        capture::private(&self.request.path)?;
        capture::private(Path::new(plan::text(
            &self.identity.value["configuration"],
            "path",
        )?))?;
        capture::unstarted(&self.driver, &self.state)
    }

    pub fn check_sql(&self, images: &mut [Value], pending: Option<(usize, &Value)>) -> Result<()> {
        self.check()?;
        let current = measurement_plan::request(&self.root, &self.source.path)?;
        if let Some((index, item)) = pending {
            let maximum = &current["observations"][index]["current_max_users"];
            if *maximum == item["after"]["tenant"]["max_users"] {
                images[index] = item["after"].clone();
            } else if *maximum != item["before"]["tenant"]["max_users"] {
                return Err("未决配额 SQL 既非完整前像也非完整后像".into());
            }
        }
        let mut expected = self.observation.value.clone();
        let rows = expected["observations"]
            .as_array_mut()
            .ok_or("缺少原配额用量")?;
        if rows.len() != images.len() {
            return Err("配额核验缺少完整分组".into());
        }
        for (row, image) in rows.iter_mut().zip(images) {
            row["current_max_users"] = image["tenant"]["max_users"].clone();
        }
        if current != expected {
            return Err("独立测量源、管理员、用量或代次变化".into());
        }
        self.check()
    }

    pub async fn live(&self, images: &[Value]) -> Result<()> {
        self.check()?;
        let identity = self.identity.value.clone();
        let authority = &self.candidate.value["authority"];
        let subject = plan::text(&authority["source"]["administrator"], "subject_id")?.to_owned();
        let actual = tokio::task::spawn_blocking(move || {
            inspection::measurement_admin(&identity, &subject).map_err(|e| e.to_string())
        })
        .await??;
        if actual["scope_id"] != authority["scope_id"]
            || actual["server_uuid"] != self.observation.value["server_uuid"]
            || actual["api_process"] != authority["api_process"]
            || actual["subject_id"] != authority["source"]["administrator"]["subject_id"]
        {
            return Err("测量运行或系统主体与登记不同".into());
        }
        let rows = plan::array(&actual["tenants"])?;
        if rows.len() != images.len() {
            return Err("实时配额槽位不完整".into());
        }
        for (row, image) in rows.iter().zip(images) {
            let tenant = &row["tenant"];
            if tenant["users"] != image["users"]
                || tenant["roles"] != image["roles"]
                || ["tenant_id", "max_users", "max_roles", "status"]
                    .iter()
                    .any(|field| tenant[*field] != image["tenant"][*field])
            {
                return Err("当前数据库用量与 API 配额完整像不同".into());
            }
        }
        Ok(())
    }
}

#[cfg(test)]
#[test]
fn sealed_candidate_does_not_authorize_a_write() -> Result<()> {
    let mut grant = Document {
        path: PathBuf::new(),
        raw: vec![1],
        value: json!({"format_version":1,
        "kind":"measurement-quota-approval","driver":"driver","seal":{},"candidate_sha256":"a".repeat(64),
        "allow_max_users_increase":true}),
    };
    let sha = grant.sha256();
    validate_grant(&grant, &sha)?;
    assert!(validate_grant(&grant, &"b".repeat(64)).is_err());
    grant.value["allow_max_users_increase"] = json!(false);
    assert!(validate_grant(&grant, &sha).is_err());
    grant.value = json!({"kind":"measurement-quota-api-plan-sealed","write_authorized":false});
    assert!(validate_grant(&grant, &sha).is_err());
    Ok(())
}
