//! 来源父执行器的真实控制区间；历史事实和当前恢复工具分别绑定，退出不抢锁。
use super::{
    environment, images, pre_producer_attempt, producer, ready, resources::Resources,
    resume_attempt::Resume, running,
};
use crate::{
    Result,
    local_test_path::{LocalTestPathKind, validate_local_test_path},
    recovery::{
        clone::native::{
            bridge::scope::Scope,
            export::transport::Transport,
            json as document,
            lifecycle::lock::{ProcessGuard, RunLock},
            resources::common,
            source,
        },
        inputs::source_runtime,
    },
};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

#[cfg(windows)]
use crate::recovery::clone::native::held_plan::HeldPlanObjects;
#[cfg(windows)]
use running::builds::held::HeldBuilds;

#[cfg(windows)]
#[path = "session/held.rs"]
mod held;

#[path = "session/candidate.rs"]
mod candidate;
pub(super) use candidate::{
    CandidateBefore, CandidatePending, CandidateSession, OBJECT_BYTES, candidate_binding,
    require_initial_image, role_configuration,
};

#[derive(Clone, Copy)]
pub(in crate::recovery::source) enum Mode<'a> {
    Verify,
    Recover,
    RetryBeforeProducer(&'a Path),
    ResumeBeforeProducer(&'a Path),
}

pub(super) struct Session<'a, T> {
    pub backend: &'a Path,
    pub start: Value,
    pub output: PathBuf,
    pub directory: PathBuf,
    pub facts: Value,
    pub environment: BTreeMap<String, String>,
    pub tool: PathBuf,
    pub recover: bool,
    retry_intent: Option<Value>,
    resume: Option<Resume>,
    pub scope: Scope,
    pub transport: &'a T,
    original_environment: BTreeMap<String, String>,
    recovery_tools: Value,
    #[cfg(windows)]
    held_builds: Option<HeldBuilds>,
    #[cfg(windows)]
    held_images: Option<images::window::Window>,
    #[cfg(windows)]
    held_plan: Option<HeldPlanObjects>,
    owner: RunLock,
    guard: ProcessGuard,
}

impl<'a, T: Transport> Session<'a, T> {
    pub(super) fn open(
        backend: &'a Path,
        start_path: &Path,
        output: &Path,
        mode: Mode<'_>,
        transport: &'a T,
    ) -> Result<Self> {
        let recover = matches!(mode, Mode::Recover);
        let retry = matches!(
            mode,
            Mode::RetryBeforeProducer(_) | Mode::ResumeBeforeProducer(_)
        );
        if retry {
            validate_local_test_path(start_path, backend, LocalTestPathKind::ExistingFile)?;
            validate_local_test_path(output, backend, LocalTestPathKind::OutputFile)?;
        } else {
            policy(
                "paths",
                json!({"backend":backend,"start":start_path,"output":output}),
            )?;
        }
        let start = common::binding(start_path)?;
        let facts = running::load(backend, &start, true, recover)?;
        let run = PathBuf::from(document::text(&facts["directory"], "来源复制账本")?);
        let generation = PathBuf::from(document::text(&facts["output"], "来源运行代次")?);
        if retry && !super::resources::warm_redis::applies(&facts["request"]) {
            return Err("仅已登记的暖态来源允许此只读前置失败接续".into());
        }
        let directory = generation.join(match mode {
            Mode::RetryBeforeProducer(_) => source_runtime::RETRY_DIRECTORY,
            Mode::ResumeBeforeProducer(_) => source_runtime::RESUME_DIRECTORY,
            Mode::Verify | Mode::Recover => source_runtime::VERIFICATION_DIRECTORY,
        });
        if output != directory.join("source-runtime.json")
            || output.try_exists()?
            || recover != directory.try_exists()?
            || recover && !directory.is_dir()
        {
            return Err(
                "来源验证或接续须使用同代对应的新目录；旧恢复须保留原失败目录且尚未封口".into(),
            );
        }
        let retry_intent = match mode {
            Mode::RetryBeforeProducer(path) => Some(pre_producer_attempt::prepare(
                backend,
                &generation,
                &start,
                path,
            )?),
            _ => None,
        };
        let resume = match mode {
            Mode::ResumeBeforeProducer(exit) => {
                Some(Resume::prepare(backend, &generation, &start, exit)?)
            }
            _ => None,
        };
        let private: BTreeMap<String, String> =
            serde_json::from_value(facts["environment"]["environment"].clone())?;
        let environment = environment::configured(&private)?;
        let original_environment = std::env::vars().collect();
        let recovery_tools = if recover {
            source::current(backend)?
        } else {
            Value::Null
        };
        if recover && recovery_tools["snapshot"]["clean"] != true {
            return Err("来源恢复工具必须先提交为干净完整源码".into());
        }
        let scope = Scope::load(
            backend,
            document::array(
                &facts["source"]["manifest"]["build_bridges"],
                "来源构建桥接",
            )?,
            &[],
        )?;
        let binding = crate::rate_limit::current_tool_binding()?;
        let tool = PathBuf::from(document::text(&binding["path"], "当前原生协调工具")?);
        let guard = ProcessGuard::acquire(&run)?;
        let owner = RunLock::claim(&run)?;
        let session = Self {
            backend,
            start,
            output: output.to_owned(),
            directory,
            facts,
            environment,
            tool,
            recover,
            retry_intent,
            resume,
            scope,
            transport,
            original_environment,
            recovery_tools,
            #[cfg(windows)]
            held_builds: None,
            #[cfg(windows)]
            held_images: None,
            #[cfg(windows)]
            held_plan: None,
            owner,
            guard,
        };
        if let Err(error) = session.checkpoint() {
            return session.finish(Err(error));
        }
        #[cfg(windows)]
        let session = {
            let mut session = session;
            if let Err(error) = session.enable_held() {
                return session.finish(Err(error));
            }
            session
        };
        Ok(session)
    }

    pub(super) fn checkpoint(&self) -> Result<()> {
        #[cfg(windows)]
        if let Some(builds) = &self.held_builds {
            let plan = self
                .held_plan
                .as_ref()
                .ok_or("暖态来源事实加载缺少同一会话的原复制计划持有")?;
            let checkpoint = || {
                self.checkpoint_with(
                    || {
                        running::load_held(
                            self.backend,
                            &self.start,
                            running::HeldLoad::Live {
                                coordinator: &self.facts["coordinator_source"],
                                plan,
                            },
                            builds,
                        )
                    },
                    || {
                        self.scope
                            .assert_unchanged_with_held_products(builds.inputs())
                    },
                )
            };
            return match &self.held_images {
                Some(images) => images.load(checkpoint),
                None => checkpoint(),
            };
        }
        self.checkpoint_original()
    }

    fn checkpoint_original(&self) -> Result<()> {
        self.checkpoint_with(
            || running::load(self.backend, &self.start, true, self.recover),
            || self.scope.assert_unchanged(),
        )
    }

    fn checkpoint_with(
        &self,
        load: impl FnOnce() -> Result<Value>,
        check_scope: impl FnOnce() -> Result<()>,
    ) -> Result<()> {
        self.guard.check()?;
        self.owner.verify()?;
        self.check_predecessor()?;
        if std::env::vars().collect::<BTreeMap<_, _>>() != self.original_environment {
            return Err("来源执行器的控制环境发生变化；保留现场，禁止重放".into());
        }
        if self.recover && source::current(self.backend)? != self.recovery_tools {
            return Err("来源恢复工具的当前完整来源发生变化".into());
        }
        if load()? != self.facts {
            return Err("来源运行代次、完整历史或前像在控制区间内变化".into());
        }
        check_scope()?;
        self.owner.verify()?;
        self.guard.check()
    }

    pub(super) fn attempt_intent(&self) -> Option<&Value> {
        self.resume
            .as_ref()
            .map(Resume::intent)
            .or(self.retry_intent.as_ref())
    }

    fn check_predecessor(&self) -> Result<()> {
        let Some(expected) = self.attempt_intent() else {
            return Ok(());
        };
        if let Some(resume) = &self.resume {
            resume.check(self.backend)?;
        } else {
            let generation = self.directory.parent().ok_or("来源接续缺少同代目录")?;
            pre_producer_attempt::check(self.backend, generation, &self.start, expected)?;
        }
        if self.directory.try_exists()? {
            let path = common::common_file(
                self.backend,
                &self.directory.join(pre_producer_attempt::INTENT),
                "来源接续意图",
            )?;
            if document::read(&path)? != *expected {
                return Err("来源接续意图在运行期间变化".into());
            }
        }
        Ok(())
    }

    pub(super) fn finish<R>(self, result: Result<R>) -> Result<R> {
        #[cfg(windows)]
        let checked = self.held_builds.as_ref().map_or_else(
            || self.checkpoint_original(),
            |builds| self.finish_held(builds),
        );
        #[cfg(not(windows))]
        let checked = self.checkpoint();
        let predecessor = self
            .resume
            .as_ref()
            .map_or(Ok(()), |resume| resume.check_full(self.backend));
        // 源码、构建、影像与前驱持有句柄仍归本会话所有，直到同一控制锁完成释放。
        let released = self.owner.release();
        match (result, checked, predecessor, released) {
            (Ok(value), Ok(()), Ok(()), Ok(())) => Ok(value),
            (result, checked, predecessor, released) => {
                let prefix = predecessor
                    .err()
                    .map_or(String::new(), |error| format!("；原接续封口：{error}"));
                Err(format!("来源执行未确认完成；原结果：{}；退出核验：{}{prefix}；控制锁释放：{}。保留完整现场，禁止自动重放",
                    diagnostic(result.err()),diagnostic(checked.err()),diagnostic(released.err())).into())
            }
        }
    }

    pub(super) fn resources<'s>(
        &'s self,
        output: &'s Path,
        checkpoint: &'s dyn Fn() -> Result<()>,
    ) -> Result<Resources<'s, T>> {
        Ok(Resources {
            backend: self.backend,
            execution: self.execution()?,
            request: &self.facts["source"]["seed_target"],
            generation: super::resources::Generation::Copied(&self.facts["request"]),
            environment: &self.environment,
            output,
            transport: self.transport,
            checkpoint,
            resume: None,
        })
    }

    pub(super) fn execution(&self) -> Result<&Path> {
        Ok(Path::new(document::text(
            &self.facts["execution"],
            "来源实际执行树",
        )?))
    }

    pub(super) fn producer(&self) -> Result<producer::Inputs<'_>> {
        Ok(producer::Inputs {
            backend: self.backend,
            execution: self.execution()?,
            directory: &self.directory,
            start: &self.start,
            lineage: &self.facts["receipt"]["dataset_lineage"],
            environment: &self.environment,
            tool: &self.tool,
            coordinator: &self.facts["coordinator_source"],
            execution_sha: document::text(
                &self.facts["request"]["expected_backend_sha"],
                "来源执行 SHA",
            )?,
            historical: self.recover,
        })
    }

    pub(super) fn successor(&self) -> &Value {
        &self.recovery_tools
    }
}

impl<T: Transport + Sync> Session<'_, T> {
    pub(super) fn capture(&self, phase: &str) -> Result<(Value, Value)> {
        if !matches!(phase, "before" | "after") {
            return Err("来源采集阶段无效".into());
        }
        let output = self.directory.join(phase);
        let checkpoint = || self.checkpoint();
        let mut resources = self.resources(&output, &checkpoint)?;
        if phase == "before" {
            resources.resume = self.resume.as_ref();
        }
        let context = images::capture::context(&resources, &self.facts)?;
        let descriptor =
            images::capture::run(&resources, &context, &self.facts["source"], &self.scope)?;
        let value = images::verify(
            self.backend,
            &descriptor,
            &self.facts["selected"],
            &self.facts["source"]["request"],
            &self.facts["receipt"]["source_registration"],
        )?;
        Ok((descriptor, value))
    }
}

pub(super) fn policy(action: &str, arguments: Value) -> Result<Value> {
    ready::verify(&json!({"action":action,"arguments":arguments}))
}

fn diagnostic(error: Option<Box<dyn std::error::Error>>) -> String {
    error.map_or_else(|| "无".into(), |error| error.to_string())
}
