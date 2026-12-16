//! 从原开始登记的文件配置定位台账库，只读核验产品时钟。
use std::{path::Path, time::Duration};

use serde_json::{Value, json};

use super::expired_product;
use crate::{
    Result,
    devex::{
        job_evidence::{protocol, protocol::Session},
        runtime_native::{mysql::Mysql, process::Cancellation},
    },
    recovery::{
        clone::native::{
            s3::app_configuration,
            target_verify::{
                guard::Inputs,
                input::{request, request_physical::defaults_connection},
            },
        },
        inputs::{document, domain},
    },
};

pub(super) fn observe(
    backend: &Path,
    plan: &Value,
    running: &Value,
    check: &dyn Fn() -> Result<()>,
) -> Result<Value> {
    query(backend, plan, running, check, expired_product::verify)
}

pub(in crate::recovery) fn observe_failed(
    backend: &Path,
    plan: &Value,
    running: &Value,
    check: &dyn Fn() -> Result<()>,
) -> Result<(Value, Value)> {
    query(backend, plan, running, check, expired_product::failed)
}

/// 仅限已绑定原开始记录的 P16 副本。一次观察不能授权推进产品状态。
#[cfg(windows)]
pub(in crate::recovery) fn review_timeout(
    backend: &Path,
    plan: &Value,
    running: &Value,
    check: &dyn Fn() -> Result<()>,
) -> Result<(Value, Value)> {
    expired_product::measurement_scope(plan, running)?;
    query(
        backend,
        plan,
        running,
        check,
        expired_product::review_timeout,
    )
}

fn query<T>(
    backend: &Path,
    plan: &Value,
    running: &Value,
    check: &dyn Fn() -> Result<()>,
    verify: impl FnOnce(&[Value], &Value, &Value) -> Result<T>,
) -> Result<T> {
    let source = &plan["source"];
    let db = registry_database(source)?;
    let tool = &plan["tools"]["mysql"];
    let executable = Path::new(document::text(&tool["path"], "原登记 MySQL 客户端")?);
    let defaults = Path::new(document::text(&db["defaults_file"], "原登记库客户端配置")?);
    let held = Inputs::open([executable.to_owned(), defaults.to_owned()])?;
    let executable = request::external_file(tool)?;
    let control = defaults_connection(backend, db)?;
    let binding = &source["s3"]["configuration"];
    let mut snapshots = Vec::new();
    let configuration =
        serde_json::to_value(app_configuration::load(backend, binding, &mut snapshots)?)?;
    verify_configuration(&configuration, source, &control)?;
    let database = document::text(&control["database"], "原登记库名")?;
    domain::identifier(database)?;
    let args = json!({
        "control":control,
        "server_uuid":db["server_uuid"],
        "mysql_client":executable,
    });
    protocol::binding(
        &args,
        document::text(&source["scope_id"], "原登记库 scope")?,
    )?;
    let sql = expired_product::select(running)?;
    check()?;
    let mut session = Mysql::open(&args, Cancellation::default(), Duration::from_secs(10))
        .map_err(|reason| format!("读取原恢复记录的 MySQL 会话无法建立：{reason}"))?;
    let result = (|| {
        for setup in [
            format!("USE `{database}`"),
            "START TRANSACTION READ ONLY".to_owned(),
        ] {
            if !session.query(&setup)?.is_empty() {
                return Err("原恢复记录只读连接返回意外结果".into());
            }
        }
        let rows = session.query(&sql)?;
        verify(&rows, source, running)
    })();
    let closed = session.close();
    match (result, closed) {
        (Ok(now), Ok(())) => {
            held.check()?;
            app_configuration::unchanged(&snapshots)?;
            check()?;
            Ok(now)
        }
        (Err(cause), Ok(())) => Err(cause),
        (Ok(_), Err(reason)) => Err(format!("原恢复记录只读会话未确认关闭：{reason}").into()),
        (Err(cause), Err(reason)) => {
            Err(format!("{cause}。原恢复记录只读会话也未确认关闭：{reason}").into())
        }
    }
}

fn registry_database(source: &Value) -> Result<&Value> {
    let mut combined = document::array(&source["databases"], "原登记数据库")?
        .iter()
        .filter(|db| db["kind"] == "combined");
    let db = combined.next().ok_or("原登记控制库缺失")?;
    if combined.next().is_some() || db["key"] != "shared-control" || db["mode"] != "shared" {
        return Err("原登记控制库的类型、角色或唯一性不符".into());
    }
    Ok(db)
}

fn verify_configuration(configuration: &Value, source: &Value, control: &Value) -> Result<()> {
    let primary = document::object(&configuration["database"]["primary"], "原产品主库配置")?;
    if configuration["scope_id"] != source["scope_id"]
        || control["host"] != "127.0.0.1"
        || control["tls_mode"] != "required"
        || primary.contains_key("password_env")
        || ["tls_ca", "tls_client_cert", "tls_client_key"]
            .iter()
            .any(|key| {
                primary
                    .get(*key)
                    .is_some_and(|value| !value.is_null() && value != "")
            })
        || document::object(control, "原登记库凭据")?
            .iter()
            .any(|(field, value)| primary.get(field) != Some(value))
    {
        return Err("原产品配置与已登记的本机 TLS 控制库路由不同".into());
    }
    Ok(())
}
