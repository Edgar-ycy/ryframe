//! monitor 拥有完整进程树；supervisor 仅在候选授权后启动产品。
use super::{
    launch,
    operation::{self, Operation},
    preparation::{self, Stage},
    process,
    role::Role,
    tree,
};
use crate::{
    Result,
    process::{ChildGroup, stop_child},
    recovery::clone::native::{json, resources::common},
};
use serde_json::{Value, json};
#[cfg(windows)]
use std::io::Write;
use std::{
    fs,
    path::{Path, PathBuf},
    process::Stdio,
    thread,
    time::{Duration, Instant},
};

#[cfg(target_os = "linux")]
#[path = "supervisor/linux_members.rs"]
mod linux_members;

#[cfg(not(any(windows, target_os = "linux")))]
fn sample_members(child: &crate::process::ManagedChild, members: &mut Vec<Value>) -> Result<()> {
    for pid in child.member_pids()? {
        if let Some(identity) = common::process_identity(pid)?
            && !members.contains(&identity)
        {
            members.push(identity);
        }
    }
    Ok(())
}

fn inputs(args: &Value) -> Result<(Role, PathBuf, PathBuf, String)> {
    json::exact(
        args,
        &["backend", "directory", "operation_id", "role"],
        "角色监督请求",
    )?;
    if !super::documents::hex(&args["operation_id"], 32) {
        return Err("角色监督操作ID无效".into());
    }
    let backend = operation::canonical(Path::new(args["backend"].as_str().ok_or("缺少后端目录")?))?;
    let directory =
        operation::canonical(Path::new(args["directory"].as_str().ok_or("缺少运行目录")?))?;
    let role = Role::parse(&args["role"])?;
    // 前端新命令沿用发布者冻结的描述符拼法，核验真实路径后不重签输入。
    let (backend, directory) = if role == Role::Frontend {
        (
            PathBuf::from(args["backend"].as_str().ok_or("缺少后端目录")?),
            PathBuf::from(args["directory"].as_str().ok_or("缺少运行目录")?),
        )
    } else {
        (backend, directory)
    };
    Ok((
        role,
        backend,
        directory,
        args["operation_id"].as_str().ok_or("缺少操作ID")?.into(),
    ))
}
fn operation(role: Role, backend: &Path, directory: &Path, id: &str) -> Result<Operation> {
    let op = Operation::read(role, directory, &operation::source(directory)?)?;
    op.load_request(backend)?.validate()?;
    if op.id()? != id
        || op.request["operation"]
            != if role == Role::Frontend {
                "run"
            } else {
                "start"
            }
        || op.request["backend_root"] != json!(backend)
    {
        return Err("角色监督进程不属于当前start操作".into());
    }
    Ok(op)
}
fn monitor_operation(
    role: Role,
    backend: &Path,
    directory: &Path,
    id: &str,
    monitor: &Value,
) -> Result<Operation> {
    if role == Role::Frontend {
        operation(role, backend, directory, id)
    } else {
        // 先取得既有原子绑定，失败旁证只能属于本次受管操作。
        let op = Operation::read(role, directory, &operation::source(directory)?)?;
        if op.id()? != id || op.request["backend_root"] != json!(backend) {
            return Err("角色监督进程不属于当前start操作".into());
        }
        let request = preparation::step(&op, monitor, Stage::RuntimeInput, || {
            op.load_request(backend)
        })?;
        preparation::step(&op, monitor, Stage::RequestContract, || {
            request.validate()?;
            if op.request["operation"] != "start" {
                return Err("角色监督进程不属于当前start操作".into());
            }
            Ok(())
        })?;
        Ok(op)
    }
}
fn spawn_supervisor(
    role: Role,
    args: &Value,
    directory: &Path,
    environment: Option<&super::environment::Environment>,
) -> Result<crate::process::ManagedChild> {
    #[cfg(windows)]
    let (mut command, input, request) = launch::supervisor(args, directory)?;
    #[cfg(not(windows))]
    let mut command = launch::command("supervise", args, directory)?;
    if role == Role::Frontend {
        command.stdout(Stdio::inherit()).stderr(Stdio::inherit());
    }
    if let Some(environment) = environment {
        environment.apply(&mut command)?;
    }
    let child = ChildGroup::new()?.spawn(command)?;
    #[cfg(windows)]
    let child = send_supervisor_request(child, input, &request)?;
    Ok(child)
}

pub(super) fn monitor(args: &Value) -> Result<Value> {
    let (role, backend, directory, id) = inputs(args)?;
    let monitor = process::current()?;
    let op = monitor_operation(role, &backend, &directory, &id, &monitor)?;
    let environment = preparation::step(&op, &monitor, Stage::RuntimeInput, || {
        super::environment::Environment::operation(&op.request)
    })?;
    let child = preparation::step(&op, &monitor, Stage::MemberSpawn, || {
        spawn_supervisor(role, args, &directory, environment.as_ref())
    })?;
    #[cfg(windows)]
    let mut group = preparation::step(&op, &monitor, Stage::MemberIdentity, || {
        crate::recovery::process_tree::Group::from_child(child)
    })?;
    #[cfg(windows)]
    let supervisor = group.identity().clone();
    #[cfg(not(windows))]
    let mut child = child;
    #[cfg(not(windows))]
    let supervisor = preparation::step(&op, &monitor, Stage::MemberIdentity, || {
        common::process_identity(child.id())?.ok_or_else(|| "角色监督进程登记前退出".into())
    })?;
    #[cfg(target_os = "linux")]
    let mut held = preparation::step(&op, &monitor, Stage::MemberIdentity, || {
        linux_members::Members::new(child.id(), &supervisor)
    })?;
    let ready = json!({"format_version":1,"operation_id":id,"directory":directory,"role":role.name(),"scope_id":op.request["scope_id"],"supervisor":supervisor,"monitor":monitor});
    #[cfg(not(windows))]
    let mut members = vec![supervisor.clone()];
    let result: Result<()> = (|| {
        preparation::step(&op, &monitor, Stage::ReadyPublication, || {
            operation::write_new(&tree::path(&directory, role, &id, "ready"), &ready)
        })?;
        loop {
            #[cfg(target_os = "linux")]
            preparation::step(&op, &monitor, Stage::MemberObservation, || {
                held.sample(&child, &mut members)
            })?;
            #[cfg(not(any(windows, target_os = "linux")))]
            sample_members(&child, &mut members)?;
            #[cfg(windows)]
            let status = preparation::step(&op, &monitor, Stage::MemberObservation, || {
                group.observe_supervisor()
            })?;
            #[cfg(not(windows))]
            let status = child.try_wait()?;
            if let Some(status) = status {
                preparation::record_supervisor_exit(&op, &monitor, status);
                break;
            }
            thread::sleep(Duration::from_millis(20));
        }
        Ok(())
    })();
    // 即使直接子进程自然退出，也必须关闭仍留在 Job/group 内的后代。
    #[cfg(windows)]
    let cleanup = group.close();
    #[cfg(windows)]
    let members = group.members();
    #[cfg(not(windows))]
    let cleanup = stop_child(&mut child);
    #[cfg(not(windows))]
    drop(child);
    let error = result.err().or_else(|| cleanup.err());
    #[cfg(not(windows))]
    let mut error = error;
    #[cfg(target_os = "linux")]
    if let Err(wait_error) = held.wait_for_exit() {
        error.get_or_insert(wait_error);
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    wait_for_members(&members, &mut error)?;
    let proof = json!({"format_version":1,"operation_id":id,"directory":directory,"role":role.name(),"scope_id":op.request["scope_id"],"supervisor":supervisor,"monitor":monitor,"status":if error.is_none(){"stopped"}else{"failed"},"members":members,"error_type":error.as_ref().map(|_|"MemberCleanupFailed")});
    operation::write_new(&tree::path(&directory, role, &id, "stopped"), &proof)?;
    if let Some(error) = error {
        return Err(error);
    }
    Ok(Value::Null)
}

#[cfg(windows)]
fn send_supervisor_request(
    mut child: crate::process::ManagedChild,
    mut input: std::io::PipeWriter,
    request: &[u8],
) -> Result<crate::process::ManagedChild> {
    let sent = input.write_all(request);
    // 监督器从标准输入读至 EOF，必须在发布就绪收据前关闭写端。
    drop(input);
    if let Err(error) = sent {
        if let Err(cleanup) = stop_child(&mut child) {
            return Err(
                format!("发送监督请求失败：{error}。本次 Job 关闭未确认：{cleanup}").into(),
            );
        }
        return Err(error.into());
    }
    Ok(child)
}

#[cfg(not(any(windows, target_os = "linux")))]
fn wait_for_members(
    members: &[Value],
    error: &mut Option<Box<dyn std::error::Error>>,
) -> Result<()> {
    let until = Instant::now() + Duration::from_secs(5);
    for identity in members {
        while process::alive(identity)? {
            if Instant::now() >= until {
                *error = Some("角色完整成员尚未退出".into());
                break;
            }
            thread::sleep(Duration::from_millis(20));
        }
    }
    Ok(())
}

pub(super) fn run(args: &Value) -> Result<Value> {
    let (role, backend, directory, id) = inputs(args)?;
    #[cfg(windows)]
    let _git_handles = if role != Role::Frontend {
        Some(crate::recovery::clone::native::source::git_process::SupervisorHandles::begin()?)
    } else {
        None
    };
    let op = operation(role, &backend, &directory, &id)?;
    let identity = process::current()?;
    let ready_path = tree::path(&directory, role, &id, "ready");
    let deadline = Instant::now() + super::preparation_timeout(role);
    while !ready_path.exists() {
        if Instant::now() >= deadline {
            return Err("角色成员监督器登记超时".into());
        }
        thread::sleep(Duration::from_millis(20));
    }
    let ready = operation::read(&ready_path)?;
    if ready["supervisor"] != identity
        || ready["operation_id"] != id
        || ready["directory"] != json!(directory)
        || !process::alive(&ready["monitor"])?
    {
        return Err("角色成员监督器归属无效".into());
    }
    let candidate = preparation::step(&op, &ready["monitor"], Stage::CandidatePublication, || {
        let mut candidate = op.bound(&op.role.kind("candidate"))?;
        candidate["identity"] = identity.clone();
        candidate["created_at_ns"] = json!(operation::now());
        op.publish("candidate.json", &candidate, false)?;
        Ok(candidate)
    })?;
    loop {
        if Instant::now() >= deadline || !op.path.exists() {
            return Err("角色未获得授权，未启动产品".into());
        }
        if op.path.join("supervisor.json").exists() {
            let authorized = op.child("supervisor.json")?;
            if authorized["identity"] != identity
                || authorized["candidate_sha256"] != super::documents::hash(&candidate)?
            {
                return Err("角色监督授权与实际创建身份不匹配".into());
            }
            if Instant::now() >= deadline {
                return Err("角色未获得授权，未启动产品".into());
            }
            break;
        }
        thread::sleep(Duration::from_millis(20));
    }
    let outcome = run_product(&backend, &op, &identity, &ready["monitor"]);
    if let Err(error) = outcome {
        // 原始错误可能来自文件配置；公开结果只保存固定分类与处理建议。
        let message = if error.to_string().contains("就绪超时") {
            format!(
                "{}就绪超时；已退出启动监督器，等待完整成员关闭证明",
                role.label()
            )
        } else {
            format!(
                "{}启动或监督失败；保留日志、完整成员证明和控制锁，显式核对",
                role.label()
            )
        };
        if op.path.exists() && !op.path.join("result.json").exists() {
            let result = op.result("unknown", Value::Null, Some(&message), false)?;
            op.publish("result.json", &result, false)?;
        }
        return Err(super::Rejection(message).into());
    }
    Ok(Value::Null)
}
fn progress(
    backend: &Path,
    op: &Operation,
    phase: &str,
    supervisor: &Value,
    identity: &Value,
) -> Result<()> {
    let guard = super::controller::guard(op.role, op.directory(), Duration::from_secs(10))?;
    op.check()?;
    if op.role != Role::Frontend {
        crate::recovery::fixture_control::artifact::runtime::verify_configuration(
            backend,
            op.directory(),
        )?;
    }
    let authorization = op.child("supervisor.json")?;
    if authorization["identity"] != *supervisor {
        return Err("角色进度收据不属于原监督授权".into());
    }
    let mut value = op.bound(&op.role.kind("progress"))?;
    value["phase"] = json!(phase);
    value["identity"] = identity.clone();
    value["supervisor_sha256"] = json!(super::documents::hash(&authorization)?);
    value["updated_at_ns"] = json!(operation::now());
    op.check_source()?;
    op.publish("progress.json", &value, true)?;
    guard.check()
}
fn run_product(backend: &Path, op: &Operation, supervisor: &Value, monitor: &Value) -> Result<()> {
    let runtime = super::runtime::load(op.role, backend, op.directory())?;
    if op.role == Role::Frontend {
        return run_frontend(backend, op, supervisor, monitor, &runtime);
    }
    progress(backend, op, "launching", supervisor, &Value::Null)?;
    let executable = op.request[op.role.artifact()]["path"]
        .as_str()
        .ok_or("缺少角色产物")?;
    let log = fs::OpenOptions::new().write(true).create_new(true).open(
        op.directory()
            .join(op.request["log"].as_str().ok_or("缺少日志")?),
    )?;
    let mut command = std::process::Command::new(executable);
    launch::environment(&mut command);
    let environment = super::environment::Environment::operation(&op.request)?;
    if let Some(environment) = &environment {
        environment.apply(&mut command)?;
    }
    let configuration = runtime[op.role.config()?].as_str().ok_or("缺少产品配置")?;
    let working_directory = Path::new(configuration)
        .parent()
        .ok_or("产品配置目录缺少工作目录")?;
    command
        .current_dir(working_directory)
        .stdin(Stdio::null())
        .stdout(log.try_clone()?)
        .stderr(log);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0800_0000);
    }
    let mut child = command.spawn()?;
    let product = common::process_identity(child.id())?.ok_or("角色在登记前退出")?;
    if product["executable"] != op.request[op.role.artifact()]["path"] {
        return Err("角色产物与实际创建身份不同".into());
    }
    let tree = tree::register(op, supervisor, monitor, &product)?;
    progress(backend, op, "started", supervisor, &product)?;
    let url = op.request[op.role.ready()].as_str().ok_or("缺少就绪端点")?;
    let deadline = Instant::now()
        + Duration::from_secs_f64(op.request["timeout_seconds"].as_f64().ok_or("无效超时")?);
    while Instant::now() < deadline {
        if child.try_wait()?.is_some() {
            return Err("角色就绪前退出".into());
        }
        require_monitor(monitor)?;
        if super::controller::ready(url)? {
            process::listener(&product, url)?;
            progress(backend, op, "ready", supervisor, &product)?;
            let guard = super::controller::guard(op.role, op.directory(), Duration::from_secs(10))?;
            super::runtime::load(op.role, backend, op.directory())?;
            op.publish(
                "result.json",
                &op.result("running", product, None, false)?,
                false,
            )?;
            guard.check()?;
            drop(guard);
            return supervise_product(&mut child, &tree).map(|_| ());
        }
        thread::sleep(Duration::from_millis(100));
    }
    // supervisor 退出后 monitor 的 Job/group 回收全部成员；这里不按孤立 PID 降级清理。
    Err("角色就绪超时".into())
}
fn run_frontend(
    backend: &Path,
    op: &Operation,
    supervisor: &Value,
    monitor: &Value,
    runtime: &Value,
) -> Result<()> {
    progress(backend, op, "launching", supervisor, &Value::Null)?;
    let argv = runtime["command"]
        .as_array()
        .ok_or("前端命令参数必须为数组")?;
    let executable = argv.first().and_then(Value::as_str).ok_or("前端命令为空")?;
    let mut command = std::process::Command::new(executable);
    command.env_clear();
    for arg in &argv[1..] {
        command.arg(arg.as_str().ok_or("前端命令参数不是字符串")?);
    }
    for (key, value) in runtime["environment"].as_object().ok_or("前端环境无效")? {
        command.env(key, value.as_str().ok_or("前端环境值不是字符串")?);
    }
    command
        .current_dir(runtime["cwd"].as_str().ok_or("前端工作目录缺失")?)
        .stdin(Stdio::null())
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0800_0000);
    }
    let mut child = command.spawn()?;
    let product = common::process_identity(child.id())?.ok_or("前端产品登记前退出")?;
    if product["executable"] != op.request[op.role.artifact()]["path"] {
        return Err("前端实际产物与冻结启动器不一致".into());
    }
    let tree = tree::register(op, supervisor, monitor, &product)?;
    progress(backend, op, "started", supervisor, &product)?;
    let code = supervise_product(&mut child, &tree)?;
    super::runtime::load(op.role, backend, op.directory())?;
    progress(backend, op, "completed", supervisor, &product)?;
    let guard = super::controller::guard(op.role, op.directory(), Duration::from_secs(10))?;
    op.publish(
        "result.json",
        &op.result(
            "stopped",
            Value::Null,
            (code != 0).then_some("前端命令退出失败；核对脱敏日志和原始退出状态，禁止重放"),
            false,
        )?,
        false,
    )?;
    guard.check()
}

pub(in crate::recovery) fn supervise_product(
    child: &mut std::process::Child,
    tree: &Value,
) -> Result<i32> {
    let directory = Path::new(tree["runtime_directory"].as_str().ok_or("目录无效")?);
    let id = tree["operation_id"].as_str().ok_or("操作ID无效")?;
    let control = directory.join(format!(
        "{}-tree-{id}-control.json",
        Role::parse(&tree["role"])?.name()
    ));
    let (code, termination) = loop {
        if let Some(status) = child.try_wait()? {
            break (status.code().unwrap_or(1), "natural");
        }
        require_monitor(&tree["monitor"])?;
        if let Some(crash) = read_stop_request(&control, &tree["operation_id"])? {
            break stop_product(child, crash)?;
        }
        thread::sleep(Duration::from_millis(20));
    };
    operation::write_new(
        &directory.join(format!(
            "{}-tree-{id}-result.json",
            Role::parse(&tree["role"])?.name()
        )),
        &json!({"format_version":1,"kind":"full-stack-process-tree-result","operation_id":id,"process":tree["process"],"exit_code":code,"termination":termination}),
    )?;
    Ok(code)
}

pub(in crate::recovery) fn read_stop_request(
    path: &Path,
    operation_id: &Value,
) -> Result<Option<bool>> {
    if !path.try_exists()? {
        return Ok(None);
    }
    let request = operation::read(path)?;
    json::exact(
        &request,
        &[
            "format_version",
            "kind",
            "operation_id",
            "mode",
            "requested_at_ns",
        ],
        "角色停止请求",
    )?;
    if request["format_version"].as_u64() != Some(1)
        || request["kind"] != "full-stack-process-tree-control"
        || request["operation_id"] != *operation_id
        || !matches!(request["mode"].as_str(), Some("normal" | "crash"))
        || !super::documents::positive(&request["requested_at_ns"])
    {
        return Err("角色停止请求无效".into());
    }
    Ok(Some(request["mode"] == "crash"))
}

fn stop_product(child: &mut std::process::Child, crash: bool) -> Result<(i32, &'static str)> {
    #[cfg(unix)]
    if !crash {
        use nix::{
            sys::signal::{Signal, kill},
            unistd::Pid,
        };
        kill(Pid::from_raw(i32::try_from(child.id())?), Signal::SIGTERM)?;
        let deadline = Instant::now() + Duration::from_secs(1);
        while Instant::now() < deadline {
            if let Some(status) = child.try_wait()? {
                return Ok((status.code().unwrap_or(1), "normal"));
            }
            thread::sleep(Duration::from_millis(20));
        }
    }
    #[cfg(windows)]
    let _ = crash;
    child.kill()?;
    let status = child.wait()?;
    Ok((status.code().unwrap_or(1), "forced"))
}

fn require_monitor(monitor: &Value) -> Result<()> {
    if process::alive(monitor)? {
        return Ok(());
    }
    #[cfg(unix)]
    {
        // 树外控制器失联时不能留下后代；supervisor 自身是受管进程组的组长。
        use nix::{
            sys::signal::{Signal, kill},
            unistd::Pid,
        };
        kill(
            Pid::from_raw(-i32::try_from(std::process::id())?),
            Signal::SIGKILL,
        )?;
    }
    Err("角色成员监督器退出，完整回收结果未知；保留现场".into())
}
