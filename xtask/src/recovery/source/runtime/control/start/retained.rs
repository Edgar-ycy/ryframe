//! 原 h 重启后的唯一 START 必须同时继承旧请求与两份存储后继。
use std::path::Path;

use serde_json::{Value, json};

use crate::{
    Result,
    cli::CloneSide,
    recovery::{
        clone::native::{
            json as document,
            resources::{common, storage::registered},
        },
        fixture_control::services::history::retained_redis,
        source::evidence::reboot_interruption::authorize_continuation,
    },
};

pub(super) struct Baseline {
    pub(super) number: u64,
    image: Value,
    storage: Value,
}

impl Baseline {
    pub(super) fn verify_image(&self, current: &Value) -> Result<()> {
        super::retained_image::verify(&self.image, current, &self.storage)
    }
}

pub(super) fn load(
    backend: &Path,
    run: &Path,
    attempts: &[Value],
    request: &Value,
) -> Result<Option<Baseline>> {
    let Some(authority) = authorize_continuation(backend, run, attempts)? else {
        return Ok(None);
    };
    let number = authority["next_start"]
        .as_u64()
        .ok_or("原 h 接续序号无效")?;
    crate::local_test_path::validate_local_test_path(
        &run.join(format!("g{number:04}")),
        backend,
        crate::local_test_path::LocalTestPathKind::NewDirectory,
    )?;
    let start = common::read_bound(backend, &authority["start"], "第97次 START 收据")?;
    let mut expected = common::read_bound(backend, &start["request"], "第97次 START 请求")?;
    let rustfs =
        registered::current(backend, run, CloneSide::Target)?.ok_or("缺少当前已登记的 RustFS")?;
    if rustfs["attempt"] != authority["storage_attempt"]
        || rustfs["restart_result"] != authority["storage"]
    {
        return Err("原 h 的接续 START 必须采用本次已核定的 RustFS".into());
    }
    expected["current_storage"] = rustfs.clone();
    if *request != expected {
        return Err("原 h 的接续 START 请求只允许采用本次已确认的 RustFS 后继".into());
    }
    let redis_result = common::bound_file(backend, &authority["redis"], "原 Redis 后继收据")?;
    let fixture = redis_result
        .parent()
        .and_then(Path::parent)
        .ok_or("Redis 后继收据没有原服务账本")?;
    let redis = retained_redis::runtime(fixture, &authority["redis"])?;
    let before = common::read_bound(backend, &authority["before"], "第97次完整启动前像")?;
    document::object(&before["image"], "第97次完整启动前像内容")?;
    Ok(Some(Baseline {
        number,
        image: before["image"].clone(),
        storage: json!({"rustfs":rustfs["storage"],"redis":redis["redis"]}),
    }))
}
