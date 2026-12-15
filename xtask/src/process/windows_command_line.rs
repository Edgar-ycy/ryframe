use crate::Result;

#[cfg(windows)]
#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct ArgumentRow {
    #[serde(rename = "ProcessId")]
    pid: u32,
    #[serde(rename = "CommandLine")]
    command: Option<String>,
}

#[cfg(windows)]
pub(crate) fn arguments(pid: u32) -> Result<Vec<String>> {
    observe_arguments(pid)?.ok_or_else(|| "进程参数不可读，不能用空参数放行".into())
}

#[cfg(windows)]
pub(crate) fn paired_arguments(pids: [u32; 2]) -> Result<[Vec<String>; 2]> {
    paired_arguments_with(pids, |query| {
        connect()?.raw_query(query).map_err(|_| QUERY_ERROR.into())
    })
}

#[cfg(windows)]
fn paired_arguments_with(
    [first, second]: [u32; 2],
    query: impl FnOnce(String) -> Result<Vec<ArgumentRow>>,
) -> Result<[Vec<String>; 2]> {
    if first < 2 || second < 2 || first == second {
        return Err("进程参数联合观察必须指定两个不同的有效 PID".into());
    }
    let rows = query(format!("{} OR ProcessId={second}", argument_query(first)))?;
    let (left, right) = rows.into_iter().partition(|row| row.pid == first);
    let decode = |pid, rows| -> Result<Vec<String>> {
        checked_arguments(pid, rows)?
            .filter(|args| args.first().is_some_and(|program| !program.is_empty()))
            .ok_or_else(|| "进程参数不可读，不能用空参数放行".into())
    };
    Ok([decode(first, left)?, decode(second, right)?])
}

#[cfg(windows)]
fn observe_arguments(pid: u32) -> Result<Option<Vec<String>>> {
    let rows = connect()?
        .raw_query(argument_query(pid))
        .map_err(|_| QUERY_ERROR)?;
    checked_arguments(pid, rows)
}

#[cfg(windows)]
pub(super) fn arguments_before(
    pid: u32,
    deadline: std::time::Instant,
) -> Result<Option<Vec<String>>> {
    use std::{sync::mpsc, thread, time::Instant};

    const TIMEOUT: &str = "取消测量读取编译进程参数超时";
    if Instant::now() >= deadline {
        return Err(TIMEOUT.into());
    }
    let (sender, receiver) = mpsc::sync_channel(1);
    // 同步 CIM 调用可能阻塞；观察超时后不等待线程退出，调用方可以立即回收 Job。
    drop(thread::Builder::new().spawn(move || {
        let result = observe_arguments(pid).map_err(|error| error.to_string());
        let _ = sender.send(result);
    })?);

    let result = receiver.recv_timeout(deadline.saturating_duration_since(Instant::now()));
    if Instant::now() >= deadline {
        return Err(TIMEOUT.into());
    }
    match result {
        Ok(result) => result.map_err(Into::into),
        Err(mpsc::RecvTimeoutError::Timeout) => Err(TIMEOUT.into()),
        Err(mpsc::RecvTimeoutError::Disconnected) => Err("编译进程参数观察线程未返回结果".into()),
    }
}

#[cfg(windows)]
const QUERY_ERROR: &str = "进程参数 CIM 查询失败；检查本机读取权限，保留现场";

#[cfg(windows)]
fn connect() -> Result<wmi::WMIConnection> {
    wmi::WMIConnection::new()
        .map_err(|_| "进程参数 CIM 连接失败；检查本机读取权限，不能推断进程已退出".into())
}

#[cfg(windows)]
fn argument_query(pid: u32) -> String {
    format!("SELECT ProcessId,CommandLine FROM Win32_Process WHERE ProcessId={pid}")
}

#[cfg(windows)]
fn checked_arguments(pid: u32, rows: Vec<ArgumentRow>) -> Result<Option<Vec<String>>> {
    let [row] = rows.as_slice() else {
        return Err("进程参数观察未返回唯一登记 PID".into());
    };
    if row.pid != pid {
        return Err("进程参数观察未返回唯一登记 PID".into());
    }
    row.command.as_deref().map(windows_argv).transpose()
}

pub(crate) fn windows_argv(line: &str) -> Result<Vec<String>> {
    if line.is_empty() || line.contains('\0') {
        return Err("Windows 进程参数为空或包含 NUL".into());
    }
    let mut input = line.chars().peekable();
    let mut result = Vec::new();
    if line.starts_with([' ', '\t']) {
        result.push(String::new());
    }
    while input.peek().is_some() {
        while input.peek().is_some_and(|ch| matches!(ch, ' ' | '\t')) {
            input.next();
        }
        if input.peek().is_none() {
            break;
        }
        let mut argument = String::new();
        let mut quoted = false;
        while let Some(&ch) = input.peek() {
            if !quoted && matches!(ch, ' ' | '\t') {
                break;
            }
            let mut slashes = 0;
            while input.peek() == Some(&'\\') {
                slashes += 1;
                input.next();
            }
            if input.peek() == Some(&'"') {
                argument.extend(std::iter::repeat_n('\\', slashes / 2));
                input.next();
                if slashes % 2 == 1 {
                    argument.push('"');
                } else if quoted && input.peek() == Some(&'"') {
                    argument.push('"');
                    input.next();
                } else {
                    quoted = !quoted;
                }
            } else {
                argument.extend(std::iter::repeat_n('\\', slashes));
                if let Some(&next) = input.peek() {
                    if !quoted && matches!(next, ' ' | '\t') {
                        break;
                    }
                    argument.push(next);
                    input.next();
                }
            }
        }
        result.push(argument);
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    #[cfg(windows)]
    #[test]
    fn paired_arguments_use_one_query_and_restore_the_registered_order() {
        use super::{ArgumentRow, paired_arguments_with};

        let actual = paired_arguments_with([37, 12], |query| {
            assert_eq!(
                query,
                "SELECT ProcessId,CommandLine FROM Win32_Process WHERE ProcessId=37 OR ProcessId=12"
            );
            Ok(vec![
                ArgumentRow {
                    pid: 12,
                    command: Some("redis.exe redis.conf".into()),
                },
                ArgumentRow {
                    pid: 37,
                    command: Some(r#""D:\中文 目录\tool.exe" supervise """#.into()),
                },
            ])
        })
        .unwrap();
        assert_eq!(actual[0], [r"D:\中文 目录\tool.exe", "supervise", ""]);
        assert_eq!(actual[1], ["redis.exe", "redis.conf"]);
    }

    #[cfg(windows)]
    #[test]
    fn paired_arguments_reject_invalid_or_ambiguous_rows_without_disclosing_commands() {
        use super::{ArgumentRow, paired_arguments_with};

        for pids in [[0, 12], [37, 1], [12, 12]] {
            assert!(paired_arguments_with(pids, |_| panic!("无效 PID 不得查询")).is_err());
        }
        let row = |pid| ArgumentRow {
            pid,
            command: Some("tool.exe private-argument".into()),
        };
        for rows in [
            vec![],
            vec![row(37)],
            vec![row(12), row(12)],
            vec![row(37), row(37), row(12)],
            vec![row(37), row(12), row(48)],
            vec![row(37), row(48)],
            vec![row(48), row(12)],
            vec![
                row(37),
                ArgumentRow {
                    pid: 12,
                    command: None,
                },
            ],
            vec![
                ArgumentRow {
                    pid: 37,
                    command: Some(String::new()),
                },
                row(12),
            ],
            vec![
                row(37),
                ArgumentRow {
                    pid: 12,
                    command: Some("private-argument\0".into()),
                },
            ],
        ] {
            let error = paired_arguments_with([37, 12], |_| Ok(rows)).unwrap_err();
            assert!(!error.to_string().contains("private-argument"));
        }
    }

    #[cfg(windows)]
    #[test]
    fn paired_arguments_match_two_live_independent_observations() -> crate::Result<()> {
        use std::process::{Command, Stdio};
        let mut child = Command::new("git")
            .args(["hash-object", "--stdin"])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()?;
        let observed = (|| -> crate::Result<()> {
            let ids = [std::process::id(), child.id()];
            let clock = std::time::Instant::now();
            let expected = [super::arguments(ids[0])?, super::arguments(ids[1])?];
            let separate = clock.elapsed();
            let clock = std::time::Instant::now();
            let paired = super::paired_arguments(ids)?;
            eprintln!(
                "separate_ms={} paired_ms={}",
                separate.as_millis(),
                clock.elapsed().as_millis()
            );
            if expected != paired {
                return Err("联合观察进程参数与单独观察不符".into());
            }
            Ok(())
        })();
        drop(child.stdin.take());
        if !child.wait()?.success() {
            return Err("进程参数观察夹具未正常退出".into());
        }
        observed
    }

    #[test]
    fn windows_arguments_keep_empty_unicode_space_quotes_and_backslashes() {
        use super::windows_argv;

        for (raw, expected) in [
            (
                r#""D:\中文 空格\rustfs.exe" server "D:\data dir\\""#,
                vec![r"D:\中文 空格\rustfs.exe", "server", "D:\\data dir\\"],
            ),
            (r#"tool "" "a b" a\"b"#, vec!["tool", "", "a b", "a\"b"]),
            ("tool\tserver", vec!["tool", "server"]),
            (" tool", vec!["", "tool"]),
            (r#"tool "a""b""#, vec!["tool", "a\"b"]),
        ] {
            assert_eq!(windows_argv(raw).unwrap(), expected, "{raw}");
        }
        assert!(windows_argv("").is_err());
        assert!(windows_argv("tool\0server").is_err());
    }
}
