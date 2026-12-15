//! 每个槽位只有一条不可覆盖的意图。未确认的前像不能重新发送。
use super::*;
use std::collections::BTreeSet;

#[derive(Debug, PartialEq)]
pub(super) struct History {
    pub done: usize,
    pub pending: bool,
    pub files: Vec<Value>,
}

pub(super) fn intent(seal: &Value, item: &Value, before: &Value) -> Result<Value> {
    if model::classification(item, before)? != "before" {
        return Err("只允许从精确前像增加不足的上限".into());
    }
    Ok(json!({"seal":seal,"target":item["target"],"before":before,
        "body":quota::body(item)?,"operation":"put_platform_tenants_by_tenant_id","automatic_retry":false}))
}

pub(super) fn check_response(item: &Value, response: &Value) -> Result<()> {
    if *model::data(response)? != item["after"]["tenant"] {
        return Err("配额 API 原始响应与完整目标不同".into());
    }
    Ok(())
}

fn existing(
    root: &Path,
    dir: &Path,
    file: &str,
    files: &mut Vec<Value>,
) -> Result<Option<Document>> {
    let path = dir.join(file);
    if !path.try_exists()? {
        return Ok(None);
    }
    capture::single_file(&path)?;
    let doc = document::read(&path, root, "逐槽配额收据")?;
    files.push(document::binding(&doc));
    Ok(Some(doc))
}

pub(super) fn read(root: &Path, dir: &Path, seal: &Value, actions: &[Value]) -> Result<History> {
    let mut files = Vec::new();
    let mut pending = false;
    let mut done = 0;
    for (i, item) in actions.iter().enumerate() {
        let intent_doc = existing(root, dir, &format!("{i}.intent.json"), &mut files)?;
        let response = existing(root, dir, &format!("{i}.response.json"), &mut files)?;
        let confirmed = existing(root, dir, &format!("{i}.confirmed.json"), &mut files)?;
        if let Some(doc) = &intent_doc
            && (i != done || doc.value != intent(seal, item, &doc.value["before"])?)
        {
            return Err("配额意图与原封口或已确认前缀不同".into());
        }
        if let Some(doc) = &response {
            if intent_doc.is_none() {
                return Err("配额响应缺少唯一意图".into());
            }
            check_response(item, &doc.value)?;
        }
        let Some(proof) = confirmed else {
            pending |= intent_doc.is_some();
            continue;
        };
        let kind = plan::text(&proof.value, "kind")?;
        let attempted = item["before"] != item["after"];
        let consistent = match kind {
            "unchanged" => !attempted && intent_doc.is_none(),
            "applied" => attempted && intent_doc.is_some() && response.is_some(),
            "reconciled" => attempted && intent_doc.is_some(),
            _ => false,
        };
        if i != done
            || !consistent
            || proof.value
                != confirmation(
                    seal,
                    kind,
                    intent_doc.as_ref(),
                    response.as_ref(),
                    &proof.value["observed"],
                )
            || model::classification(item, &proof.value["observed"])? != "after"
        {
            return Err("配额确认缺少精确后像、前序证明或响应".into());
        }
        done += 1;
    }
    let paths = fs::read_dir(dir)?
        .map(|entry| entry.map(|e| e.path()))
        .collect::<std::io::Result<BTreeSet<_>>>()?;
    if paths.len() != files.len()
        || files
            .iter()
            .any(|binding| !paths.contains(Path::new(binding["path"].as_str().unwrap_or(""))))
    {
        return Err("配额日志发现额外、缺失或非规范文件".into());
    }
    Ok(History {
        done,
        pending,
        files,
    })
}

pub(super) fn confirmation(
    seal: &Value,
    kind: &str,
    intent: Option<&Document>,
    response: Option<&Document>,
    observed: &Value,
) -> Value {
    json!({"kind":kind,"seal":seal,"intent":intent.map(document::binding),
        "response":response.map(document::binding),"observed":observed})
}

pub(super) fn require_mode(history: &History, reconcile: bool) -> Result<()> {
    if history.pending != reconcile {
        return Err("存在未决意图时只允许显式和解，无未决意图时禁止和解".into());
    }
    Ok(())
}

/// 复核上一窗口确已退出。提交失败后的意图和原响应仍须逐字节保留。
pub(super) fn sessions(
    root: &Path,
    base: &Path,
    grant: &Value,
    history: &History,
) -> Result<usize> {
    let count = fs::read_dir(base)?
        .collect::<std::io::Result<Vec<_>>>()?
        .len();
    let releases = base
        .parent()
        .and_then(Path::parent)
        .ok_or("配额会话路径无效")?
        .join("lock-releases");
    let mut owners = BTreeSet::new();
    for entry in fs::read_dir(releases)? {
        let path = entry?.path();
        if path.extension().is_some_and(|ext| ext == "json") {
            capture::single_file(&path)?;
            let marker = document::read(&path, root, "配额历史锁释放")?;
            owners.insert(plan::text(&marker.value["lock"], "owner_token")?.to_owned());
        }
    }
    let mut previous = Value::Null;
    let mut prefix = 0;
    for number in 0..count {
        let path = base.join(number.to_string()).join("session.json");
        capture::single_file(&path)?;
        let session = document::read(&path, root, "测量会话关闭")?;
        let value = &session.value;
        let files = plan::array(&value["files"])?;
        if !value["unresolved"].is_null() {
            let (_, observed) = document::bound_file(root, &value["unresolved"], "未决前像")?;
            capture::single_file(&observed.path)?;
            if observed.path != path.with_file_name("before.json")
                || value["reconcile_only"] != true
                || observed.value["state"] != "before"
                || Some(&observed.value["intent"]) != files.last()
            {
                return Err("未决前像与唯一原意图不匹配".into());
            }
        } else if value["status"] == "unresolved_before" {
            return Err("未决会话缺失前像".into());
        }
        if !owners.remove(plan::text(value, "owner_token")?)
            || value["closed"] != true
            || value["grant"] != *grant
            || value["previous"] != previous
            || files.len() < prefix
            || !history.files.starts_with(files)
        {
            return Err("测量会话关闭、授权或逐槽历史无法确认".into());
        }
        prefix = files.len();
        previous = document::binding(&session);
    }
    if prefix != history.files.len() {
        return Err("配额意图有未闭合的会话窗口".into());
    }
    Ok(count)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn sufficient_limit_never_accepts_a_put_intent() -> Result<()> {
        let (plan, mut rows) =
            crate::data::performance_identities::measurement_quota::tests::fixture();
        rows[0]["tenant"]["data"]["max_users"] = json!(101);
        rows[0]["tenant"]["data"]["usage"]["users"]["limit"] = json!(101);
        rows[0]["usage"]["data"]["users"]["limit"] = json!(101);
        let items =
            crate::data::performance_identities::measurement_quota::actions(&plan, &rows, 960)?;
        let first = &items[0];
        let seal = json!({"sha256":"c".repeat(64)});
        assert_eq!(first["before"], first["after"]);
        assert!(intent(&seal, first, &rows[0]).is_err());
        let temporary = tempfile::tempdir()?;
        let root = temporary.path();
        let dir = root.join(".local-tests/entries");
        fs::create_dir_all(&dir)?;
        let proof = confirmation(&seal, "unchanged", None, None, &rows[0]);
        capture::record(root, &dir.join("0.confirmed.json"), &proof)?;
        assert_eq!(read(root, &dir, &seal, &items)?.done, 1);
        assert!(
            check_response(
                &items[1],
                &json!({"code":200,"data":items[1]["before"]["tenant"]})
            )
            .is_err()
        );
        check_response(
            &items[1],
            &json!({"code":200,"data":items[1]["after"]["tenant"]}),
        )?;
        Ok(())
    }

    #[test]
    fn unresolved_intent_blocks_replay_and_drift() -> Result<()> {
        let temporary = tempfile::tempdir()?;
        let root = temporary.path();
        let dir = root.join(".local-tests/entries");
        fs::create_dir_all(&dir)?;
        let (identity, rows) =
            crate::data::performance_identities::measurement_quota::tests::fixture();
        let items =
            crate::data::performance_identities::measurement_quota::actions(&identity, &rows, 960)?;
        let seal = json!({"sha256":"b".repeat(64)});
        let first = read(root, &dir, &seal, &items)?;
        require_mode(&first, false)?;
        assert!(require_mode(&first, true).is_err());
        let path = dir.join("0.intent.json");
        let value = intent(&seal, &items[0], &rows[0])?;
        let saved = capture::record(root, &path, &value)?;
        assert!(capture::record(root, &path, &value).is_err());
        let pending = read(root, &dir, &seal, &items)?;
        assert!(require_mode(&pending, false).is_err());
        require_mode(&pending, true)?;
        assert!(read(root, &dir, &Value::Null, &items).is_err());
        let mut after = rows[0].clone();
        let max = &items[0]["after"]["tenant"]["max_users"];
        after["tenant"]["data"]["max_users"] = max.clone();
        after["tenant"]["data"]["usage"]["users"]["limit"] = max.clone();
        after["usage"]["data"]["users"]["limit"] = max.clone();
        let confirmed = confirmation(&seal, "reconciled", Some(&saved), None, &after);
        let path = dir.join("0.confirmed.json");
        capture::record(root, &path, &confirmed)?;
        let done = read(root, &dir, &seal, &items)?;
        assert_eq!(done.done, 1);
        assert!(!done.pending);
        assert!(require_mode(&done, true).is_err());
        let mut spoof = confirmed;
        spoof["observed"]["tenant"]["data"]["domain"] = json!("different");
        fs::write(path, serde_json::to_vec(&spoof)?)?;
        assert!(read(root, &dir, &seal, &items).is_err());
        Ok(())
    }
}
