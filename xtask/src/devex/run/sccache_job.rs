//! Windows 单一样本独立持有前台 sccache 与 Cargo，统计及关闭不进入采样窗口。
#![cfg(windows)]

use std::{
    collections::BTreeMap,
    net::{IpAddr, Ipv4Addr, TcpListener},
    path::{Path, PathBuf},
    process::{Command, ExitStatus, Output, Stdio},
    thread,
    time::{Duration, Instant},
};

use serde::Serialize;
use serde_json::Value;
use winsafe::{FILETIME, HPROCESS, co, guard::CloseHandleGuard, prelude::kernel_Hprocess};

use super::super::memory::MemoryReading;
use crate::{Result, process::windows_tcp};

const CONTROL_TIMEOUT: Duration = Duration::from_secs(30);
const CARGO_TIMEOUT: Duration = Duration::from_secs(3600);
const POLL: Duration = Duration::from_millis(25);

#[derive(Serialize)]
pub(crate) struct Receipt {
    pub(crate) server_pid: u32,
    pub(crate) server_created_100ns: String,
    pub(crate) peak_bytes: Option<u64>,
    pub(crate) stats: Value,
}

pub(super) struct Job {
    group: processkit::ProcessGroup,
    server: tokio::process::Child,
    handle: CloseHandleGuard<HPROCESS>,
    server_pid: u32,
    created: u64,
    port: u16,
    backend: PathBuf,
    executable: PathBuf,
    environment: BTreeMap<String, String>,
    peak_bytes: Option<u64>,
    closed: bool,
    failed: bool,
    runtime: tokio::runtime::Runtime,
}

impl Job {
    pub(super) fn start(backend: &Path, environment: &BTreeMap<String, String>) -> Result<Self> {
        let port = environment
            .get("SCCACHE_SERVER_PORT")
            .ok_or("独立 sccache Job 缺少明确端口")?
            .parse::<u16>()
            .ok()
            .filter(|port| *port != 0)
            .ok_or("独立 sccache Job 端口无效")?;
        if !windows_tcp::listeners(port)?.is_empty() {
            return Err("独立 sccache Job 端口已被占用，不发送停止命令".into());
        }
        drop(TcpListener::bind((Ipv4Addr::LOCALHOST, port))?);
        let executable = processkit::Command::new("sccache")
            .envs(environment)
            .resolve_program()
            .map_err(|_| "无法定位已核验的 sccache 工具")?;
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        let entered = runtime.enter();
        let group = processkit::ProcessGroup::new().map_err(|_| "创建独立 sccache Job 失败")?;
        let mut command = client_command(&executable, backend, environment);
        command
            .env("SCCACHE_START_SERVER", "1")
            .env("SCCACHE_NO_DAEMON", "1")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        let server = group
            .spawn(tokio::process::Command::from(command))
            .map_err(|_| "在独立 Job 启动前台 sccache 失败")?;
        let server_pid = server.id().ok_or("前台 sccache 缺少直接子进程身份")?;
        let handle = HPROCESS::OpenProcess(
            co::PROCESS::QUERY_LIMITED_INFORMATION | co::PROCESS::SYNCHRONIZE,
            false,
            server_pid,
        )
        .map_err(|_| "无法持有前台 sccache 进程身份")?;
        let created = creation(&handle)?;
        let image = handle
            .QueryFullProcessImageName(co::PROCESS_NAME::WIN32)
            .map_err(|_| "无法核验前台 sccache 工具映像")?;
        if same_file::Handle::from_path(image)? != same_file::Handle::from_path(&executable)? {
            return Err("前台 sccache 映像不是已绑定工具".into());
        }
        drop(entered);
        let mut job = Self {
            group,
            server,
            handle,
            server_pid,
            created,
            port,
            backend: backend.to_path_buf(),
            executable,
            environment: environment.clone(),
            peak_bytes: None,
            closed: false,
            failed: false,
            runtime,
        };
        let result = job.wait_ready();
        job.complete(result)?;
        Ok(job)
    }

    pub(super) fn execute(&mut self, mut command: Command) -> Result<(ExitStatus, MemoryReading)> {
        let result = (|| {
            if self.closed || self.failed {
                return Err("独立 sccache Job 已关闭或失败，不能执行后续样本".into());
            }
            let selected = command
                .get_envs()
                .find(|(key, _)| *key == "SCCACHE_SERVER_PORT")
                .and_then(|(_, value)| value)
                .and_then(|value| value.to_str());
            if selected != Some(self.port.to_string().as_str()) {
                return Err("Cargo 命令没有显式绑定同一 sccache Job 端口".into());
            }
            self.require_sample_owner()?;
            command
                .env_remove("SCCACHE_START_SERVER")
                .env_remove("SCCACHE_NO_DAEMON");
            let entered = self.runtime.enter();
            let mut child = self
                .group
                .spawn(tokio::process::Command::from(command))
                .map_err(|_| "在独立 sccache Job 启动 Cargo 失败")?;
            drop(entered);
            let status = self
                .runtime
                .block_on(async { tokio::time::timeout(CARGO_TIMEOUT, child.wait()).await })
                .map_err(|_| "独立 sccache Job 的 Cargo 执行超时")?
                .map_err(|_| "等待独立 sccache Job 的 Cargo 退出失败")?;
            // 直接子进程结束后立即读取原 Job 峰值，先于任何 stats/stop 子命令。
            let reading = MemoryReading::from_result((|| {
                let stats = self
                    .group
                    .stats()
                    .map_err(|_| "读取独立 sccache Job 峰值失败")?;
                if stats.active_process_count != 1 {
                    return Err("Cargo 退出后独立 Job 并非仅剩原 sccache，内存窗口不完整".into());
                }
                stats
                    .peak_memory_bytes
                    .ok_or_else(|| "独立 sccache Job 未提供峰值提交内存".into())
            })());
            self.peak_bytes = match &reading {
                MemoryReading::Measured { peak_bytes } => Some(*peak_bytes),
                MemoryReading::Unavailable { .. } => None,
            };
            self.require_sample_owner()?;
            Ok((status, reading))
        })();
        self.complete(result)
    }

    pub(super) fn finish(mut self) -> Result<Receipt> {
        let result = (|| {
            if self.closed || self.failed {
                return Err("独立 sccache Job 已关闭或失败，不能声明正常收口".into());
            }
            self.require_server_only()?;
            let output = self.control(&["--show-stats", "--stats-format", "json"])?;
            let stats = serde_json::from_slice(&output.stdout)
                .map_err(|_| "独立 sccache Job 统计不是合法 JSON")?;
            self.require_server_only()?;
            self.control(&["--stop-server"])?;
            let status = self
                .runtime
                .block_on(async { tokio::time::timeout(CONTROL_TIMEOUT, self.server.wait()).await })
                .map_err(|_| "等待原前台 sccache 正常退出超时")?
                .map_err(|_| "等待原前台 sccache 正常退出失败")?;
            if !status.success() {
                return Err("原前台 sccache 未正常退出".into());
            }
            self.wait_empty()?;
            self.wait_closed()?;
            self.closed = true;
            Ok(Receipt {
                server_pid: self.server_pid,
                server_created_100ns: self.created.to_string(),
                peak_bytes: self.peak_bytes,
                stats,
            })
        })();
        self.complete(result)
    }

    fn wait_ready(&mut self) -> Result<()> {
        let deadline = Instant::now() + CONTROL_TIMEOUT;
        loop {
            self.require_identity()?;
            let rows = windows_tcp::listeners(self.port)?;
            if !rows.is_empty() {
                self.require_server()?;
                return Ok(());
            }
            if Instant::now() >= deadline {
                return Err("原前台 sccache 未在期限内建立监听".into());
            }
            thread::sleep(POLL);
        }
    }

    fn require_identity(&mut self) -> Result<()> {
        self.require_live_handle()?;
        let member = self
            .group
            .members_info()?
            .into_iter()
            .find(|member| member.pid() == self.server_pid)
            .ok_or("前台 sccache 不属于自持 Job")?;
        if member.start_time() != Some(self.created) {
            return Err("前台 sccache Job 成员创建身份不符".into());
        }
        Ok(())
    }

    fn require_live_handle(&mut self) -> Result<()> {
        if self.server.try_wait()?.is_some()
            || self.handle.WaitForSingleObject(Some(0))? != co::WAIT::TIMEOUT
            || creation(&self.handle)? != self.created
        {
            return Err("原前台 sccache 已退出或创建身份变化".into());
        }
        Ok(())
    }

    fn require_sample_owner(&mut self) -> Result<()> {
        self.require_live_handle()?;
        if self.group.members()? != [self.server_pid] {
            return Err("Cargo 采样区间的独立 Job 并非仅剩原 sccache".into());
        }
        Ok(())
    }

    fn require_server(&mut self) -> Result<()> {
        self.require_identity()?;
        let rows = windows_tcp::listeners(self.port)?;
        if rows.is_empty()
            || rows.iter().any(|row| {
                row.owner != self.server_pid
                    || !row
                        .address
                        .parse::<IpAddr>()
                        .is_ok_and(|ip| ip.is_loopback())
            })
        {
            return Err("sccache 端口并非仅由原 Job daemon 在回环地址监听，不发送控制命令".into());
        }
        self.require_identity()
    }

    fn require_server_only(&mut self) -> Result<()> {
        self.require_server()?;
        if self.group.members()? != [self.server_pid] {
            return Err("独立 sccache Job 仍有其他成员，不能交叠样本或发送收口控制命令".into());
        }
        Ok(())
    }

    fn control(&self, arguments: &[&str]) -> Result<Output> {
        let mut command = client_command(&self.executable, &self.backend, &self.environment);
        command
            .args(arguments)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let entered = self.runtime.enter();
        let child = self
            .group
            .spawn(tokio::process::Command::from(command))
            .map_err(|_| "在独立 sccache Job 启动控制子命令失败")?;
        drop(entered);
        let output = self
            .runtime
            .block_on(async {
                tokio::time::timeout(CONTROL_TIMEOUT, child.wait_with_output()).await
            })
            .map_err(|_| "独立 sccache Job 控制子命令超时")?
            .map_err(|_| "等待独立 sccache Job 控制子命令失败")?;
        if !output.status.success() {
            return Err("独立 sccache Job 控制子命令未成功，不回显工具参数及输出".into());
        }
        Ok(output)
    }

    fn wait_empty(&self) -> Result<()> {
        let deadline = Instant::now() + CONTROL_TIMEOUT;
        while !self.group.members()?.is_empty() {
            if Instant::now() >= deadline {
                return Err("独立 sccache Job 成员未在期限内全部退出".into());
            }
            thread::sleep(POLL);
        }
        if self.handle.WaitForSingleObject(Some(0))? != co::WAIT::OBJECT_0 {
            return Err("原前台 sccache 句柄尚未确认退出".into());
        }
        Ok(())
    }

    fn wait_closed(&self) -> Result<()> {
        let deadline = Instant::now() + CONTROL_TIMEOUT;
        loop {
            let rows = windows_tcp::listeners(self.port)?;
            if rows.is_empty() {
                return Ok(());
            }
            if rows.iter().any(|row| row.owner != self.server_pid) {
                return Err("原 sccache 端口已有其他监听者，未向其发送停止命令".into());
            }
            if Instant::now() >= deadline {
                return Err("原 sccache 端口未在期限内关闭".into());
            }
            thread::sleep(POLL);
        }
    }

    fn complete<T>(&mut self, result: Result<T>) -> Result<T> {
        match result {
            Ok(value) => Ok(value),
            Err(original) => {
                self.failed = true;
                let killed = self
                    .group
                    .kill_all()
                    .map_err(|_| "回收自持 sccache Job 失败");
                let waited = self.wait_empty();
                let port_closed = self.wait_closed();
                if killed.is_ok() && waited.is_ok() && port_closed.is_ok() {
                    self.closed = true;
                    Err(original)
                } else {
                    Err(format!("{original}；自持 Job 回收或退出核验失败").into())
                }
            }
        }
    }
}

impl Drop for Job {
    fn drop(&mut self) {
        if !self.closed {
            // 兜底仅触及自己创建的 Job，不向端口上的任何未知服务发送停止请求。
            let _ = self.group.kill_all();
        }
    }
}

fn client_command(
    executable: &Path,
    backend: &Path,
    environment: &BTreeMap<String, String>,
) -> Command {
    let mut command = crate::process::child_command(executable);
    command
        .current_dir(backend)
        .envs(environment)
        .env_remove("SCCACHE_START_SERVER")
        .env_remove("SCCACHE_NO_DAEMON");
    command
}

fn creation(handle: &HPROCESS) -> Result<u64> {
    let mut created = FILETIME::default();
    let mut exit = FILETIME::default();
    let mut kernel = FILETIME::default();
    let mut user = FILETIME::default();
    handle
        .GetProcessTimes(&mut created, &mut exit, &mut kernel, &mut user)
        .map_err(|_| "读取原前台 sccache 创建身份失败")?;
    Ok((u64::from(created.dwHighDateTime) << 32) | u64::from(created.dwLowDateTime))
}
