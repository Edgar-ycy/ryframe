//! 只为一次已停止的独立测量复制采集新观察，不签发恢复或重试依据。
use super::{document, publish};
use crate::{
    Result,
    local_test_path::{
        LocalTestPathKind, validate_external_existing_file, validate_local_test_path,
    },
    recovery::{
        clone::native::{
            resources::common,
            target_verify::{guard::Inputs, tree},
        },
        source::evidence::reference_workflow,
    },
    utc_timestamp::rfc3339_order_key,
};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

#[cfg(windows)]
#[path = "interrupted/locks.rs"]
pub(super) mod locks;
#[cfg(windows)]
#[path = "interrupted/prefix.rs"]
pub(in crate::recovery) mod prefix;

#[cfg(windows)]
#[path = "interrupted_authority.rs"]
mod authority;
#[cfg(windows)]
pub(super) use authority::{review::run as review, with_observation};

pub(super) fn continue_authorized(
    backend: &Path,
    approval: &Path,
    sha256: &str,
    output: &Path,
) -> Result<()> {
    #[cfg(windows)]
    return authority::run(backend, approval, sha256, output);

    #[cfg(not(windows))]
    {
        let _ = (backend, approval, sha256, output);
        Err("对象接续仅支持原 Windows 本机".into())
    }
}

pub(super) fn verify_projection(
    backend: &Path,
    approval: &Path,
    sha256: &str,
    output: &Path,
) -> Result<()> {
    #[cfg(windows)]
    return authority::verify_projection(backend, approval, sha256, output);

    #[cfg(not(windows))]
    {
        let _ = (backend, approval, sha256, output);
        Err("对象接续投影核验仅支持原 Windows 本机".into())
    }
}

pub(super) fn run(backend: &Path, request: &Path, output: &Path) -> Result<()> {
    if !cfg!(windows) {
        return Err("中断复制观察仅支持原 Windows 本机".into());
    }
    let input = document::read(request, backend, "中断复制观察请求")?;
    let value = &input.value;
    document::exact(
        value,
        &[
            "format_version",
            "kind",
            "reference_plan",
            "target_plan",
            "runtime_registration",
            "failed",
            "execution_root",
            "controller",
            "reconciliation_intent",
            "reconciliation_diagnostic",
        ],
        "中断复制观察请求",
    )?;
    if value["format_version"] != 1 || value["kind"] != "observe-interrupted-copy" {
        return Err("观察请求版本或类型错误".into());
    }
    let controller = &value["controller"];
    let authority = Controller::read(backend, controller)
        .map_err(|_| "中断复制原进程、日志或可执行文件绑定无效")?;
    let diagnostic = document::binding_shape(&value["reconciliation_diagnostic"], "未决写入诊断")?;
    terminal(
        &std::fs::read_to_string(&authority.log).map_err(|_| "无法读取原终止日志")?,
        &diagnostic.path,
    )?;
    let output = validate_local_test_path(output, backend, LocalTestPathKind::OutputFile)?;
    let parent = output.parent().ok_or("观察结果缺少父目录")?;
    if Some(parent) != authority.log.parent() || output.try_exists()? {
        return Err("只接受原终止日志同层的新观察文件".into());
    }
    let mut folder = output.file_name().ok_or("缺少新观察文件名")?.to_owned();
    folder.push(".observations");
    let directory = parent.join(folder);
    let check = || {
        input
            .assert_unchanged()
            .map_err(|_| "中断观察请求发生变化")?;
        authority
            .check()
            .map_err(|_| "原控制器仍可能在线或终止证据发生变化".into())
    };
    check()?;
    reference_workflow::observe_interrupted(
        backend,
        &input,
        &directory,
        &check,
        |observation, boundary| finish(backend, &input, &directory, &output, observation, boundary),
    )
}

fn finish(
    backend: &Path,
    input: &document::Document,
    directory: &Path,
    output: &Path,
    observation: &Value,
    check: &dyn Fn() -> Result<()>,
) -> Result<()> {
    let controller = &input.value["controller"];
    check()?;
    let inventory =
        tree::snapshot(backend, directory, false).map_err(|_| "无法核验中断观察产物")?;
    let evidence =
        Inputs::open(tree::files(directory, &inventory)?).map_err(|_| "无法持有中断观察产物")?;
    let files_sha256 = document::hash(&inventory)?;
    let report = json!({"kind":"interrupted-copy-observation","format_version":1,
        "request":document::binding(input),"controller":controller,
        "original_pid_absent":true,"structured_exit_receipt":false,"authoritative_exit":false,
        "remote_writes":0,"automatic_retry_permitted":false,"successor_authorized":false,
        "restore_qualified":false,"measurement_qualified":false,"copy_complete":false,
        "observation":observation,"files_sha256":files_sha256});
    publish::publish_verified(output, &report, || {
        check()?;
        evidence.check()?;
        for name in ["first", "last"] {
            if document::hash(&tree::snapshot(backend, &directory.join(name), false)?)?
                != observation["observed"][name]["files_sha256"]
            {
                return Ok(false);
            }
        }
        let unchanged = tree::snapshot(backend, directory, false)? == inventory;
        check()?;
        Ok(unchanged)
    })?;
    println!(
        "{}",
        json!({"status":"interrupted_copy_observed","sha256":document::hash(&report)?,"remote_writes":0})
    );
    Ok(())
}

struct Controller {
    pid: u32,
    log: PathBuf,
    files: Inputs,
}

impl Controller {
    fn read(backend: &Path, controller: &Value) -> Result<Self> {
        let pid = identity(controller)?;
        let executable = document::binding_shape(&controller["executable"], "原执行文件")?;
        let log = document::binding_shape(&controller["log"], "原终止日志")?;
        let exe = validate_external_existing_file(&executable.path)?;
        let transcript =
            validate_local_test_path(&log.path, backend, LocalTestPathKind::ExistingFile)?;
        if exe.file_name() != Some(std::ffi::OsStr::new("xtask.exe"))
            || transcript.extension() != Some(std::ffi::OsStr::new("log"))
        {
            return Err("中断复制需要原控制器与完整终止日志".into());
        }
        let files = Inputs::open([exe.clone(), transcript.clone()])?;
        if document::binding_shape(&common::binding(&exe)?, "控制器")? != executable
            || document::binding_shape(&common::binding(&transcript)?, "日志")? != log
        {
            return Err("原控制器或终止日志字节不同".into());
        }
        Ok(Self {
            pid,
            log: transcript,
            files,
        })
    }
    fn check(&self) -> Result<()> {
        self.files.check()?;
        if common::process_identity(self.pid)?.is_some() {
            return Err("无法确认原复制 PID 已不在线".into());
        }
        Ok(())
    }
}

fn terminal(log: &str, diagnostic: &Path) -> Result<()> {
    let path = diagnostic
        .to_str()
        .ok_or("诊断路径编码错误")?
        .replace('/', "\\");
    let tail = format!(
        "任务失败：对象条件创建未确认：needs_reconciliation；发送后核验失败；现场检查点；运行登记检查；未分类错误；条件创建返回；创建响应待核验；检查 {path}；禁止降级或自动重试；参考恢复后验也失败，保留现场；恢复失败后原登记或零进程状态复核也失败，保留现场"
    );
    if log.lines().last() != Some(tail.as_str()) || log.matches("任务失败：").count() != 1 {
        return Err("终止日志与唯一未决诊断或失败阶段不一致".into());
    }
    Ok(())
}

fn identity(controller: &Value) -> Result<u32> {
    document::exact(
        controller,
        &[
            "pid",
            "parent_pid",
            "created_at",
            "session",
            "exit_code",
            "executable",
            "log",
        ],
        "原控制器身份",
    )?;
    let pid = u32::try_from(document::integer(&controller["pid"], "进程")?)?;
    let parent = u32::try_from(document::integer(&controller["parent_pid"], "父进程")?)?;
    rfc3339_order_key(document::text(&controller["created_at"], "原创建时间")?)?;
    if pid <= 1
        || parent <= 1
        || parent == pid
        || controller["exit_code"] != 1
        || document::integer(&controller["session"], "原会话")? == 0
    {
        return Err("原控制器进程与终态无效".into());
    }
    Ok(pid)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn interrupted_publication_rechecks_originals_before_and_after_link() -> Result<()> {
        let backend = tempfile::tempdir_in(crate::workspace::root_dir())?;
        let root = backend.path().join(".local-tests");
        let directory = root.join("observation");
        let mut observation = json!({"observed":{}});
        for name in ["first", "last"] {
            let path = directory.join(name);
            std::fs::create_dir_all(&path)?;
            std::fs::write(path.join("proof.json"), b"{}")?;
            observation["observed"][name]["files_sha256"] = json!(document::hash(
                &tree::snapshot(backend.path(), &path, false)?
            )?);
        }
        let request = root.join("request.json");
        std::fs::write(&request, br#"{"controller":{}}"#)?;
        let input = document::read(&request, backend.path(), "测试观察请求")?;
        let output = root.join("report.json");
        let checks = std::cell::Cell::new(0);
        let result = finish(
            backend.path(),
            &input,
            &directory,
            &output,
            &observation,
            &|| {
                checks.set(checks.get() + 1);
                if checks.get() == 2 {
                    return Err("原锁重现".into());
                }
                Ok(())
            },
        );
        assert!(result.unwrap_err().to_string().contains("原锁重现"));
        assert!(!output.try_exists()?);
        let result = finish(
            backend.path(),
            &input,
            &directory,
            &output,
            &observation,
            &|| {
                if output.try_exists()? {
                    return Err("原件漂移".into());
                }
                Ok(())
            },
        );
        assert!(result.unwrap_err().to_string().contains("原件漂移"));
        assert!(output.is_file());
        Ok(())
    }
    #[test]
    fn terminal_binds_only_the_last_diagnostic() {
        let log = "任务失败：对象条件创建未确认：needs_reconciliation；发送后核验失败；现场检查点；运行登记检查；未分类错误；条件创建返回；创建响应待核验；检查 D:\\test\\a.json；禁止降级或自动重试；参考恢复后验也失败，保留现场；恢复失败后原登记或零进程状态复核也失败，保留现场\r\n";
        let path = Path::new("D:/test/a.json");
        assert!(terminal(log, path).is_ok());
        assert!(terminal(log, Path::new("D:/test/b.json")).is_err());
        assert!(terminal(&format!("{log}{log}"), path).is_err());
        assert!(terminal(&format!("{log}extra"), path).is_err());
    }
    #[test]
    fn controller_requires_failed_session_and_distinct_native_processes() -> Result<()> {
        let value = json!({"pid":12,"parent_pid":10,"session":22,"created_at":"2026-12-16T10:00:00+08:00","exit_code":1,"log":{},"executable":{}});
        assert_eq!(identity(&value)?, 12);
        for (key, replacement) in [
            ("exit_code", json!(0)),
            ("created_at", json!("unknown")),
            ("parent_pid", json!(12)),
            ("session", json!(0)),
            ("authoritative_exit", json!(true)),
        ] {
            let mut changed = value.clone();
            changed[key] = replacement;
            assert!(identity(&changed).is_err());
        }
        Ok(())
    }
}
