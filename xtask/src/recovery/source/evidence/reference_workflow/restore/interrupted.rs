//! 中断外部复制只读观察。旧工作目录只允许原属短期协调锁，所有采集使用新目录。
use super::{
    ReferenceTarget, Result, Scope, Storage,
    begin::{ApplySnapshot, PendingApply},
    combine,
    completed::observations,
    document, expected_images,
    images::Observation,
    inputs::RegisteredSelection,
    native, path,
};
use crate::recovery::{
    inputs::{document::Document, target},
    runtime::restore_guard::with_session_entry,
};
use native::resources::common;
use serde_json::{Value, json};
use std::{cell::Cell, path::Path, sync::Mutex};
#[cfg(any(windows, test))]
#[path = "interrupted/continuation_objects.rs"]
mod continuation_objects;
#[cfg(any(windows, test))]
#[path = "interrupted/continuation_plan.rs"]
mod continuation_plan;
#[cfg(windows)]
#[path = "interrupted/continuation_review.rs"]
mod continuation_review;
#[cfg(windows)]
pub(in crate::recovery) use continuation_review::ReviewScope;
#[cfg(any(windows, test))]
#[path = "interrupted/continuation_run.rs"]
mod continuation_run;
#[cfg(windows)]
pub(in crate::recovery) use continuation_run::continue_interrupted;
#[cfg(windows)]
#[path = "interrupted/projection.rs"]
mod projection;
#[cfg(windows)]
pub(in crate::recovery) use projection::verify_interrupted_projection;
#[path = "interrupted/original.rs"]
mod original;
#[path = "interrupted/terminal.rs"]
mod terminal;
use crate::utc_timestamp::{UtcOrderKey, now_order_key};
use original::Original;

// 仅当原失败目录和全部意图已经逐项核对后，本观察入口才可构造此凭据。
pub(super) struct History<'a> {
    original: &'a Original,
    stage: &'a Cell<&'static str>,
    opened: UtcOrderKey,
}

impl History<'_> {
    pub(super) fn mark(&self, name: &'static str) {
        self.stage.set(name);
    }

    pub(super) fn verify_record(&self, args: &Value, record: &Document) -> Result<()> {
        let failed = &self.original.failed;
        failed.assert_unchanged()?;
        let now = now_order_key();
        if failed.value["record"] != document::binding(record) || now < self.opened {
            return Err("中断复制的 Running 原件不同或观察时钟回退".into());
        }
        super::super::proof::interrupted_record(args, &failed.value, now)
    }
}

pub(in crate::recovery) fn observe_interrupted(
    backend: &Path,
    input: &Document,
    directory: &Path,
    check: &dyn Fn() -> Result<()>,
    finalize: impl FnOnce(&Value, &dyn Fn() -> Result<()>) -> Result<()>,
) -> Result<()> {
    let (report, original) = session(
        backend,
        input,
        directory,
        check,
        #[cfg(windows)]
        Operation::Observe,
    )?;
    // 退出短期锁后仍持有原件，发布的前后边界均须确认没有新的占有者。
    finalize(&report, &|| {
        check()?;
        original
            .check(false)
            .map_err(|_| "中断观察发布期间原件变化或工作目录重新上锁".into())
    })
}

#[cfg(windows)]
#[path = "interrupted/certify.rs"]
mod certify;
#[cfg(windows)]
#[path = "interrupted/materialized.rs"]
mod materialized;
#[cfg(windows)]
pub(in crate::recovery) use certify::{measure_interrupted, with_materialized};

#[cfg(windows)]
#[derive(Clone, Copy)]
enum Operation<'a> {
    Observe,
    Resume(&'a continuation_run::Approved<'a>),
    Measure(&'a materialized::Measurement<'a>),
}

fn session(
    backend: &Path,
    input: &Document,
    directory: &Path,
    check: &dyn Fn() -> Result<()>,
    #[cfg(windows)] operation: Operation<'_>,
) -> Result<(Value, Original)> {
    let stage = Cell::new("原终态和意图原件");
    let checks = terminal::Checks::new(&stage);
    let result = (|| {
        let original = Original::read(backend, &input.value, directory)?;
        let history = History {
            original: &original,
            stage: &stage,
            opened: now_order_key(),
        };
        stage.set("原运行登记和开始交接");
        let request = &original.request;
        let selection = RegisteredSelection::read(backend, request)?;
        let plan = super::begin::independent_plan(
            &selection.selected.reference,
            &selection.selected.target,
        )?
        .clone();
        let declared = path(&plan["work_dir"])?;
        let pending = PendingApply::read(backend, request, selection)?;
        check()?;
        original.check(false)?;
        stage.set("短期工作目录锁");
        #[cfg(windows)]
        let mut retained = None;
        let (snapshot, observed) = checks.claimed(
            pending.claim(backend),
            |claim| {
                stage.set("独立目标、原备份和运行登记投影");
                let snapshot = pending.verify_for(
                    backend,
                    request,
                    claim,
                    Some(&history),
                    #[cfg(windows)]
                    Some(&mut retained),
                );
                checks.projected(
                    snapshot,
                    |snapshot, _delegate_end| {
                        stage.set("测量审阅和执行根");
                        verify_execution(backend, snapshot, &original)?;
                        let work = path(&snapshot.plan()["work_dir"])?;
                        let owner = |selected: &Path, plan: &Value| claim.check(selected, plan);
                        let check_work = || owner(work, snapshot.plan());
                        stage.set("原运行控制锁及零角色登记");
                        with_session_entry(
                            backend,
                            &snapshot.registration().path,
                            &document::binding(snapshot.target()),
                            &owner,
                            #[cfg(windows)]
                            retained.as_ref(),
                            #[cfg(windows)]
                            _delegate_end,
                            |runtime, checkpoint, _export| {
                                snapshot.check_runtime(runtime)?;
                                check()?;
                                let state = ObservationState {
                                    backend,
                                    directory,
                                    original: &original,
                                    snapshot,
                                    check_work: &check_work,
                                    #[cfg(windows)]
                                    resume: match operation {
                                        Operation::Resume(approved) => {
                                            Some(continuation_run::Runtime {
                                                approved,
                                                checkpoint,
                                                export: _export,
                                                check,
                                            })
                                        }
                                        _ => None,
                                    },
                                    #[cfg(windows)]
                                    measurement: match operation {
                                        Operation::Measure(value) => Some(value),
                                        _ => None,
                                    },
                                };
                                let result = state.observe(&stage, &|| {
                                    snapshot.check_runtime(&checkpoint(Default::default())?)
                                });
                                if result.is_ok() {
                                    stage.set("运行控制锁后验和零角色登记");
                                }
                                result
                            },
                        )
                    },
                    || {
                        #[cfg(windows)]
                        if let Some(held) = retained.as_ref() {
                            use crate::recovery::runtime::restore_guard::finish_session_export;
                            return finish_session_export(|| held.check_end());
                        }
                        Ok(())
                    },
                    |snapshot| snapshot.check_final_for(backend, request, claim, Some(&history)),
                )
            },
            |claim| claim.check(declared, &plan),
            |locked| original.check(locked),
            check,
        )?;
        let failed = &original.failed.value;
        let report = json!({"failed":document::binding(&original.failed),"writes":original.writes,
            "bindings":snapshot.bindings(),"before":failed["resource_images"]["before"],
            "manifest":document::binding(snapshot.manifest()),"observed":observed});
        Ok((report, original))
    })();
    result.map_err(|error: Box<dyn std::error::Error>| {
        let detail = checks.detail(error.as_ref());
        #[cfg(windows)]
        if matches!(operation, Operation::Measure(_)) {
            return format!(
                "测量签发被拒绝，保留现场并只读核对；{}；{detail}",
                stage.get()
            )
            .into();
        }
        #[cfg(windows)]
        if matches!(operation, Operation::Resume(_)) {
            return format!(
                "对象续传未确认，保留原件且禁止重放；{}；{detail}",
                stage.get()
            )
            .into();
        }
        format!("中断复制观察拒绝发布；{}；{detail}", stage.get()).into()
    })
}

fn verify_execution(backend: &Path, snapshot: &ApplySnapshot, original: &Original) -> Result<()> {
    let request_file = snapshot.target_request();
    let selected = target::validate_b1_measurement(backend, request_file.document.clone(), None)?;
    let failed = &original.failed.value;
    if selected.execution != original.execution
        || selected.execution != request_file.execution
        || selected.selected != request_file.selected
        || document::object(&snapshot.bindings(), "原登记")?
            .iter()
            .any(|(name, binding)| failed.get(name) != Some(binding))
    {
        return Err("测量目标或开始收据错配".into());
    }
    Ok(())
}

fn redacted_reason(error: &(dyn std::error::Error + 'static)) -> String {
    #[cfg(windows)]
    use crate::recovery::fixture_control::services::lifecycle::incident::RetiredHandleError;
    #[cfg(windows)]
    if let Some(failure) =
        error.downcast_ref::<crate::recovery::runtime::restore_guard::TerminalFailure>()
    {
        let detail = format!(
            "{}（{}）",
            failure.label,
            redacted_reason(failure.cause.as_ref())
        );
        return match &failure.first {
            Some(first) => format!("{}；{detail}", redacted_reason(first.as_ref())),
            None => detail,
        };
    }
    #[cfg(windows)]
    if let Some(handle) = error.downcast_ref::<RetiredHandleError>() {
        return handle.to_string();
    }
    if let Some(io) = error.downcast_ref::<std::io::Error>() {
        format!("{:?}", io.kind())
    } else {
        match error.to_string().as_str() {
            "控制或锁恢复正在执行，拒绝并发操作" => "互斥锁已有持有者",
            "控制互斥文件已被替换或改变，拒绝继续" => "互斥文件身份变化",
            "角色归档与原 STOP 封口绑定不同"
            | "候选已封存角色停止结果与原生完整退出不同"
            | "候选冻结 STOP 与两角色完整退出归档不同" => "角色归档与退出证明不同",
            "候选正式来源导出发布或原账本发生变化"
            | "直建 ARM 原导出账本目录变化或仍由控制器持有"
            | "候选正式来源导出结果不属于已关闭首条账本阶段" => {
                "导出封口、目录或锁状态变化"
            }
            "恢复静态读取窗口不能嵌套" => "恢复静态读取窗口不能嵌套",
            "中断复制的 Running 原件不同或观察时钟回退" => "历史记录或时钟变化",
            "中断复制未在原恢复期限后失败收口或观察时钟回退"
            | "恢复操作尚未开始、时钟回退或已超过60分钟" => "原复制时间窗口不符",
            "restore-begin记录与目标计划内嵌产品计划或产品摘要不完全一致"
            | "还原必须绑定restore-begin的运行中记录和相同精确目标"
            | "恢复记录的恢复点与同一备份清单不一致" => {
                "原产品计划、目标或恢复点不符"
            }
            "开始登记意图的原备份、计划、运行登记或产物路径不同"
            | "开始登记前像不等于本次恢复绑定的原初始化" => {
                "开始登记或前像绑定变化"
            }
            "恢复静态核验期间 Git 来源、索引或完整文件集合漂移" => {
                "来源或索引变化"
            }
            "fresh target 运行目录或三端口不再保持登记的零进程状态" => {
                "三端口或运行目录变化"
            }
            "fresh target 运行目录已出现 lifecycle、launch、进程树或未知文件" => {
                "运行目录非空"
            }
            "恢复运行目录在三端口核验期间偏离原登记" => "运行目录身份变化",
            "恢复运行私有环境与登记角色配置不同" | "fresh target 配置不属于其原执行树" => {
                "登记配置绑定变化"
            }
            "明确测试端口已有监听，不能声明生产者停止" => {
                "已登记角色端口被占用"
            }
            "Windows TCP 表存在未知状态，无法确认端口关闭"
            | "目标监听表返回非监听或无效端口；保留现场" => "TCP 表状态无效",
            "独立 B1 正式目标计划与当前完整来源、ownership 或产品计划不同" => {
                "目标计划和完整投影漂移"
            }
            "目标输入的内核身份、链接数量或文件内容发生变化" => {
                "持有的原件身份变化"
            }
            "目标保护输入的文件摘要发生变化" => "持有的原件摘要变化",
            "对象范围既非前 38 项也非前 39 项，保留观察并停止" => {
                "对象前缀未能确认"
            }
            "中断观察四库、Redis 或对象规模不符" => "数据库、Redis 或规模漂移",
            "原测量 ARM 或重建的当前服务绑定不同"
            | "原 ARM 除已验初代服务与精确前缀之外存在漂移"
            | "独立 B1 ARM 意图与当前源历史、目标初始化或存储账本不同" => {
                "原 ARM 与当前登记不符"
            }
            "原测量服务、第五代重启收据与已签标记后像不一致"
            | "续传守卫未观察到同一第五代存储与缓存"
            | "服务首代、事故封口或重启顺序不符"
            | "服务首代或事故封口不属于原账本"
            | "独立测量服务只能从首次登记接续至第五步" => {
                "第五代服务或事故证据不符"
            }
            "独立批准、原未决项、审阅或受管后继不是同一组证据" => {
                "第五代批准与审阅不符"
            }
            _ => "原件、归属或现场核验失败",
        }
        .to_owned()
    }
}

#[cfg(test)]
#[path = "../../../../../../tests/unit/recovery/source/evidence/reference_workflow/restore/interrupted/reason.rs"]
mod reason_tests;

struct ObservationState<'a> {
    backend: &'a Path,
    directory: &'a Path,
    original: &'a Original,
    snapshot: &'a ApplySnapshot,
    check_work: &'a (dyn Fn() -> Result<()> + Sync),
    #[cfg(windows)]
    resume: Option<continuation_run::Runtime<'a>>,
    #[cfg(windows)]
    measurement: Option<&'a materialized::Measurement<'a>>,
}

impl ObservationState<'_> {
    fn observe(
        &self,
        stage: &Cell<&'static str>,
        runtime: &dyn Fn() -> Result<()>,
    ) -> Result<Value> {
        let backend = self.backend;
        let snapshot = self.snapshot;
        let work = path(&snapshot.plan()["work_dir"])?;
        let binding = snapshot.binding();
        stage.set("维护构建和源存储锁");
        let scope = Scope::load(backend, snapshot.build_bridges(), &[])?;
        #[cfg(windows)]
        let source = {
            use native::{
                cache::handoff::locks::registered_target, export::candidate_direct::RestoreHistory,
            };
            let target = registered_target(backend, &binding.registration, &binding.generation)?;
            RestoreHistory::claim_independent_source(backend, work, &target, snapshot.candidate())?
                .ok_or("测量副本必须锁定独立的正式原来源")?
        };
        let result = (|| {
            stage.set("原目标存储锁");
            let storage = Storage::acquire_independent_target(
                backend,
                work,
                &binding.registration,
                &binding.generation,
            )?;
            #[cfg(windows)]
            let mut scope = scope;
            // 只接受原批准和第五代审阅已逐字节绑定的续传。普通观察和测量签发沿用原路径。
            #[cfg(windows)]
            let approved = self
                .resume
                .as_ref()
                .and_then(|runtime| runtime.approved.generation);
            let result = (|| {
                self.original.check(true)?;
                (self.check_work)()?;
                #[cfg(windows)]
                if let Some(generation) = approved {
                    stage.set("续传维护源码首验与持有");
                    // verify_execution 已将此路径与原失败执行根、请求和实际选择逐项比对。
                    continuation_run::hold_scope(
                        &mut scope,
                        &snapshot.target_request().execution,
                        || {
                            source.check()?;
                            storage.check()?;
                            (self.check_work)()?;
                            snapshot.checkpoint()?;
                            generation.checkpoint()
                        },
                    )?;
                }
                common::ensure_new_directory(backend, self.directory, "中断观察唯一输出")?;
                stage.set("目标代次、服务与角色停机");
                let target = ReferenceTarget::open_independent(
                    backend,
                    binding.clone(),
                    &storage,
                    self.directory,
                    &scope,
                )?;
                let check_work = self.check_work;
                #[cfg(windows)]
                let generation = approved.or_else(|| self.measurement.map(|m| m.generation));
                #[cfg(windows)]
                let archive = self.measurement.map(|m| m.archive);
                #[cfg(windows)]
                let boundary = || {
                    source.check()?;
                    check_work()?;
                    snapshot.checkpoint()?;
                    target.checkpoint()
                };
                #[cfg(windows)]
                let monitor = generation
                    .map(|current| {
                        boundary()?;
                        let held = current.measurement_monitor(backend)?;
                        if let Err(error) = boundary() {
                            return held.finish(Err(error), current.live(backend));
                        }
                        Ok((current, held))
                    })
                    .transpose()?;
                let check = || {
                    #[cfg(windows)]
                    source.check()?;
                    #[cfg(windows)]
                    if let Some(archive) = archive {
                        archive.checkpoint()?;
                    }
                    #[cfg(windows)]
                    if let Some((current, held)) = &monitor {
                        held.observe(|| current.live(backend))?;
                    }
                    check_work()?;
                    snapshot.checkpoint()?;
                    target.checkpoint()
                };
                #[cfg(windows)]
                let result = if let Some(resume) = &self.resume {
                    resume.run(self, stage, (&source, &storage), &target, &scope, &check)
                } else if let Some(m) = self.measurement {
                    m.observe(self, &target, &scope, stage, runtime, &check)
                } else {
                    self.collect(&target, &scope, stage, runtime, &check)
                };
                #[cfg(not(windows))]
                let result = self.collect(&target, &scope, stage, runtime, &check);
                if result.is_ok() {
                    stage.set("观察窗口末端存储和原件");
                }
                let result = combine(result, check());
                #[cfg(windows)]
                if let Some((current, held)) = &monitor {
                    // 离开线程摘要作用域后完整重读，即使采集或末次守卫失败也要终检。
                    return held.finish(result, current.live(backend));
                }
                result
            })();
            let result = combine(result, self.original.check(true));
            #[cfg(windows)]
            if approved.is_some() {
                return storage.finish(continuation_run::finish_scope(result, &scope));
            }
            storage.finish(combine(result, scope.assert_unchanged()))
        })();
        #[cfg(windows)]
        let result = source.finish(result);
        result
    }

    fn collect(
        &self,
        target: &ReferenceTarget<'_>,
        scope: &Scope,
        stage: &Cell<&'static str>,
        runtime: &dyn Fn() -> Result<()>,
        check: &(dyn Fn() -> Result<()> + Sync),
    ) -> Result<Value> {
        stage.set("原前像、四库和备份");
        let snapshot = self.snapshot;
        let (before, after) = expected_images::expected_images(
            snapshot.plan(),
            &snapshot.manifest().value,
            target.initialized(),
        )?;
        let file = observations::read_image(
            self.backend,
            path(&snapshot.plan()["work_dir"])?,
            "before",
            &self.original.failed.value["resource_images"]["before"],
            snapshot.target(),
        )?;
        let original = || {
            observations::check_image(
                self.backend,
                &file,
                &before,
                target.initialized_directory(),
                &snapshot.target_request().document.value,
                None,
            )
        };
        original()?;
        let task_list = super::model::resources(
            &json!({"plan":snapshot.plan(),"root":snapshot.root(),"manifest":snapshot.manifest().value}),
        )?;
        let tasks = document::array(&task_list, "测量恢复任务")?;
        if tasks.len() != 260
            || tasks[..4].iter().any(|row| row["kind"] != "database")
            || tasks[4..].iter().any(|row| row["kind"] != "object")
        {
            return Err("原备份未覆盖四库和全部对象".into());
        }
        let observation = Observation {
            backend: self.backend,
            target,
            scope,
            reference: snapshot.plan(),
            manifest: snapshot.manifest(),
            plan: snapshot.target(),
        };
        let mutex = Mutex::new(());
        let serial = || {
            let _guard = mutex.lock().map_err(|_| "观察检查点中断")?;
            check()
        };
        let capture = |name: &str, label| {
            stage.set("观察前停机登记和原服务");
            runtime()?;
            target.check()?;
            stage.set(label);
            let result = observation.interrupted(
                &self.directory.join(name),
                &after,
                &tasks[4..],
                &serial,
            )?;
            stage.set("观察后服务和停机登记");
            target.check()?;
            runtime()?;
            Ok::<_, Box<dyn std::error::Error>>(result)
        };
        let first = capture("first", "首次四库、五桶、对象与 Redis 观察")?;
        let last = capture("last", "末次四库、五桶、对象与 Redis 观察")?;
        stage.set("首尾观察对照");
        first.check()?;
        last.check()?;
        file.assert_unchanged()?;
        original()?;
        if first.summary != last.summary {
            return Err("现场首尾变化".into());
        }
        Ok(json!({"first":first.proof,"last":last.proof,"state":first.summary}))
    }
}
