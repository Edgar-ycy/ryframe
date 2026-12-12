//! 从完成本地准备的候选配置提取正式参考目标，供初始化之前使用。
use std::path::Path;

use serde_json::{Value, json};

use super::{Product, Result, digest, document, file_binding, request_review::Kind};
use crate::recovery::{
    clone::native::s3::app_configuration, fixture_control::environment::plan,
    source::evidence::binding,
};

pub(in crate::recovery) struct CandidateConfiguration {
    product: Product,
    pub(in crate::recovery) binding: Value,
    pub(in crate::recovery) target: Value,
}

impl CandidateConfiguration {
    pub(in crate::recovery) fn check(&self) -> Result<()> {
        self.product.check()
    }

    pub(in crate::recovery) fn check_request(
        &self,
        request: &Value,
        environment: &Value,
    ) -> Result<()> {
        let product = &self.product;
        let plan = &product.prepared.receipt["plan"];
        if request["side"] != "candidate"
            || request["review"] != plan["review"]
            || request["config_dir"] != json!(product.configuration)
            || request["configuration_sha256"] != product.configuration_sha256
            || *environment != product.environment_binding
            || request["maintenance_build"] != plan["maintenance_build"]
            || request["execution_backend"]
                != json!({"path":product.execution,"execution_source":plan["execution_source"]})
            || request["target"]["scope_id"] != self.target["scope_id"]
            || request["target"]["databases"] != self.target["databases"]
            || ["endpoint", "region", "access_key", "secret_key"]
                .into_iter()
                .any(|field| {
                    request["target"]["s3"][field] != product.settings["object_storage"][field]
                })
        {
            return Err("正式候选 fresh 请求与原审阅、私有配置或物理目标不符".into());
        }
        self.check()
    }
}

pub(in crate::recovery) fn candidate_configuration(
    backend: &Path,
    environment: &Path,
    expected_review: &Value,
) -> Result<CandidateConfiguration> {
    let product = Product::load(backend, environment, "candidate")?;
    let receipt = &product.prepared.receipt;
    if Kind::read(&product.prepared.review)? != Kind::CandidateRecovery
        || receipt["plan"]["review"] != *expected_review
    {
        return Err("正式候选配置未绑定本次候选审阅".into());
    }
    plan::inputs(&json!({"backend":backend,"plan":receipt["plan"]}))?;
    let selected = &product.prepared.review["scopes"]["candidate"];
    let configuration =
        app_configuration::configuration_value(&product.execution, &product.configuration, "test")?;
    let storage = json!({
        "endpoint":selected["objects"]["endpoint"],
        "region":selected["objects"]["region"],
        "configuration":configuration,
    });
    crate::recovery::clone::native::s3::Configuration::read_app_binding(
        &product.execution,
        &storage,
    )?;
    let target = json!({
        "scope_id":selected["scope_id"],
        "runtime_dir":selected["runtime_dir"],
        "api_url":selected["api_url"],
        "worker_ready_url":selected["worker_ready_url"],
        "frontend_url":selected["frontend_url"],
        "s3":storage,
        "databases":product.databases,
    });
    let bound = CandidateConfiguration {
        binding: product.prepared.binding.clone(),
        product,
        target,
    };
    bound.check()?;
    Ok(bound)
}

pub(super) fn verify_routes(backend: &Path, product: &Product, side: &str) -> Result<()> {
    let receipt = &product.prepared.receipt;
    let selected = &product.prepared.review["scopes"][side];
    let environment = document::read(&product.environment)?;
    if receipt["environment_sha256"] != digest::plan_hash(&environment["environment"])?
        || product.settings["object_storage"]["endpoint"] != selected["objects"]["endpoint"]
        || product.settings["object_storage"]["region"] != selected["objects"]["region"]
    {
        return Err("正式候选本地环境、对象配置与审阅不符".into());
    }
    let targets = document::array(
        &product.settings["tenant_data"]["targets"],
        "正式候选租户数据库",
    )?;
    if targets.len() != 3 {
        return Err("正式候选配置须精确声明三个租户数据库和一个控制库".into());
    }
    verify_databases(backend, product, selected, targets)?;
    product.check()
}

fn verify_databases(
    backend: &Path,
    product: &Product,
    selected: &Value,
    targets: &[Value],
) -> Result<()> {
    let database_configs = document::array(&selected["databases"], "正式候选四库")?;
    for database in &product.databases {
        let key = document::text(&database["key"], "正式候选数据库键")?;
        let reviewed = database_configs
            .iter()
            .find(|item| item["key"] == key)
            .ok_or("正式候选配置缺少已审阅数据库")?;
        let config = if key == "shared-control" {
            &product.settings["database"]["primary"]
        } else {
            let found = targets
                .iter()
                .find(|item| item["key"] == key)
                .ok_or("正式候选配置缺少租户数据库")?;
            if found["mode"] != database["mode"] || found["kind"] != "mysql" {
                return Err("正式候选租户库的类型或共享模式与审阅不符".into());
            }
            found
        };
        let path = Path::new(document::text(
            &database["defaults_file"],
            "正式候选 MySQL 凭据",
        )?);
        let defaults = binding::summary(&json!({"backend":backend,"database":database}))?;
        if ["host", "port", "database"]
            .iter()
            .any(|field| config[*field] != reviewed[*field])
            || ["host", "port"]
                .iter()
                .any(|field| defaults[*field] != reviewed[*field])
            || file_binding(path, "正式候选 MySQL 凭据")?
                != product.prepared.receipt["secret_files"]["mysql-client.cnf"]
        {
            return Err("正式候选 MySQL 配置或客户端与审阅的路由及凭据绑定不符".into());
        }
    }
    Ok(())
}
