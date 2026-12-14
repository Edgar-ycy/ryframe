//! 对象采集开始后，四库转储应已落盘，但事故后观察到的摘要不能补签为原导出证明。
use std::{collections::BTreeMap, path::Path};

use serde_json::{Value, json};

use super::{Models, capture, digest, document, facts, input, inventory, sql};
use crate::recovery::clone::native::export::database;
use crate::{
    Result,
    recovery::clone::native::{
        resources::common,
        target_verify::{guard::Inputs, input::request::KEYS},
    },
};

pub(in crate::recovery::clone::native::export) fn inspect_dumps(
    backend: &Path,
    root: &Path,
    request: &Value,
    before: &Value,
    endpoint: &Value,
) -> Result<Value> {
    let source = &request["source"];
    let execution = input::execution_backend(backend, request)?;
    let models = Models::load_saved(&execution)?;
    inventory::validate_selected(
        before,
        source,
        &models,
        document::text(&before["source_sha"], "原库存源码")?,
        document::text(&before["quiesced_at"], "原库存停止时间")?,
        false,
    )?;
    let directory = root.join("databases");
    common::local_directory(backend, &directory, "原转储目录")?;
    let paths = KEYS.map(|(key, _, _)| directory.join(format!("{key}.sql")));
    for path in &paths {
        common::common_file(backend, path, "原库转储")?;
    }
    let held = Inputs::open(paths.iter().cloned())?;
    let mut dumps = Vec::new();
    let mut observed = BTreeMap::new();
    for ((key, kind, _), path) in KEYS.into_iter().zip(paths) {
        let file = digest::file(&path)?;
        let artifact =
            json!({"file":format!("databases/{key}.sql"),"bytes":file.bytes,"sha256":file.sha256});
        // 完整库存还含备份管理表。转储表集及实际行数必须由正式 SQL 解析器独立给出。
        let catalog = sql::all_columns(&models.control, &models.tenant, kind == "combined");
        let counts = database::validate_dump(&path, &catalog)?;
        dumps.push(json!({"key":key,"tables":counts,"artifact":artifact}));
        observed.insert(key, json!({"bytes":file.bytes,"sha256":file.sha256}));
    }
    facts::dumps(source, &dumps, before, &models)?;
    let state = capture::dump::validate_dump_state(
        source,
        document::text(endpoint, "原对象端点")?,
        root,
        &models,
        &dumps,
        &inventory::object_index(before)?,
        capture::dump::PhysicalRules::Frozen,
    )?;
    facts::tenant_identifiers(&state.logical_tenants, source)?;
    if models.fingerprint()? != Models::load_saved(&execution)?.fingerprint()? {
        return Err("核验中断转储时源表结构定义变化".into());
    }
    held.check()?;
    Ok(json!(observed))
}
