//! 只消费已通过真实 RustFS 就绪检查、在上层签收处失败的唯一操作。
//! 原阶段保持 failed；独立收据不能授权再启动 RustFS 或恢复数据。
use super::*;
use crate::recovery::clone::native::lifecycle::identity;

const FAILED_STATE: &str = "651661f7ce27f1afcc59d2605c01ad7c145d77db9afef14712ac8040474dee7e";
const FAILED: &str = "306b0e75eb37a3c602f4236960325fd600755d0e02590e64732f894e337c19b6";
const READY: &str = "2d9a526950ef78935b1f21479edb62e36553a0b75cbbe30876986890cddeb27f";
const TERMINAL: &str = "fd29f5580a37f4eb018529c08b8c8bfaed96cc9176cd006f569fecdcb5db361f";
const OLD_CONTROLLER: &str = "b53e5c55fdcf7b3a29fbeec4aa43e6acbf1c457da8be0becc35a3d1cac8a1a11";

fn exact(path: &Path, expected: &str) -> Result<Value> {
    let b = common::binding(path)?;
    if b["sha256"] != expected {
        return Err(format!(
            "接续原件摘要变化：{}",
            path.file_name().unwrap_or_default().to_string_lossy()
        )
        .into());
    }
    Ok(b)
}

fn require_failed(ledger: &Value) -> Result<&Value> {
    let [attempt] = state::attempts(ledger)? else {
        return Err("双后继必须只有一个原失败阶段".into());
    };
    if attempt["status"] != "failed"
        || attempt["mode"] != MODE
        || attempt["stage"] != STAGE
        || attempt["number"] != 1
        || attempt["error_type"] != "StageError"
        || attempt.get("result") != Some(&Value::Null)
    {
        return Err("只允许原双后继的唯一未签收失败".into());
    }
    Ok(attempt)
}

fn intent(child: &Path, owner: &Value) -> Result<Value> {
    identity::validate(owner, child)?;
    Ok(
        json!({"format_version":1,"kind":"candidate-dual-redis-only",
        "state":exact(&child.join("state.json"),FAILED_STATE)?,
        "failure":exact(&child.join("failure-0001.json"),FAILED)?,
        "ready":exact(&child.join("rustfs").join("ready.json"),READY)?,
        "terminal_sha256":TERMINAL,"owner":owner,"automatic_retry":false}),
    )
}

pub(in crate::recovery) fn verify_reconciliation(
    backend: &Path,
    child: &Path,
    result: &Value,
) -> Result<()> {
    let binding = &result["reconciliation"];
    let item = common::read_bound(backend, binding, "只接续 Redis 意图")?;
    if item["owner"]["manifest_sha256"] != result["manifest"]["sha256"]
        || binding != &common::binding(&child.join("reconcile-intent.json"))?
        || item != intent(child, &item["owner"])?
        || result["controller"] != exact(&state::controller_path(child, 1), OLD_CONTROLLER)?
        || result["rustfs"]["ready"] != item["ready"]
        || result["manifest"] != state::manifest_binding(child)?
        || result["remote_writes"] != 0
        || common::read_bound(
            backend,
            &common::binding(&child.join("reconciled.json"))?,
            "只接续签收",
        )? != *result
    {
        return Err("独立接续没有绑定原失败、原就绪或唯一意图".into());
    }
    require_failed(&state::load(child, true)?)?;
    Ok(())
}

fn before(child: &Path, locked: bool) -> Result<()> {
    let mut allowed = BTreeSet::from(
        [
            "manifest.json",
            "state.json",
            "controller-0001.json",
            "failure-0001.json",
            "terminal.json",
            "rustfs",
            "results",
        ]
        .map(String::from),
    );
    if locked {
        allowed.insert(String::from("run.lock"));
    }
    for entry in fs::read_dir(child)? {
        let entry = entry?;
        let name = entry
            .file_name()
            .into_string()
            .map_err(|_| "未识别的后继文件名")?;
        if !allowed.remove(&name) || digest::linked(&fs::symlink_metadata(entry.path())?) {
            return Err("原子账本有意图、额外输出、控制锁或链接，禁止再次启动".into());
        }
    }
    if !allowed.is_empty()
        || fs::read_dir(child.join("results"))?
            .next()
            .transpose()?
            .is_some()
    {
        return Err("双后继文件不全或存在其他阶段结果".into());
    }
    Ok(())
}

struct Partial {
    terminal: Value,
    next: Value,
    rustfs: Value,
    controller: Value,
    protected: ProtectedInputs,
}

impl Partial {
    fn open(backend: &Path, seed: &Path, child: &Path) -> Result<Self> {
        before(child, false)?;
        let manifest = document::read(&child.join("manifest.json"))?;
        exact(
            &child.join("manifest.json"),
            "8e68e935639bc8c2d11135cbdbf98db6f43ae08d4db44f92a2a9f479fdba0104",
        )?;
        let controller = exact(&state::controller_path(child, 1), OLD_CONTROLLER)?;
        let old = common::read_bound(backend, &controller, "原控制器")?;
        let identity = &old["owner"]["identity"];
        let pid = u32::try_from(identity["pid"].as_u64().ok_or("缺少旧控制器 PID")?)?;
        if common::process_identity(pid)?.is_some() {
            return Err("原控制器仍在或 PID 被复用".into());
        }
        let original = common::read_bound(backend, &manifest["registration"], "原初始化登记")?;
        let mut paths = dual_terminal::originals(backend, seed, &original["request"])?;
        let source_files = paths
            .iter()
            .map(|p| common::binding(p))
            .collect::<Result<Vec<_>>>()?;
        let publication = common::bound_file(backend, &manifest["successor_request"], "后继请求")?
            .with_file_name("published.json");
        paths.insert(publication.clone());
        paths.extend(
            [
                "state.json",
                "manifest.json",
                "controller-0001.json",
                "failure-0001.json",
                "terminal.json",
                "rustfs/request.json",
                "rustfs/ready.json",
                "rustfs/actor.json",
                "rustfs/actor-binding.json",
                "rustfs/process.json",
                "rustfs/launch.json",
                "rustfs/rustfs-tree.json",
            ]
            .map(|v| child.join(v)),
        );
        for key in ["registration", "successor_request", "review", "bootstrap"] {
            paths.insert(common::bound_file(backend, &manifest[key], "原运行登记")?);
        }
        for entry in fs::read_dir(child.join("rustfs"))? {
            let entry = entry?;
            if entry.path().extension().is_some_and(|e| e == "json") {
                paths.insert(common::common_file(backend, &entry.path(), "原服务签收")?);
            }
        }
        let protected = ProtectedInputs::open(paths)?;
        let initial = intent(child, &old["owner"])?;
        let terminal = common::read_bound(backend, &manifest["terminal"], "双终态")?;
        let next = common::read_bound(backend, &manifest["successor_request"], "后继请求")?;
        require_authority(
            &manifest["registration"],
            &document::read(&publication)?,
            &manifest["successor_request"],
            &terminal,
            TERMINAL,
        )?;
        if common::binding(&publication)?["sha256"] != PUBLISHED
            || terminal["files"] != Value::Array(source_files)
            || dual_terminal::originals(backend, seed, &original["request"])?
                .iter()
                .map(|p| common::binding(p))
                .collect::<Result<Vec<_>>>()?
                != terminal["files"]
                    .as_array()
                    .ok_or("缺少原件集合")?
                    .as_slice()
            || digest::plan_hash(&terminal)? != TERMINAL
            || manifest["registration"]["sha256"] != ORIGINAL
            || manifest["successor_request"]["sha256"] != REQUEST
            || state::manifest_binding(child)? != common::binding(&child.join("manifest.json"))?
        {
            return Err("原终态、登记或后继签收不匹配".into());
        }
        let ledger = state::load(child, true)?;
        query::dual_storage_history(backend, child, require_failed(&ledger)?)?;
        let ready = common::read_bound(backend, &initial["ready"], "原 RustFS 就绪")?;
        let rustfs = json!({"kind":"candidate-dual-rustfs-started","storage":ready["storage"],
            "ready":initial["ready"],"manifest":state::manifest_binding(child)?,"controller":controller});
        query::check_dual_storage(backend, child, &rustfs)?;
        dual::preflight_existing(backend, seed, child, &terminal, &next)?;
        protected.assert_unchanged()?;
        Ok(Self {
            terminal,
            next,
            rustfs,
            controller,
            protected,
        })
    }
}

pub(in crate::recovery) fn reconcile(backend: &Path, root: &Path, write: bool) -> Result<Value> {
    let seed = common::local_directory(backend, root, "原服务账本")?;
    let child = seed.join("candidate-source-export").join("dual-successor");
    common::local_directory(backend, &child, "原双后继目录")?;
    if owner_observation(&seed)?.is_some() {
        return Err("原服务账本有其他控制器".into());
    }
    let process = ProcessGuard::acquire_existing(&seed)?;
    let sample = Partial::open(backend, &seed, &child)?;
    before(&child, false)?;
    process.check()?;
    if !write {
        sample.protected.assert_unchanged()?;
        return Ok(
            json!({"status":"dual_redis_only_verified","state_sha256":FAILED_STATE,
            "ready_sha256":READY,"remote_writes":0,"automatic_retry":false}),
        );
    }
    let result = locked(&seed, |outer| {
        let guard = || {
            process.check()?;
            outer.verify()?;
            sample.protected.assert_unchanged()?;
            query::check_dual_storage(backend, &child, &sample.rustfs)
        };
        guard()?;
        let receipt = locked(&child, |inner| {
            let live = || {
                inner.verify()?;
                guard()
            };
            live()?;
            before(&child, true)?;
            let owner = owner_observation(&child)?.ok_or("接续锁缺失")?.1;
            if owner["identity"] != owner_observation(&seed)?.ok_or("服务锁缺失")?.1["identity"]
            {
                return Err("双锁控制器不同".into());
            }
            let signed = intent(&child, &owner)?;
            let path = child.join("reconcile-intent.json");
            document::write_new(&path, &signed)?;
            let held = ProtectedInputs::open([path.clone()])?;
            let check = || {
                live()?;
                held.assert_unchanged()?;
                if document::read(&path)? != signed {
                    return Err("只接续 Redis 意图漂移".into());
                }
                Ok(())
            };
            let operation = (|| -> Result<Value> {
                check()?;
                let redis = dual::start(
                    backend,
                    &seed,
                    &child,
                    &sample.terminal,
                    &sample.next,
                    &check,
                )?;
                dual::verify(
                    backend,
                    &seed,
                    &child,
                    &sample.terminal,
                    &sample.next,
                    &redis,
                    &check,
                )?;
                check()?;
                let value = json!({"format_version":1,"kind":"candidate-dual-service-started",
                    "manifest":state::manifest_binding(&child)?,"controller":sample.controller,
                    "rustfs":sample.rustfs,"redis":redis,"remote_writes":0,"reconciliation":common::binding(&path)?});
                let file = child.join("reconciled.json");
                document::write_new(&file, &value)?;
                super::verify_reconciliation(backend, &child, &value)?;
                check()?;
                common::binding(&file)
            })();
            held.finish(operation)
        })?;
        guard()?;
        let value = common::read_bound(backend, &receipt, "只接续结果")?;
        verify_reconciliation(backend, &child, &value)?;
        query::dual_storage_history(
            backend,
            &child,
            require_failed(&state::load(&child, true)?)?,
        )?;
        dual::verify(
            backend,
            &seed,
            &child,
            &sample.terminal,
            &sample.next,
            &value["redis"],
            &guard,
        )?;
        let seal = json!({"format_version":1,"kind":"candidate-dual-verified","terminal_sha256":TERMINAL,
            "receipt":receipt,"remote_writes":0});
        let file = child.join("verified.json");
        guard()?;
        document::write_new(&file, &seal)?;
        if document::read(&file)? != seal {
            return Err("后继签收复读不一致".into());
        }
        guard()?;
        Ok(json!({"status":"dual_redis_only_reconciled","receipt":receipt,"remote_writes":0}))
    });
    sample.protected.finish(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn dual_successor_only_reconciles_exact_failure_without_result() {
        let mut ledger = json!({"attempts":[{"number":1,"mode":MODE,"stage":STAGE,"status":"failed","error_type":"StageError","result":null}]});
        assert!(require_failed(&ledger).is_ok());
        for (field, value) in [
            ("result", json!({})),
            ("status", json!("running")),
            ("mode", json!("initial")),
            ("number", json!(2)),
            ("error_type", json!("Unknown")),
        ] {
            let mut changed = ledger.clone();
            changed["attempts"][0][field] = value;
            assert!(require_failed(&changed).is_err());
        }
        ledger["attempts"][0]
            .as_object_mut()
            .unwrap()
            .remove("result");
        assert!(require_failed(&ledger).is_err());
    }
    #[test]
    fn dual_successor_rejects_pending_or_extra_files() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let root = dir.path();
        for name in [
            "manifest.json",
            "state.json",
            "controller-0001.json",
            "failure-0001.json",
            "terminal.json",
        ] {
            fs::write(root.join(name), b"{}")?;
        }
        for name in ["rustfs", "results"] {
            fs::create_dir(root.join(name))?;
        }
        before(root, false)?;
        assert!(before(root, true).is_err());
        fs::create_dir(root.join("run.lock"))?;
        assert!(before(root, false).is_err());
        before(root, true)?;
        fs::write(root.join("reconcile-intent.json"), b"{}")?;
        assert!(before(root, true).is_err());
        Ok(())
    }
}
