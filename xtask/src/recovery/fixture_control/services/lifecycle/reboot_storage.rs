//! 本次双侧存储后继的角色接线。调用方负责核准、父子锁、阶段切换和最终签收。
//! 不处理业务、不改变原服务 state.json、不写 Redis 归属或初始化任何桶。
use super::{
    super::{context, readonly, tree_control},
    export_storage,
};
use crate::{
    Result,
    recovery::{
        clone::native::{
            cache::{self, candidate::reboot::Cache, host_control},
            digest, json as document,
            lifecycle::{identity, lock, state},
            resources::common,
            target_verify::{authority, guard::Inputs},
        },
        fixture_control::services::storage::{self, reboot},
    },
};
use serde_json::{Value, json};
use std::{
    fs,
    path::{Path, PathBuf},
};

struct Plan<'a> {
    backend: &'a Path,
    run: &'a Path,
    child: PathBuf,
    original: reboot::Original,
    private: Value,
    request: Value,
    cache: Cache,
}

impl<'a> Plan<'a> {
    fn load(backend: &'a Path, run: &'a Path) -> Result<Self> {
        let original = reboot::Original::read(backend, run)?;
        let service = &original.service;
        let review = common::bound_file(backend, &service["review"], "原服务审阅")?;
        let bootstrap = common::bound_file(backend, &service["bootstrap"], "原 bootstrap")?;
        let mut runtime = readonly::NativeRuntime::new(backend);
        let value = context::load(&mut runtime, backend, &review, &bootstrap)?;
        let review = &value["documents"]["review"];
        let old = &original.directory;
        let request = document::read(&old.join("rustfs").join("request.json"))?;
        let data = common::directory_identity(backend, &request["data_directory"])?;
        let storage = &review["services"]["rustfs"];
        if value["manifest"] != *service
            || Path::new(document::text(&value["run"], "原服务根")?) != run
            || request["scope_id"] != service["scope_id"]
            || request["executable"] != review["tools"]["rustfs"]
            || request["api_url"] != storage["api"]
            || request["console_url"] != storage["console"]
            || data != Path::new(document::text(&storage["data_dir"], "原对象数据目录")?)
            || request["timeout_seconds"] != 60
        {
            return Err("原服务目录、运行环境或 RustFS 冻结请求与登记不符".into());
        }
        let child = run.join(reboot::CHILD);
        let cache = Cache::read(
            backend,
            old,
            &child,
            document::text(&service["scope_id"], "原服务范围")?,
            review,
        )?;
        Ok(Self {
            backend,
            run,
            child,
            original,
            private: value["private"].clone(),
            request,
            cache,
        })
    }

    fn available(&self) -> Result<()> {
        let executable = &self.request["executable"];
        let path = Path::new(document::text(&executable["path"], "原 RustFS 可执行文件")?);
        crate::local_test_path::validate_external_existing_file(path)?;
        if executable["sha256"] != digest::file(path)?.sha256 {
            return Err("已登记 RustFS 程序原件发生变化".into());
        }
        for key in ["access_key", "secret_key"] {
            common::bound_file(
                self.backend,
                &self.request["credential_files"][key],
                "原存储凭据",
            )?;
        }
        self.storage_idle()?;
        self.cache.preflight(self.backend)
    }

    fn storage_idle(&self) -> Result<()> {
        for key in ["api_url", "console_url"] {
            authority::require_closed(document::text(&self.request[key], "原存储端口")?)?;
        }
        Ok(())
    }

    fn roles(&self) -> [(&'static str, &Value); 2] {
        [("rustfs", &self.request), ("redis", &self.cache.request)]
    }

    fn manifest(&self, write: bool) -> Result<Value> {
        common::local_directory(self.backend, &self.child, "后继账本")?;
        let descriptor = state::manifest_binding(&self.child)?;
        let manifest = common::read_bound(self.backend, &descriptor, "后继清单")?;
        self.original.validate(&manifest)?;
        if write {
            let owner = lock::owner_observation(&self.child)?
                .ok_or("后继缺少控制锁")?
                .1;
            reboot::locked(&self.child, &owner)?;
            if manifest["tool"] != common::binding(&std::env::current_exe()?)?
                || owner["identity"] != identity::current()?
            {
                return Err("后继启动必须由持有两把锁的已签控制器执行".into());
            }
        }
        Ok(manifest)
    }

    fn prepared(&self, manifest: &Value, fresh: bool) -> Result<Value> {
        for (role, request) in self.roles() {
            let dir = self.child.join(role);
            common::local_directory(self.backend, &dir, "新角色目录")?;
            crate::windows_acl::read(&dir)?.verify_mysql(true)?;
            let path = common::common_file(self.backend, &dir.join("request.json"), "新角色请求")?;
            let has_extra = fresh
                && fs::read_dir(&dir)?
                    .collect::<std::io::Result<Vec<_>>>()?
                    .len()
                    != 1;
            if has_extra || document::read(&path)? != *request {
                return Err("角色请求漂移或已有启动痕迹，禁止再次启动".into());
            }
        }
        reboot::sources(&self.child, manifest)
    }

    fn check_controller(&self, controller: &Value, attempt: &Value) -> Result<Value> {
        let bound = common::binding(&state::controller_path(&self.child, 1))?;
        let record = common::read_bound(self.backend, &bound, "后继控制器")?;
        let owner = lock::owner_observation(&self.child)?
            .ok_or("后继控制锁丢失")?
            .1;
        if bound != *controller
            || record["owner"] != owner
            || record["attempt"] != 1
            || record["attempt_sha256"] != digest::plan_hash(attempt)?
        {
            return Err("后继控制器未签认本次唯一启动阶段".into());
        }
        Ok(owner)
    }

    fn hold(&self, running: bool) -> Result<Inputs> {
        let mut paths = self.original.files().to_vec();
        paths.extend([
            self.child.join("manifest.json"),
            self.child.join("state.json"),
            self.child.join("rustfs").join("request.json"),
            self.child.join("redis").join("request.json"),
            state::controller_path(&self.child, 1),
        ]);
        if running {
            paths.extend([
                self.run.join("run.lock").join("owner.json"),
                self.child.join("run.lock").join("owner.json"),
            ]);
        }
        Inputs::open(paths)
    }
}

pub(in crate::recovery) fn preflight(backend: &Path, run: &Path) -> Result<()> {
    let plan = Plan::load(backend, run)?;
    require_absent(&plan.child)?;
    if let Some((_, owner)) = lock::owner_observation(run)?
        && owner["identity"] != identity::current()?
    {
        return Err("原服务锁仍由其他控制器持有".into());
    }
    plan.available()?;
    require_absent(&plan.child)
}

fn require_absent(path: &Path) -> Result<()> {
    match fs::symlink_metadata(path) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error.into()),
        Ok(_) => Err("后继已有角色、输出或未决启动，不覆盖、不重放".into()),
    }
}

fn unique_directory(backend: &Path, dir: &Path) -> Result<()> {
    common::ensure_new_directory(backend, dir, "本次服务角色目录")?;
    crate::windows_acl::secure_directory(dir)?;
    common::local_directory(backend, dir, "本次服务角色目录")?;
    Ok(())
}

pub(in crate::recovery) fn prepare(
    backend: &Path,
    run: &Path,
    guard: &dyn Fn() -> Result<()>,
) -> Result<Value> {
    guard()?;
    let plan = Plan::load(backend, run)?;
    let manifest = plan.manifest(true)?;
    if !state::attempts(&state::load(&plan.child, true)?)?.is_empty() {
        return Err("角色准备只允许新的空后继账本".into());
    }
    for (name, _) in plan.roles() {
        require_absent(&plan.child.join(name))?;
    }
    plan.available()?;
    for (name, request) in plan.roles() {
        guard()?;
        let dir = plan.child.join(name);
        unique_directory(backend, &dir)?;
        guard()?;
        document::write_new(&dir.join("request.json"), request)?;
    }
    guard()?;
    if plan.manifest(true)? != manifest {
        return Err("角色请求准备期间后继清单发生变化".into());
    }
    let sources = plan.prepared(&manifest, true)?;
    guard()?;
    Ok(sources)
}

fn attempt<'a>(ledger: &'a Value, expected: &Value, status: &str) -> Result<&'a Value> {
    let [row] = state::attempts(ledger)? else {
        return Err("存储后继必须是独立的唯一阶段".into());
    };
    if row["status"] != status
        || row["number"] != 1
        || row["stage"] != "storage-target"
        || row["mode"] != "reboot-successor"
        || row["sources"] != *expected
    {
        return Err("存储后继阶段、状态或启动输入变化".into());
    }
    Ok(row)
}

impl Plan<'_> {
    fn storage_receipt(&self, storage: &Value, live: bool) -> Result<Value> {
        let dir = self.child.join("rustfs");
        let ready = common::binding(&dir.join("ready.json"))?;
        let controller = common::binding(&state::controller_path(&self.child, 1))?;
        let expected = json!({
            "storage":storage,"controller":controller,"request":state::manifest_binding(&self.child)?,
            "attempt":1,"listeners":[self.request["api_url"],self.request["console_url"]]
        });
        if common::read_bound(self.backend, &ready, "后继存储就绪")? != expected
            || storage["tree"] != common::binding(&dir.join("rustfs-tree.json"))?
            || storage["process_receipt"] != common::binding(&dir.join("process.json"))?
            || storage["launch_receipt"] != common::binding(&dir.join("launch.json"))?
            || storage["sha256"] != self.request["executable"]["sha256"]
        {
            return Err("存储签收没有绑定本次监督树、就绪和启动原件".into());
        }
        let tree = common::read_bound(self.backend, &storage["tree"], "本次存储监督树")?;
        let old = document::read(
            &self
                .original
                .directory
                .join("rustfs")
                .join("rustfs-tree.json"),
        )?;
        let manifest = document::read(&self.child.join("manifest.json"))?;
        check_tree(&tree, &old, storage, &manifest, &dir)?;
        if live {
            export_storage::verify_running(self.backend, &self.request, storage, &tree)?;
        }
        Ok(
            json!({"request":common::binding(&dir.join("request.json"))?,"ready":ready,"storage":storage}),
        )
    }

    fn receipt(&self, storage: &Value, runtime: &Value, live: bool) -> Result<Value> {
        let controller = common::binding(&state::controller_path(&self.child, 1))?;
        let record = common::read_bound(self.backend, &controller, "后继控制器")?;
        let manifest = state::manifest_binding(&self.child)?;
        let service = common::read_bound(self.backend, &manifest, "后继清单")?;
        let rustfs = self.storage_receipt(storage, live)?;
        let redis = self.cache.receipt(
            self.backend,
            runtime,
            &service["tool"],
            &record["owner"]["identity"],
        )?;
        if live {
            self.cache.observe(self.backend, runtime)?;
        }
        Ok(json!({
            "format_version":1,"kind":"fixture-reboot-storage-started",
            "manifest":manifest,"controller":controller,"terminal":service["terminal"],
            "rustfs":rustfs,"redis":redis,"remote_writes":0,"resources_deleted":false,
            "marker_write_authorized":false,"automatic_retry_permitted":false
        }))
    }
}

fn check_tree(
    tree: &Value,
    old: &Value,
    storage: &Value,
    manifest: &Value,
    directory: &Path,
) -> Result<()> {
    let started = |identity: &Value| -> Result<u64> {
        common::validate_process_identity(identity)?;
        Ok(document::text(&identity["started"], "进程创建时刻")?.parse()?)
    };
    if tree["format_version"] != 2
        || tree["kind"] != "full-stack-process-tree"
        || tree["role"] != "rustfs"
        || tree["scope_id"] != manifest["scope_id"]
        || tree["process"] != storage["identity"]
        || tree["process"]["executable"] != old["process"]["executable"]
        || tree["supervisor"]["executable"] != manifest["tool"]["path"]
        || tree["monitor"]["executable"] != manifest["tool"]["path"]
        || tree["operation_id"] == old["operation_id"]
        || tree["group_id"] != tree["supervisor"]["pid"]
        || Path::new(document::text(&tree["runtime_directory"], "后继监督目录")?) != directory
        || started(&tree["monitor"])? <= started(&old["process"])?
        || started(&tree["supervisor"])? <= started(&tree["monitor"])?
        || started(&tree["process"])? <= started(&tree["supervisor"])?
    {
        return Err("新存储服务必须绑定本代控制器、原程序和完整新监督树".into());
    }
    Ok(())
}

fn launch_pair(
    storage: impl FnOnce() -> Result<Value>,
    cache: impl FnOnce(&Value) -> Result<Value>,
    seal: impl FnOnce(&Value, &Value) -> Result<Value>,
    cleanup: impl FnOnce(&Value, Option<&Value>) -> Result<()>,
) -> Result<Value> {
    // 两种原生启动器各自处理尚未返回签收的部分启动。这里只对已接收的新代调用一次回收。
    let rustfs = storage()?;
    let mut redis = None;
    let result = (|| {
        redis = Some(cache(&rustfs)?);
        seal(&rustfs, redis.as_ref().ok_or("缺少新缓存签收")?)
    })();
    match result {
        Ok(receipt) => Ok(receipt),
        Err(error) => {
            let closed = cleanup(&rustfs, redis.as_ref());
            let phase = if redis.is_some() {
                "双服务终检"
            } else {
                "存储就绪后缓存启动"
            };
            let cause = cache::primitive_message(error.as_ref())
                .unwrap_or_else(|| storage::safe_reason(error.as_ref()));
            let status = match closed {
                Ok(()) => "本次已接收的新角色已核对退出",
                Err(_) => "新角色清理未确认，保留原件只读对账",
            };
            Err(format!("{phase}失败：{cause}；{status}；禁止重放").into())
        }
    }
}

pub(in crate::recovery) fn start(
    backend: &Path,
    run: &Path,
    controller: &Value,
    guard: &dyn Fn() -> Result<()>,
) -> Result<Value> {
    guard()?;
    let plan = Plan::load(backend, run)?;
    let held = plan.hold(true)?;
    let manifest = plan.manifest(true)?;
    let descriptor = state::manifest_binding(&plan.child)?;
    let sources = plan.prepared(&manifest, true)?;
    let ledger = state::load(&plan.child, true)?;
    let row = attempt(&ledger, &sources, "running")?;
    plan.check_controller(controller, row)?;
    plan.available()?;
    let check = || {
        guard()?;
        held.check_identities()
    };
    let storage = || {
        check()?;
        storage::start(
            storage::Start {
                backend,
                request: &plan.request,
                private: &plan.private,
                output: &plan.child.join("rustfs"),
                manifest: &descriptor,
                controller,
                number: 1,
            },
            check,
        )
    };
    let cache = |rustfs: &Value| {
        let live = || {
            check()?;
            plan.storage_receipt(rustfs, true)?;
            check()
        };
        plan.cache.start(backend, &plan.private, &live)
    };
    let seal = |rustfs: &Value, runtime: &Value| {
        check()?;
        let receipt = plan.receipt(rustfs, runtime, true)?;
        held.check()?;
        check()?;
        Ok(receipt)
    };
    let result = launch_pair(storage, cache, seal, |rustfs, runtime| {
        plan.rollback(rustfs, runtime, &check)
    });
    if result.is_err() {
        return end(result, held.check());
    }
    result
}

fn end<T>(result: Result<T>, after: Result<()>) -> Result<T> {
    match (result, after) {
        (Ok(value), Ok(())) => Ok(value),
        (Err(error), Ok(())) | (Ok(_), Err(error)) => Err(error),
        (Err(error), Err(check)) => Err(format!("{error}；后继输入终检同时失败：{check}").into()),
    }
}

pub(in crate::recovery) fn verify(
    backend: &Path,
    run: &Path,
    result: &Value,
    guard: &dyn Fn() -> Result<()>,
) -> Result<()> {
    guard()?;
    let plan = Plan::load(backend, run)?;
    let held = plan.hold(false)?;
    let checked = (|| {
        let manifest = plan.manifest(false)?;
        let sources = plan.prepared(&manifest, false)?;
        let state = state::load(&plan.child, true)?;
        let row = attempt(&state, &sources, "passed")?;
        if row["result"] != common::binding(&state::result_path(&plan.child, 1))?
            || common::read_bound(backend, &row["result"], "已发布服务启动")? != *result
        {
            return Err("服务后继缺少唯一的原启动成功收据".into());
        }
        storage::records::load(backend, &plan.child, row)?;
        guard()?;
        let runtime = document::read(&plan.child.join("redis").join("runtime.json"))?;
        if plan.receipt(&result["rustfs"]["storage"], &runtime, true)? != *result {
            return Err("两项服务已签代次与当前完整运行身份不一致".into());
        }
        Ok(())
    })();
    end(end(checked, held.check()), guard())
}

impl Plan<'_> {
    fn rollback(
        &self,
        rustfs: &Value,
        redis: Option<&Value>,
        guard: &dyn Fn() -> Result<()>,
    ) -> Result<()> {
        let close_cache: Result<()> = (|| {
            guard()?;
            if let Some(runtime) = redis {
                let output = self.child.join("failed-start-cleanup");
                unique_directory(self.backend, &output)?;
                host_control::stop_guarded(
                    self.backend,
                    &self.cache.request,
                    runtime,
                    &output,
                    guard,
                )?;
                host_control::closed_port(self.backend, &self.cache.request, runtime)?;
            } else if self.child.join("redis").join("intent.json").try_exists()? {
                return Err(
                    "Redis 已有启动意图但无可交付运行签收，保留撤销结果，禁止推断退出".into(),
                );
            }
            Ok(())
        })();
        let close_storage = (|| {
            guard()?;
            self.storage_receipt(rustfs, false)?;
            let tree = common::read_bound(self.backend, &rustfs["tree"], "后继精确监督树")?;
            super::super::no_close_receipts(&tree)?;
            tree_control::stop(self.backend, &tree, true)?;
            self.storage_idle()
        })();
        end(end(close_cache, close_storage), guard())
    }
}

/// 仅供外层同一启动控制器在发布失败时收口本轮已接收的树。不能按目录停止任意服务。
pub(in crate::recovery) fn cleanup(
    backend: &Path,
    run: &Path,
    result: &Value,
    guard: &dyn Fn() -> Result<()>,
) -> Result<()> {
    guard()?;
    let plan = Plan::load(backend, run)?;
    let held = plan.hold(true)?;
    let checked = (|| {
        let manifest = plan.manifest(true)?;
        let sources = plan.prepared(&manifest, false)?;
        let current = state::load(&plan.child, true)?;
        let [row] = state::attempts(&current)? else {
            return Err("后继收口必须是本次唯一启动阶段".into());
        };
        let status = document::text(&row["status"], "后继阶段状态")?;
        if !matches!(status, "running" | "passed") {
            return Err("启动阶段已失败或结果未知，不重放清理".into());
        }
        attempt(&current, &sources, status)?;
        let mut running = row.clone();
        running["status"] = json!("running");
        for key in ["result", "finished_at", "error_type"] {
            running[key] = Value::Null;
        }
        plan.check_controller(&result["controller"], &running)?;
        let runtime = document::read(&plan.child.join("redis").join("runtime.json"))?;
        let rustfs = &result["rustfs"]["storage"];
        if plan.receipt(rustfs, &runtime, false)? != *result
            || status == "passed"
                && common::read_bound(backend, &row["result"], "已签收启动")? != *result
        {
            return Err("发布失败时的收口输入不是本次控制器原件".into());
        }
        plan.rollback(rustfs, Some(&runtime), &|| {
            guard()?;
            held.check_identities()
        })
    })();
    end(checked, held.check())
}

#[cfg(test)]
#[path = "../../../../../tests/unit/recovery/fixture_control/services/lifecycle/reboot_storage.rs"]
mod tests;
