//! 只有持有原 Job 和实际子进程句柄的协调器能发送一次数据写入许可。
use std::{path::Path, time::Duration};

use processkit::{
    CancellationToken, Command, Mechanism, Outcome, ProcessGroup, RunningProcess, StdioMode,
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::time::{self, Instant};
use winsafe::{HPROCESS, co, guard::CloseHandleGuard, prelude::kernel_Hprocess};

use super::super::producer::{CandidateInputs, Completed};
use super::{
    ChildFailure, MARKER, ProtectedInputs, Result, close_owned_windows_job, payload,
    system_environment,
};
use crate::recovery::clone::native::{lifecycle::identity, resources::common};

pub(in super::super) fn run_candidate(
    backend: &Path,
    plan: &Path,
    preflight: &Path,
    timeout: Duration,
    setup: &CandidateInputs,
    check: impl Fn() -> Result<()>,
) -> Result<Completed> {
    if !(Duration::from_secs(1)..=Duration::from_secs(604_800)).contains(&timeout) {
        return Err("参考数据准备阶段时限必须在 1 至 604800 秒之间".into());
    }
    let executable = std::env::current_exe()?;
    let authorization = payload(backend, plan, preflight)?;
    let inputs = ProtectedInputs::open([executable.clone()])?;
    let launch = |producer: Value| {
        check()?;
        inputs.assert_unchanged()?;
        let owner =
            common::process_identity(std::process::id())?.ok_or("候选数据协调器缺少创建身份")?;
        let authorization = json!({
            "producer":{"name":"dataset","identity":producer},
            "owner":owner,"job":"windows-job-object","tool":common::binding(&executable)?,
            "stdin_sha256":hex::encode(Sha256::digest(authorization.as_bytes())),
        });
        setup.publish_launch(&authorization, plan, preflight)
    };
    let command = Command::new(&executable)
        .arg(MARKER)
        .current_dir(backend)
        .env_clear()
        .envs(system_environment())
        .keep_stdin_open()
        .stdout(StdioMode::Null)
        .stderr(StdioMode::Null)
        .create_no_window();
    let result = execute(
        command,
        &executable,
        authorization.as_bytes(),
        timeout,
        launch,
    )
    .and_then(|(receipt, stopped)| {
        receipt.confirm().map_err(|_| ChildFailure {
            status: Some(0),
            confirmed_closed: true,
            reason: "候选数据生产者原启动收据变化",
            executable_check_failed: false,
        })?;
        Ok(receipt.completed(stopped))
    });
    let changed = inputs.assert_unchanged().is_err();
    match result {
        Ok(value) if !changed => Ok(value),
        Ok(_) => Err(ChildFailure {
            status: Some(0),
            confirmed_closed: true,
            reason: "候选数据生产者终态未获确认",
            executable_check_failed: true,
        }
        .into()),
        Err(mut error) => {
            if changed && let Some(failure) = error.downcast_mut::<ChildFailure>() {
                failure.executable_check_failed = true;
            }
            Err(error)
        }
    }
}

fn execute<L>(
    command: Command,
    executable: &Path,
    authorization: &[u8],
    timeout: Duration,
    launch: impl FnOnce(Value) -> Result<L>,
) -> Result<(L, Value)> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let group = ProcessGroup::new()?;
    let token = CancellationToken::new();
    let command = command.cancel_on(token.clone()).timeout(timeout);
    let mut status = None;
    let mut reason = "候选数据生产者启动未获确认";
    let result: Result<(L, Value)> = runtime.block_on(async {
        let deadline = Instant::now() + timeout;
        let process = time::timeout_at(deadline, async {
            let mut process = group.start(&command).await?;
            reason = "候选数据生产者的真实创建身份或 Job 归属未获确认";
            let identity = DirectChild::capture(&group, &process, executable)?;
            reason = "候选数据生产者启动收据或写入许可未获确认";
            let receipt = launch(identity.snapshot.clone())?;
            identity.require_live(&group)?;
            if Instant::now() >= deadline {
                reason = "候选数据生产者达到阶段时限";
                return Err("候选数据生产者达到阶段时限".into());
            }
            let mut stdin = process
                .take_stdin()
                .ok_or("候选数据生产者缺少原受管 stdin")?;
            stdin.write(authorization).await?;
            stdin.finish().await?;
            reason = "候选数据生产者的退出状态未获确认";
            let outcome = process.wait().await?;
            status = outcome.code();
            if !matches!(outcome, Outcome::Exited(0))
                || token.is_cancelled()
                || Instant::now() >= deadline
            {
                reason = "候选数据生产者达到期限或未正常零码退出";
                return Err("候选数据生产者没有可信的正常退出".into());
            }
            reason = "候选数据生产者的原句柄或 Job 终态未获确认";
            let terminal = identity.terminal(&group).await?;
            if Instant::now() >= deadline {
                reason = "候选数据生产者达到阶段时限";
                return Err("候选数据生产者达到阶段时限".into());
            }
            Ok((receipt, terminal))
        })
        .await;
        match process {
            Ok(result) => result,
            Err(_) => {
                reason = "候选数据生产者达到阶段时限";
                Err("候选数据生产者达到阶段时限".into())
            }
        }
    });
    match result {
        Ok(value) => Ok(value),
        Err(_) => {
            token.cancel();
            let confirmed_closed = close_owned_windows_job(&group).is_ok();
            Err(ChildFailure {
                status,
                confirmed_closed,
                reason,
                executable_check_failed: false,
            }
            .into())
        }
    }
}

struct DirectChild {
    handle: CloseHandleGuard<HPROCESS>,
    pid: u32,
    created: u64,
    snapshot: Value,
}

impl DirectChild {
    fn capture(group: &ProcessGroup, process: &RunningProcess, executable: &Path) -> Result<Self> {
        if group.mechanism() != Mechanism::JobObject {
            return Err("候选数据生产者缺少原 Windows Job".into());
        }
        let pid = process.pid().ok_or("候选数据生产者 PID 未确认")?;
        let handle = HPROCESS::OpenProcess(
            co::PROCESS::QUERY_LIMITED_INFORMATION | co::PROCESS::SYNCHRONIZE,
            false,
            pid,
        )?;
        let snapshot = identity::windows_snapshot(&handle, pid)?;
        let (created, _) = identity::windows_lifetime(&handle, pid)?;
        let image = Path::new(
            snapshot["executable"]
                .as_str()
                .ok_or("候选数据生产者映像未确认")?,
        );
        let expected_start = created.to_string();
        if created == 0
            || snapshot["started"].as_str() != Some(expected_start.as_str())
            || !same_file::is_same_file(executable, image)?
        {
            return Err("候选数据生产者不属于原可执行文件及创建代次".into());
        }
        let child = Self {
            handle,
            pid,
            created,
            snapshot,
        };
        child.require_live(group)?;
        Ok(child)
    }

    fn require_live(&self, group: &ProcessGroup) -> Result<()> {
        let member = group.members_info()?.into_iter().any(|item| {
            item.pid() == self.pid
                && item.start_time() == Some(self.created)
                && item.ppid() == Some(std::process::id())
        });
        if !member || self.handle.WaitForSingleObject(Some(0))? != co::WAIT::TIMEOUT {
            return Err("候选数据生产者不是原 Job 中仍存活的创建代次".into());
        }
        Ok(())
    }

    async fn terminal(self, group: &ProcessGroup) -> Result<Value> {
        if self.handle.WaitForSingleObject(Some(0))? != co::WAIT::OBJECT_0
            || self.handle.GetExitCodeProcess()? != 0
        {
            return Err("候选数据生产者原句柄未确认零码退出".into());
        }
        let (created, exited) = identity::windows_lifetime(&self.handle, self.pid)?;
        if created != self.created || exited < created {
            return Err("候选数据生产者原创建代次或退出时间不同".into());
        }
        // 原句柄已确认同代零码退出，Job 的活动计数和成员列表可能稍后才清空。
        drop(self);
        let deadline = Instant::now() + Duration::from_secs(1);
        loop {
            let active = group.stats()?.active_process_count;
            let members = group.members()?;
            if active == 0 && members.is_empty() {
                break;
            }
            if Instant::now() >= deadline {
                return Err("候选数据生产者整树终态未清空".into());
            }
            time::sleep(Duration::from_millis(10)).await;
        }
        Ok(json!({"code":0, "exited_filetime":exited.to_string(), "job_active_process_count":0}))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{cell::Cell, io::Read};

    const CHILD: &str = "ryframe-candidate-dataset-producer-test-child";
    const PERMIT: &[u8] = b"dataset-test-permit";

    #[test]
    fn candidate_worker_uses_one_original_job_identity_and_waits_for_its_permit() -> Result<()> {
        if std::env::args_os().any(|argument| argument == CHILD) {
            let mut input = Vec::new();
            std::io::stdin().read_to_end(&mut input)?;
            assert_eq!(input, PERMIT);
            return Ok(());
        }
        let module = module_path!().split_once("::").unwrap().1;
        let test = format!(
            "{module}::candidate_worker_uses_one_original_job_identity_and_waits_for_its_permit"
        );
        let executable = std::env::current_exe()?;
        let command = || {
            Command::new(&executable)
                .args(["--exact", &test, "--skip", CHILD])
                .env_clear()
                .envs(system_environment())
                .keep_stdin_open()
                .stdout(StdioMode::Null)
                .stderr(StdioMode::Null)
                .create_no_window()
        };
        let admitted = Cell::new(false);
        let (producer, terminal) = execute(
            command(),
            &executable,
            PERMIT,
            Duration::from_secs(10),
            |identity| {
                assert!(!admitted.replace(true));
                assert!(identity["pid"].as_u64().is_some_and(|pid| pid > 1));
                assert!(same_file::is_same_file(
                    &executable,
                    Path::new(identity["executable"].as_str().unwrap())
                )?);
                Ok(identity)
            },
        )?;
        assert!(admitted.get());
        assert_eq!(terminal["code"], 0);
        assert_eq!(terminal["job_active_process_count"], 0);
        assert!(
            terminal["exited_filetime"]
                .as_str()
                .unwrap()
                .parse::<u64>()?
                >= producer["started"].as_str().unwrap().parse::<u64>()?
        );

        admitted.set(false);
        let other = executable.with_extension("candidate-producer-nonexistent");
        let error = execute(command(), &other, PERMIT, Duration::from_secs(10), |_| {
            admitted.set(true);
            Ok(())
        })
        .unwrap_err();
        let failure = error.downcast_ref::<ChildFailure>().unwrap();
        assert!(failure.confirmed_closed);
        assert!(!admitted.get());
        assert_eq!(failure.status, None);
        assert!(failure.to_string().contains("创建身份"));
        Ok(())
    }
}
