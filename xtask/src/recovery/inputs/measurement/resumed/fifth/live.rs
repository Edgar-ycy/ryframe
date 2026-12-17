//! 已持有原控制锁、服务运行锁和参考目录锁时，只读复验已批准的第五代现场。
#[cfg(windows)]
use super::{Approved, Held, Path, binding, state};
use super::{Result, Value, document, json};
#[cfg(windows)]
use crate::recovery::{
    clone::native::{
        copy_transfer::observe_running_services, digest::held, target_verify::guard::Inputs,
    },
    fixture_control::services::lifecycle::{incident::IncidentWindow, query},
};
use std::path::PathBuf;

pub(super) struct Service {
    backend: PathBuf,
    endpoint: String,
    rustfs_request: String,
    redis_request: String,
}

impl Service {
    #[cfg(windows)]
    pub(super) fn open(held: &mut Held<'_>, reference: &Value, generation: &Value) -> Result<Self> {
        let reference = held.read(reference, "原测量参考计划")?;
        let plan = &reference.value["reference_plan"];
        if plan["target_side"] != "candidate" {
            return Err("测量服务只接受原独立候选目标".into());
        }
        let rustfs = held.read(&generation["rustfs"]["request"], "第五代 RustFS 请求")?;
        let redis = held.read(&generation["redis"]["request"], "第五代 Redis 请求")?;
        Ok(Self {
            backend: held.backend.to_path_buf(),
            endpoint: document::text(&plan["target"]["s3"]["endpoint"], "原目标对象端点")?
                .to_owned(),
            rustfs_request: document::hash(&rustfs.value)?,
            redis_request: document::hash(&redis.value)?,
        })
    }

    fn sources(&self, context: &Value, sources: &Value, state: &Value) -> Result<()> {
        let current = &context["sources"];
        // 第五次尝试的 state_before 指向事故封口后的前缀，现场须核对已批准的第五次签收后像。
        if context["backend"] != json!(self.backend)
            || current["state_before"] != *state
            || ["review", "bootstrap", "manifest", "environment"]
                .iter()
                .any(|&key| !sources[key].is_object() || current[key] != sources[key])
        {
            return Err("第五代审阅、环境、清单或已签账本绑定变化".into());
        }
        Ok(())
    }

    fn requests(&self, services: &Value) -> Result<()> {
        let requests = &services["requests"];
        if requests["rustfs"]["api_url"].as_str() != Some(self.endpoint.as_str())
            || document::hash(&requests["rustfs"])? != self.rustfs_request
            || document::hash(&requests["redis"])? != self.redis_request
        {
            return Err("第五代服务请求、实际对象端点或缓存配置变化".into());
        }
        Ok(())
    }
}

// 仅在第五代续传或后续采集的原三锁窗口内保护两份监督器与 Redis 程序包。
// 服务目录、所有收据、端口、配置和活体仍由完整的 live 路径逐次核验。
#[cfg(windows)]
pub(in crate::recovery) struct Monitor {
    tools: std::sync::Arc<Inputs>,
    incident: Option<IncidentWindow>,
}

#[cfg(windows)]
impl Monitor {
    fn open(tool: &Value, launch: &Value, runtime: &Value) -> Result<Self> {
        use crate::recovery::clone::native::cache::windows_tool;
        let first = document::binding_shape(tool, "测量首代监督器")?;
        let current = document::binding_shape(&launch["coordinator"], "测量第五代监督器")?;
        let package = &launch["request"]["tool"];
        windows_tool::validate(package)?;
        let program = Path::new(document::text(&package["path"], "测量 Redis 程序")?);
        let parent = program.parent().ok_or("测量 Redis 程序无父目录")?;
        let process = Path::new(document::text(
            &runtime["process"]["executable"],
            "测量 Redis 进程",
        )?);
        if runtime["output"] != launch["output"]
            || runtime["supervisor"]["executable"] != launch["coordinator"]["path"]
            || runtime["redis"]["tool"] != *package
            || runtime["redis"]["executable"] != package["path"]
            || process != program
        {
            return Err("测量 Redis 进程、启动工具或目录未绑定第五代".into());
        }
        let libraries = package["dlls"]
            .as_object()
            .ok_or("测量 Redis DLL 清单缺失")?;
        let paths = [first.path.clone(), current.path.clone(), program.to_owned()];
        let inputs = Inputs::open(
            paths
                .into_iter()
                .chain(libraries.keys().map(|name| parent.join(name))),
        )?;
        for expected in [first, current] {
            let actual = inputs.file_digest(&expected.path)?;
            if actual.bytes != expected.bytes || actual.sha256 != expected.sha256 {
                return Err("测量监督器原件与签收不同".into());
            }
        }
        for (path, expected) in std::iter::once((program.to_owned(), &package["sha256"]))
            .chain(libraries.iter().map(|(name, sha)| (parent.join(name), sha)))
        {
            if expected.as_str() != Some(inputs.file_digest(&path)?.sha256.as_str()) {
                return Err("测量 Redis 程序包与签收不同".into());
            }
        }
        Ok(Self {
            tools: std::sync::Arc::new(inputs),
            incident: None,
        })
    }

    fn verify_projection(
        &self,
        original: &(Value, Value),
        read: impl FnOnce() -> Result<(Value, Value)>,
    ) -> Result<()> {
        self.observe(|| {
            let current = read()?;
            if original.0 != current.0 {
                return Err("第五代持有前后服务上下文不一致".into());
            }
            if original.1 != current.1 {
                return Err("第五代持有前后服务登记不一致".into());
            }
            Ok(())
        })
    }

    pub(in crate::recovery) fn observe(&self, live: impl FnOnce() -> Result<()>) -> Result<()> {
        self.tools.check_identities()?;
        use crate::recovery::runtime::dataset_authority::reads;
        // 外层正在采集读取集合时保留逐项登记，不让线程内的命中绕开历史保护。
        let observed = if reads::is_active() || reads::history::is_active() {
            live()
        } else {
            let guarded = || held::observe(self.tools.clone(), live);
            match &self.incident {
                Some(incident) => incident.observe(guarded),
                None => guarded(),
            }
        };
        finish(observed, self.tools.check_identities())
    }

    pub(in crate::recovery) fn finish<T>(&self, result: Result<T>, live: Result<()>) -> Result<T> {
        let originals = finish(live, self.tools.check());
        let checked = match &self.incident {
            Some(incident) => finish(originals, incident.check()),
            None => originals,
        };
        super::super::super::finish(result, checked)
    }
}

#[cfg(windows)]
impl Approved {
    pub(in crate::recovery) fn measurement_monitor(&self, backend: &Path) -> Result<Monitor> {
        let original = self.projection(backend)?;
        let (_, incident) = document::bound_file(
            backend,
            &self.fifth().post_binding()["incident"],
            "第五代重启前的原事故签收",
        )?;
        let redis = &self.generation.value["redis"];
        let runtime = &redis["runtime"];
        let (_, launch) = document::bound_file(backend, &runtime["launch"], "第五代缓存启动")?;
        let (_, request) = document::bound_file(backend, &redis["request"], "第五代缓存请求")?;
        if launch.path
            != Path::new(document::text(&runtime["output"], "缓存运行目录")?)
                .join("launch-request.json")
            || launch.value["request"] != request.value
        {
            return Err("测量 Redis 启动文件和请求未绑定原代次".into());
        }
        let mut monitor = Monitor::open(
            &incident.value["observation"]["evidence"]["monitor_contract"]["tool"],
            &launch.value,
            runtime,
        )?;
        monitor.incident = Some(IncidentWindow::open(
            backend,
            self.state.path.parent().ok_or("第五代服务目录缺失")?,
            &incident.value["observation"],
        )?);
        let verified = monitor.verify_projection(&original, || {
            request.assert_unchanged()?;
            launch.assert_unchanged()?;
            incident.assert_unchanged()?;
            self.projection(backend)
        });
        if let Err(error) = verified {
            return monitor.finish(Err(error), self.live(backend));
        }
        Ok(monitor)
    }

    /// 与测量重启观察相同的顺序。借用运行控制锁，短持服务锁，再取得原工作目录锁。
    pub(in crate::recovery::inputs::measurement::resumed) fn runtime_services(
        &self,
        backend: &Path,
        reference: &document::Document,
        begin: &document::Document,
        boundary: &dyn Fn() -> Result<()>,
    ) -> Result<()> {
        use crate::recovery::{
            clone::native::{
                lifecycle::lock::{ProcessGuard, RunLock},
                resources::common,
            },
            source::evidence::reference_workflow::OwnedWork,
        };
        let plan = &reference.value["reference_plan"];
        let work = Path::new(document::text(&plan["work_dir"], "测量原工作目录")?);
        let run = self.state.path.parent().ok_or("第五代服务目录缺失")?;
        let storage = &self.registration.value["storage_run"];
        if plan["target_side"] != "candidate"
            || !work.is_absolute()
            || work.parent() != reference.path.parent()
            || begin.path != work.join("restore-begin-candidate/result.json")
            || storage["path"] != json!(run)
            || self.state.value["manifest"] != storage["manifest"]
            || common::bound_file(backend, &storage["manifest"], "测量服务清单")?
                != run.join("manifest.json")
        {
            return Err("第五代服务目录、工作目录或开始签收不符".into());
        }
        boundary()?;
        common::local_directory(backend, run, "测量服务目录")?;
        let guard = ProcessGuard::acquire_existing(run)?;
        let lock = RunLock::claim(run)?;
        let control = || {
            boundary()?;
            guard.check_named(run, "run-control.guard")?;
            lock.verify()?;
            if lock.owner["manifest_sha256"] != storage["manifest"]["sha256"] {
                return Err("第五代服务锁清单与原登记不符".into());
            }
            Ok(())
        };
        let result = (|| {
            control()?;
            let claimed = OwnedWork::reenter(backend, plan, &begin.value["reference_work"])?;
            let check = || {
                control()?;
                claimed.check(work, plan)
            };
            let observed = checked_runtime(&check, || self.live(backend));
            drop(claimed);
            let released = match std::fs::symlink_metadata(work.join(".reference-lock")) {
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
                Err(error) => Err(error.into()),
                Ok(_) => Err("测量服务检查结束后原工作锁未释放".into()),
            };
            finish(observed, released)
        })();
        let result = finish(result, control());
        let result = finish(result, lock.release());
        finish(result, guard.check())
    }

    /// 调用方在原三锁内使用。此处不取得锁、推进账本或发布写入证明。
    pub(in crate::recovery) fn live(&self, backend: &Path) -> Result<()> {
        self.projection(backend).map(drop)
    }

    fn projection(&self, backend: &Path) -> Result<(Value, Value)> {
        self.checkpoint()?;
        let observed = self.observe_fifth(backend);
        super::super::super::finish(observed, self.checkpoint())
    }

    fn observe_fifth(&self, backend: &Path) -> Result<(Value, Value)> {
        if backend != self.service.backend.as_path() {
            return Err("第五代服务核验必须使用原批准目录".into());
        }
        let sources = &state::attempts(&self.state.value)?
            .last()
            .ok_or("缺少第五代重启记录")?["sources"];
        let context = query::dispatch(
            backend,
            "service-context",
            &json!({
                "review":sources["review"]["path"],"environment":sources["bootstrap"]["path"]
            }),
        )?;
        self.service
            .sources(&context, sources, &binding(&self.state))?;
        let services = query::dispatch(
            backend,
            "service-registered",
            &json!({"value":context,"settled":true}),
        )?;
        self.fifth().check_current(&context, &services)?;
        self.service.requests(&services)?;
        let observed = observe_running_services(backend, &services);
        let guard = query::dispatch(
            backend,
            "service-guard",
            &json!({"value":context,"running":null}),
        )
        .map(|_| ());
        finish(observed, guard)?;
        Ok((context, services))
    }
}

#[cfg(windows)]
fn checked_runtime(
    check: &dyn Fn() -> Result<()>,
    observe: impl FnOnce() -> Result<()>,
) -> Result<()> {
    let observed = check().and_then(|()| observe());
    finish(observed, check())
}

fn finish(observed: Result<()>, guard: Result<()>) -> Result<()> {
    match (observed, guard) {
        (Err(cause), Err(failure)) => {
            Err(format!("{cause}；第五代现场终检也失败：{failure}").into())
        }
        (primary, secondary) => primary.and(secondary),
    }
}

#[cfg(test)]
#[path = "../../../../../../tests/unit/recovery/inputs/measurement/resumed/fifth/live.rs"]
mod tests;
