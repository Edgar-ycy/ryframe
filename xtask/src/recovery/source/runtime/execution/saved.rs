//! 运行收据的唯一原生只读组合；完整事实、生产者、审计、缓存及双像逐项复核。
use super::super::{
    environment, images, model, producer, ready, running, session::policy, staging,
    verification_attempt,
};
use super::warm;

#[path = "saved/candidate.rs"]
pub(in crate::recovery::source::evidence) mod candidate;
use crate::{
    Result,
    recovery::{
        clone::native::{json as document, resources::common, source},
        inputs::source_runtime,
    },
};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

#[derive(Clone, Copy)]
enum ProducerTool {
    Current,
    Published,
}

pub(in crate::recovery::source::evidence) fn preflight_stop(
    backend: &Path,
    receipt: &Path,
    start: &Value,
) -> Result<()> {
    preflight_stop_with_tool(backend, receipt, start, &std::env::current_exe()?)
}

fn preflight_stop_with_tool(
    backend: &Path,
    path: &Path,
    start: &Value,
    current: &Path,
) -> Result<()> {
    let descriptor = common::binding(path)?;
    let receipt = common::read_bound(backend, &descriptor, "停止预检来源运行收据")?;
    let directory = receipt_directory(path)?;
    document::exact(
        &receipt,
        &source_runtime::fields(
            receipt.get("recovery").is_some(),
            receipt.get("retry").is_some(),
        ),
        "停止预检来源运行收据",
    )?;
    let start_path = common::bound_file(backend, start, "停止预检来源 START")?;
    let results = start_path
        .parent()
        .filter(|path| path.file_name().is_some_and(|name| name == "results"))
        .ok_or("停止预检 START 必须属于原账本 results")?;
    let number = start_path
        .file_stem()
        .and_then(|name| name.to_str())
        .and_then(|name| name.parse::<u64>().ok())
        .filter(|number| *number > 0)
        .ok_or("停止预检 START 序号无效")?;
    let generation = results.parent().ok_or("停止预检缺少原账本")?;
    let retry = source_runtime::is_retry_directory(directory);
    if !matches!(receipt["format_version"].as_u64(), Some(3 | 4))
        || receipt["kind"] != "restore-source-runtime"
        || receipt["status"] != "source_runtime_verified"
        || receipt["restore_qualified"] != false
        || receipt["source_generation"] != *start
        || directory.parent() != Some(generation.join(format!("g{number:04}")).as_path())
        || retry != receipt.get("retry").is_some()
        || retry
            && (receipt["format_version"] != 4
                || receipt.get("recovery").is_some()
                || !receipt["retry"].is_object())
    {
        return Err("停止预检必须绑定同一 START 已验证的来源运行收据及原代次目录".into());
    }
    let binding = &receipt["producer"]["intent"];
    let tool = published_tool(backend, directory, binding)?;
    let intent = common::read_bound(backend, binding, "停止预检原生产者意图")?;
    let current: Value = serde_json::from_str(
        &crate::rate_limit::tool_binding(current)?.ok_or("停止预检不能绑定当前原生工具")?,
    )?;
    if tool != Path::new(document::text(&current["path"], "停止预检当前工具路径")?)
        || intent["source_generation"] != *start
    {
        return Err("停止预检必须使用同一 START 的原生产者工具路径".into());
    }
    verify_retry(backend, directory, &receipt)?;
    preflight_tool_bytes(backend, directory, &intent["staging"], &tool, &current)?;
    common::bound_file(backend, &descriptor, "停止预检来源运行收据")?;
    Ok(())
}

fn preflight_tool_bytes(
    backend: &Path,
    directory: &Path,
    binding: &Value,
    tool: &Path,
    current: &Value,
) -> Result<()> {
    let path = common::bound_file(backend, binding, "停止预检原生产者 staging")?;
    let manifest = common::read_bound(backend, binding, "停止预检原生产者 staging")?;
    if path != directory.join("source-tools").join("manifest.json")
        || manifest["format_version"] != 2
        || manifest["kind"] != "restore-source-native-staging"
        || manifest["runtime_modules"]
            != json!([{"path":tool,"bytes":current["bytes"],"sha256":current["sha256"]}])
    {
        return Err("停止预检原生产者 staging 或工具字节与原登记不同".into());
    }
    Ok(())
}

pub(in crate::recovery::source::evidence) fn verify(
    backend: &Path,
    descriptor: &Value,
    live: bool,
) -> Result<Value> {
    verify_with_tool(backend, descriptor, live, ProducerTool::Current)
}

/// 由已发布 STOP 的读取方调用，以同代原生产者为准复核全部已封存证据。
pub(in crate::recovery::source::evidence) fn verify_published(
    backend: &Path,
    descriptor: &Value,
) -> Result<Value> {
    verify_with_tool(backend, descriptor, false, ProducerTool::Published)
}

fn verify_with_tool(
    backend: &Path,
    descriptor: &Value,
    live: bool,
    mode: ProducerTool,
) -> Result<Value> {
    let path = common::bound_file(backend, descriptor, "来源运行收据")?;
    let directory = receipt_directory(&path)?;
    let receipt = common::read_bound(backend, descriptor, "来源运行收据")?;
    let recovered = policy(
        "runtime-schema",
        json!({"backend":backend,"directory":directory,"value":receipt}),
    )?["recovered"]
        .as_bool()
        .ok_or("来源运行收据恢复选择无效")?;
    let selection = policy(
        "runtime-facts",
        json!({"backend":backend,"receipt":receipt}),
    )?;
    if recovered && live && source::current(backend)? != selection["successor"] {
        return Err("来源运行恢复工具与已绑定的干净后继不同".into());
    }
    let facts = running::load(backend, &receipt["source_generation"], live, recovered)?;
    let trusted_warm = warm::mode(&facts)?;
    if trusted_warm != (receipt["format_version"].as_u64() == Some(4)) || trusted_warm && recovered
    {
        return Err("来源核验收据版本与已登记的 Redis 模式不同".into());
    }
    policy(
        "facts-binding",
        json!({"directory":directory,"generation":facts["output"],
        "receipt":receipt,"lineage":facts["receipt"]["dataset_lineage"]}),
    )?;
    verify_retry(backend, directory, &receipt)?;
    let intent = &receipt["producer"]["intent"];
    let tool = match mode {
        ProducerTool::Current => PathBuf::from(document::text(
            &crate::rate_limit::current_tool_binding()?["path"],
            "原生协调工具",
        )?),
        ProducerTool::Published => published_tool(backend, directory, intent)?,
    };
    let node = producer(backend, directory, &facts, recovered, &tool)?;
    let verified = model::result_with_sessions(
        &json!({"value":node["stdout"],"lineage":facts["lineage"],
        "start":receipt["source_generation"],"lineage_descriptor":receipt["dataset_lineage"]}),
        trusted_warm,
    )?;
    policy(
        "login-stored",
        json!({"backend":backend,"directory":directory,"descriptor":receipt["login_audit"],
        "lineage":facts["lineage"],"subjects":verified["subjects"],"started_at":receipt["started_at"]}),
    )?;
    let verify_image = |key: &str| {
        images::verify(
            backend,
            &receipt[key],
            &facts["selected"],
            &facts["source"]["request"],
            &facts["receipt"]["source_registration"],
        )
    };
    let before = verify_image("before")?;
    let after = verify_image("after")?;
    let (cleanup, effects) = checked_effects(
        backend,
        directory,
        &receipt,
        &facts,
        &verified,
        [&before["image"], &after["image"]],
        trusted_warm,
    )?;
    if recovered {
        let chain = policy(
            "recovery-chain",
            json!({"backend":backend,"directory":directory,
            "descriptor":receipt["recovery"],"receipt":receipt,"cleanup":cleanup}),
        )?;
        staging::validate_source(&chain["successor"])?;
    }
    policy(
        "runtime-final",
        json!({"backend":backend,"directory":directory,"descriptor":descriptor,
        "receipt":receipt,"before":before["image"],"expected_before":facts["running"]["image"],
        "effects":effects,"cleanup":cleanup,"recovered":recovered}),
    )?;
    if matches!(mode, ProducerTool::Published) {
        common::bound_file(backend, intent, "已发布来源原生产者意图")?;
    }
    verify_retry(backend, directory, &receipt)?;
    Ok(
        json!({"receipt":receipt,"before":before,"after":after,"producer":node["producer"],"lineage":facts["lineage"],"facts":facts}),
    )
}

fn receipt_directory(path: &Path) -> Result<&Path> {
    path.parent()
        .filter(|directory| {
            source_runtime::is_verification_directory(directory)
                && path
                    .file_name()
                    .is_some_and(|name| name == "source-runtime.json")
        })
        .ok_or_else(|| "来源运行收据必须是同代已登记验证目录中的 source-runtime.json".into())
}

fn verify_retry(backend: &Path, directory: &Path, receipt: &Value) -> Result<()> {
    if !source_runtime::is_retry_directory(directory) {
        return Ok(());
    }
    let binding = &receipt["retry"];
    let intent = common::bound_file(backend, binding, "来源接续意图")?;
    if intent != directory.join(source_runtime::RETRY_INTENT) {
        return Err("来源接续意图必须属于该代重试目录".into());
    }
    let generation = directory.parent().ok_or("来源接续缺少同代目录")?;
    let expected = common::read_bound(backend, binding, "来源接续意图")?;
    verification_attempt::check(
        backend,
        generation,
        directory,
        &receipt["source_generation"],
        &expected,
    )
}

fn checked_effects(
    backend: &Path,
    directory: &Path,
    receipt: &Value,
    facts: &Value,
    verified: &Value,
    [before, after]: [&Value; 2],
    trusted_warm: bool,
) -> Result<(Value, Value)> {
    if trusted_warm {
        let (cleanup, mirrors) =
            warm::observation(backend, directory, receipt, before, facts, verified)?;
        let effects = warm::effects(
            backend,
            before,
            after,
            verified,
            &receipt["producer"],
            &cleanup,
            &mirrors,
        )?;
        return Ok((cleanup, effects));
    }
    let cleanup = cleanup(
        backend,
        directory,
        &receipt["cache_cleanup"],
        &verified["subjects"],
    )?;
    let effects = model::write_effects(&json!({"before":before,"after":after}))?;
    Ok((cleanup, effects))
}

fn published_tool(backend: &Path, directory: &Path, binding: &Value) -> Result<PathBuf> {
    let path = common::bound_file(backend, binding, "已发布来源原生产者意图")?;
    if path != directory.join("source-producer-intent.json") {
        return Err("已发布来源原生产者意图必须属于同一 verification".into());
    }
    let intent = document::read(&path)?;
    let executable = PathBuf::from(document::text(
        &intent["executable"],
        "已发布来源原生产者程序",
    )?);
    if intent["format_version"].as_u64() != Some(2)
        || intent["kind"] != "restore-source-producer-intent"
        || !executable.is_absolute()
        || common::binding(&path)? != *binding
    {
        return Err("已发布来源原生产者意图或程序绑定无效".into());
    }
    Ok(executable)
}

fn producer(
    backend: &Path,
    directory: &Path,
    facts: &Value,
    historical: bool,
    tool: &Path,
) -> Result<Value> {
    let private: BTreeMap<String, String> =
        serde_json::from_value(facts["environment"]["environment"].clone())?;
    let environment = environment::configured(&private)?;
    producer::Inputs {
        backend,
        execution: Path::new(document::text(&facts["execution"], "来源执行树")?),
        directory,
        start: &facts["start_descriptor"],
        lineage: &facts["receipt"]["dataset_lineage"],
        environment: &environment,
        tool,
        coordinator: &facts["coordinator_source"],
        execution_sha: document::text(&facts["request"]["expected_backend_sha"], "来源执行 SHA")?,
        historical,
    }
    .verify()
}

fn cleanup(
    backend: &Path,
    directory: &Path,
    descriptor: &Value,
    subjects: &Value,
) -> Result<Value> {
    let path = common::bound_file(backend, descriptor, "来源缓存清理收据")?;
    if path != directory.join("cache-cleanup.json") {
        return Err("来源缓存清理必须属于同代 verification".into());
    }
    let value = common::read_bound(backend, descriptor, "来源缓存清理收据")?;
    ready::policy::cache_attempt::receipt(
        &json!({"backend":backend,"directory":directory,"value":value,"subjects":subjects}),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    struct StopFixture {
        _temporary: tempfile::TempDir,
        backend: PathBuf,
        root: PathBuf,
        directory: PathBuf,
        tool: PathBuf,
        start: Value,
        receipt: PathBuf,
    }

    fn stop_fixture() -> StopFixture {
        let backend = crate::workspace::root_dir();
        let local = backend.join(".local-tests");
        std::fs::create_dir_all(&local).unwrap();
        let temporary = tempfile::tempdir_in(local).unwrap();
        let root = crate::recovery::fixture_control::portable_path(
            &temporary.path().canonicalize().unwrap(),
        );
        let directory = root.join("g0001").join("verification");
        std::fs::create_dir_all(directory.join("source-tools")).unwrap();
        std::fs::create_dir(root.join("results")).unwrap();
        let tool = root.join("original-xtask.exe");
        std::fs::write(&tool, b"same tool").unwrap();
        let start_path = root.join("results").join("0001.json");
        document::write_new(
            &start_path,
            &json!({"status":"seed_source_generation_running"}),
        )
        .unwrap();
        let start = common::binding(&start_path).unwrap();
        let manifest = directory.join("source-tools").join("manifest.json");
        document::write_new(&manifest, &json!({"format_version":2,
            "kind":"restore-source-native-staging","runtime_modules":[common::binding(&tool).unwrap()]}))
            .unwrap();
        let intent = directory.join("source-producer-intent.json");
        document::write_new(
            &intent,
            &json!({"format_version":2,
            "kind":"restore-source-producer-intent","executable":tool,
            "source_generation":start,"staging":common::binding(&manifest).unwrap()}),
        )
        .unwrap();
        let receipt = directory.join("source-runtime.json");
        document::write_new(&receipt, &json!({
            "format_version":4,"kind":"restore-source-runtime","status":"source_runtime_verified",
            "source_generation":start,"dataset_lineage":null,"before":null,"after":null,
            "producer":{"intent":common::binding(&intent).unwrap()},"verification":null,
            "login_audit":null,"cache_cleanup":null,"evidence":null,"write_effects":null,
            "started_at":null,"verified_at":null,"remote_writes":0,"restore_qualified":false,
        })).unwrap();
        StopFixture {
            _temporary: temporary,
            backend,
            root,
            directory,
            tool,
            start,
            receipt,
        }
    }

    fn fixture_bytes(root: &Path) -> BTreeMap<PathBuf, Option<Vec<u8>>> {
        let mut files = BTreeMap::new();
        for entry in std::fs::read_dir(root).unwrap() {
            let entry = entry.unwrap();
            let name = PathBuf::from(entry.file_name());
            if entry.file_type().unwrap().is_dir() {
                files.insert(name.clone(), None);
                for (relative, bytes) in fixture_bytes(&entry.path()) {
                    files.insert(name.join(relative), bytes);
                }
            } else {
                files.insert(name, Some(std::fs::read(entry.path()).unwrap()));
            }
        }
        files
    }

    #[test]
    fn stop_preflight_accepts_only_the_bound_current_tool_without_writes() {
        let fixture = stop_fixture();
        let before = fixture_bytes(&fixture.root);
        preflight_stop_with_tool(
            &fixture.backend,
            &fixture.receipt,
            &fixture.start,
            &fixture.tool,
        )
        .unwrap();
        assert_eq!(fixture_bytes(&fixture.root), before);
    }

    #[test]
    fn stop_preflight_rejects_foreign_start_tool_and_missing_intent_without_writes() {
        for fault in [
            "start",
            "tool-path",
            "tool-bytes",
            "intent",
            "directory",
            "staging",
        ] {
            let fixture = stop_fixture();
            let mut start = fixture.start.clone();
            let mut tool = fixture.tool.clone();
            let mut receipt = fixture.receipt.clone();
            let expected = match fault {
                "start" => {
                    let path = fixture.root.join("results").join("0002.json");
                    std::fs::copy(fixture.root.join("results").join("0001.json"), &path).unwrap();
                    start = common::binding(&path).unwrap();
                    Some("同一 START 已验证")
                }
                "tool-path" => {
                    tool = fixture.root.join("other-xtask.exe");
                    std::fs::copy(&fixture.tool, &tool).unwrap();
                    assert_eq!(
                        common::binding(&tool).unwrap()["sha256"],
                        common::binding(&fixture.tool).unwrap()["sha256"]
                    );
                    Some("原生产者工具路径")
                }
                "tool-bytes" => {
                    std::fs::write(&fixture.tool, b"evil tool").unwrap();
                    Some("工具字节与原登记不同")
                }
                "intent" => {
                    std::fs::remove_file(fixture.directory.join("source-producer-intent.json"))
                        .unwrap();
                    None
                }
                "directory" => {
                    let directory = fixture.root.join("other");
                    std::fs::create_dir(&directory).unwrap();
                    receipt = directory.join("source-runtime.json");
                    std::fs::copy(&fixture.receipt, &receipt).unwrap();
                    Some("已登记验证目录")
                }
                "staging" => {
                    std::fs::write(
                        fixture.directory.join("source-tools").join("manifest.json"),
                        b"{}",
                    )
                    .unwrap();
                    None
                }
                _ => unreachable!(),
            };
            let before = fixture_bytes(&fixture.root);
            let error = preflight_stop_with_tool(&fixture.backend, &receipt, &start, &tool)
                .unwrap_err()
                .to_string();
            if let Some(expected) = expected {
                assert!(error.contains(expected), "{fault}: {error}");
            }
            assert_eq!(fixture_bytes(&fixture.root), before, "{fault}");
        }
    }

    #[test]
    fn published_tool_selects_only_the_bound_same_generation_intent() {
        let fixture = tempfile::tempdir().unwrap();
        let backend = crate::recovery::fixture_control::portable_path(
            &fixture.path().canonicalize().unwrap(),
        );
        let directory = backend.join(".local-tests/g0001/verification");
        let sibling = backend.join(".local-tests/g0002/verification");
        std::fs::create_dir_all(&directory).unwrap();
        std::fs::create_dir_all(&sibling).unwrap();
        let executable = backend.join("frozen/original-xtask.exe");
        let intent = json!({"format_version":2,"kind":"restore-source-producer-intent",
            "executable":executable});
        let file = directory.join("source-producer-intent.json");
        let other = sibling.join("source-producer-intent.json");
        document::write_new(&file, &intent).unwrap();
        std::fs::copy(&file, &other).unwrap();
        let binding = common::binding(&file).unwrap();
        assert_eq!(
            published_tool(&backend, &directory, &binding).unwrap(),
            executable
        );
        let other_binding = common::binding(&other).unwrap();
        assert_eq!(binding["sha256"], other_binding["sha256"]);
        assert!(published_tool(&backend, &directory, &other_binding).is_err());

        let mut changed = intent;
        changed["executable"] = json!("redirected.exe");
        document::write_replace(&file, &changed).unwrap();
        assert!(published_tool(&backend, &directory, &binding).is_err());
        let changed_binding = common::binding(&file).unwrap();
        assert!(published_tool(&backend, &directory, &changed_binding).is_err());
    }
}
