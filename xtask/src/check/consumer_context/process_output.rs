//! 受管外部进程的输出捕获与超时回收。

use std::{
    io::{Read, Seek, SeekFrom, Write},
    path::Path,
    process::{Command, Output, Stdio},
    thread,
    time::{Duration, Instant},
};

use crate::{
    Result,
    process::{ChildGroup, stop_child},
};

const PROCESS_ERROR: &str = "外部工具执行失败：请检查入口、参数及进程状态后重试。";
const OUTPUT_LIMIT: u64 = 8 * 1024 * 1024;

pub(crate) fn command(root: &Path, program: &Path, arguments: &[&str]) -> Command {
    let mut command = Command::new(program);
    command
        .args(arguments)
        .current_dir(root)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0800_0000);
    }
    command
}

pub(crate) fn output(
    root: &Path,
    mut command: Command,
    input: Option<&[u8]>,
    timeout: Duration,
) -> Result<Output> {
    if let Some(input) = input {
        let scratch = root.join(".local-tests");
        super::files::directory(&scratch)?;
        let mut file = tempfile::tempfile_in(scratch)?;
        file.write_all(input)?;
        file.seek(SeekFrom::Start(0))?;
        command.stdin(Stdio::from(file));
    }
    let mut child = ChildGroup::new()?.spawn(command)?;
    let stdout = reader(child.take_stdout_reader()?);
    let stderr = reader(child.take_stderr_reader()?);
    let deadline = Instant::now() + timeout;
    let status: Result<std::process::ExitStatus> = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Ok(status),
            Ok(None) if Instant::now() < deadline => thread::sleep(Duration::from_millis(10)),
            Ok(None) => {
                break Err("外部工具超时：已停止进程树，请核对入口和参数后重试。".into());
            }
            Err(_) => break Err(PROCESS_ERROR.into()),
        }
    };
    let cleanup = stop_child(&mut child);
    drop(child);
    let stdout = join_reader(stdout);
    let stderr = join_reader(stderr);
    cleanup?;
    Ok(Output {
        status: status?,
        stdout: stdout?,
        stderr: stderr?,
    })
}

fn reader(stream: Option<Box<dyn Read + Send>>) -> thread::JoinHandle<std::io::Result<Vec<u8>>> {
    thread::spawn(move || {
        let mut bytes = Vec::new();
        if let Some(stream) = stream {
            stream.take(OUTPUT_LIMIT + 1).read_to_end(&mut bytes)?;
        }
        Ok(bytes)
    })
}

fn join_reader(reader: thread::JoinHandle<std::io::Result<Vec<u8>>>) -> Result<Vec<u8>> {
    let bytes = reader
        .join()
        .map_err(|_| PROCESS_ERROR)?
        .map_err(|_| PROCESS_ERROR)?;
    if bytes.len() as u64 > OUTPUT_LIMIT {
        return Err("工具协议输出超限：请检查外部工具入口。".into());
    }
    Ok(bytes)
}
