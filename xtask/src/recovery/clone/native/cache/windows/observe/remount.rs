//! 仅在原卷卸载后复核仍持有原卷映像的监督器；不生成可供停止或替代通用身份的收据。
use super::{Registered, document, exact_arguments, facts, process, same_path};
use crate::{
    Result,
    process::windows_command_line::windows_argv,
    recovery::{
        clone::native::{lifecycle::identity, seed::source_registration::quiet::timing},
        source::evidence::{host_boot_proof, verify_host_boot_proof},
    },
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::path::Path;
use winsafe::{HPROCESS, co, guard::CloseHandleGuard, prelude::kernel_Hprocess};
use wmi::WMIConnection;

#[derive(Deserialize, PartialEq, Eq)]
#[serde(rename_all = "PascalCase", deny_unknown_fields)]
struct Event {
    logfile: String,
    record_number: u32,
    source_name: String,
    event_code: u16,
    insertion_strings: Vec<String>,
    time_generated: String,
}

impl Event {
    fn read(wmi: &WMIConnection, number: u32) -> Result<Self> {
        let rows: Vec<Self> = wmi
            .raw_query(format!(
                "SELECT Logfile,RecordNumber,SourceName,EventCode,InsertionStrings,TimeGenerated \
             FROM Win32_NTLogEvent WHERE Logfile='System' AND RecordNumber={number} \
             AND SourceName='Microsoft-Windows-Ntfs' AND EventCode=98"
            ))
            .map_err(|_| "Windows Redis 卷事件查询失败")?;
        let [event]: [Self; 1] = rows.try_into().map_err(|_| "Windows Redis 卷事件不唯一")?;
        if event.record_number != number
            || event.logfile != "System"
            || event.source_name != "Microsoft-Windows-Ntfs"
            || event.event_code != 98
        {
            return Err("Windows Redis 卷事件与原登记不同".into());
        }
        Ok(event)
    }

    fn volume(&self, drive: &str) -> Result<&str> {
        let [letter, volume, status] = self.insertion_strings.as_slice() else {
            return Err("Windows Redis 卷事件字段不完整".into());
        };
        if letter != drive
            || status != "0"
            || !volume
                .strip_prefix(r"\Device\HarddiskVolume")
                .is_some_and(|id| {
                    !id.is_empty() && !id.starts_with('0') && id.bytes().all(|b| b.is_ascii_digit())
                })
        {
            return Err("Windows Redis 卷事件的盘符、原生卷或状态无效".into());
        }
        Ok(volume)
    }
}

fn number(value: &Value) -> Result<u32> {
    value
        .as_u64()
        .and_then(|n| u32::try_from(n).ok())
        .filter(|n| *n != 0)
        .ok_or_else(|| "Windows Redis 事件号或进程号无效".into())
}

fn started(value: &Value) -> Result<u64> {
    Ok(document::text(&value["started"], "Windows Redis 创建刻度")?.parse()?)
}

fn verify_mount(
    events: &[Event; 2],
    executable: &str,
    native: &str,
    created: u64,
    boot: u64,
    observed: u64,
) -> Result<[u64; 2]> {
    let [first, last] = events;
    let (drive, path) = executable
        .split_at_checked(2)
        .ok_or("Windows Redis 监督器缺少原盘符")?;
    if !matches!(drive.as_bytes(), [b'A'..=b'Z', b':'])
        || !path.starts_with('\\')
        || path.contains([':', '/'])
        || path[1..]
            .split('\\')
            .any(|part| matches!(part, "" | "." | "..") || part.ends_with([' ', '.']))
    {
        return Err("Windows Redis 监督器必须使用原始绝对盘符路径".into());
    }
    let original = first.volume(drive)?;
    let replacement = last.volume(drive)?;
    if original == replacement || native.strip_prefix(original) != Some(path) {
        return Err("Windows Redis 监督器原生映像与原卷及登记路径不一致".into());
    }
    let before = timing::filetime(&first.time_generated)?;
    let after = timing::filetime(&last.time_generated)?;
    if first.record_number >= last.record_number
        || boot >= before
        || before >= created
        || created >= after
        || after > observed
    {
        return Err("Windows Redis 卷事件未在当前启动期间严格覆盖监督器创建时间".into());
    }
    Ok([before, after])
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase", deny_unknown_fields)]
struct ProcessRow {
    process_id: u32,
    parent_process_id: u32,
    creation_date: String,
    command_line: String,
}

impl ProcessRow {
    fn check(&self, expected: &Value, parent: &Value, args: &[&str]) -> Result<()> {
        let argv =
            windows_argv(&self.command_line).map_err(|_| "Windows Redis 完整命令行解析失败")?;
        let path = document::text(&expected["executable"], "Windows Redis 登记映像")?;
        let creation = started(expected)?;
        if number(&expected["pid"])? != self.process_id
            || number(&parent["pid"])? != self.parent_process_id
            || self.process_id == self.parent_process_id
            || started(parent)? > creation
            || timing::filetime(&self.creation_date)? != creation - creation % 10
            || !argv.first().is_some_and(|exe| same_path(exe, path))
            || !argv
                .iter()
                .skip(1)
                .map(String::as_str)
                .eq(args.iter().copied())
        {
            return Err("Windows Redis 进程创建身份、父进程或完整参数不一致".into());
        }
        Ok(())
    }
}

struct Live {
    handle: CloseHandleGuard<HPROCESS>,
    pid: u32,
    expected: Value,
}

impl Live {
    fn open(expected: &Value) -> Result<Self> {
        let pid = number(&expected["pid"])?;
        let handle = HPROCESS::OpenProcess(
            co::PROCESS::QUERY_LIMITED_INFORMATION | co::PROCESS::SYNCHRONIZE,
            false,
            pid,
        )
        .map_err(|_| "Windows Redis 原进程句柄不可用")?;
        Ok(Self {
            handle,
            pid,
            expected: expected.clone(),
        })
    }

    fn alive(&self) -> Result<()> {
        if self.handle.WaitForSingleObject(Some(0))? != co::WAIT::TIMEOUT
            || identity::windows_lifetime(&self.handle, self.pid)?.0 != started(&self.expected)?
        {
            return Err("Windows Redis 登记进程已退出或创建刻度不符".into());
        }
        Ok(())
    }

    fn check_command(&self, wmi: &WMIConnection, parent: &Value, args: &[&str]) -> Result<()> {
        let pid = self.pid;
        let rows: Vec<ProcessRow> = wmi.raw_query(format!(
            "SELECT ProcessId,ParentProcessId,CreationDate,CommandLine FROM Win32_Process WHERE ProcessId={pid}"
        )).map_err(|_| "Windows Redis 进程信息查询失败")?;
        let [row] = rows.as_slice() else {
            return Err("Windows Redis 原进程信息不唯一".into());
        };
        row.check(&self.expected, parent, args)
    }
}

struct Window {
    supervisor: Live,
    product: Live,
    events: [Event; 2],
    boot: Value,
    wmi: WMIConnection,
}

// 与事故观察相同，允许内核当前时间和启动计数之间最多一分钟的取样漂移。
fn same_boot(initial: &Value, current: &Value) -> Result<u64> {
    let first = verify_host_boot_proof(initial)?;
    let last = verify_host_boot_proof(current)?;
    let uptime = |proof: &Value| {
        proof["uptime_ticks"]
            .as_u64()
            .ok_or("Windows Redis 启动证明缺少运行刻度")
    };
    if first.abs_diff(last) > super::incident::BOOT_DRIFT_TICKS
        || uptime(current)? < uptime(initial)?
    {
        return Err("Windows Redis 观察期间主机启动刻度变化".into());
    }
    Ok(last)
}

impl Window {
    fn open(registered: &Registered, before: u32, after: u32) -> Result<Self> {
        if registered.exited {
            return Err("Windows Redis 已有原退出收据".into());
        }
        let supervisor = Live::open(&registered.runtime["supervisor"])?;
        let product = Live::open(&registered.runtime["process"])?;
        supervisor.alive()?;
        product.alive()?;
        let wmi = WMIConnection::new().map_err(|_| "Windows Redis 本机 WMI 连接失败")?;
        let boot = host_boot_proof()?;
        let events = [Event::read(&wmi, before)?, Event::read(&wmi, after)?];
        Ok(Self {
            supervisor,
            product,
            events,
            boot,
            wmi,
        })
    }

    fn recheck_events(&self) -> Result<()> {
        for expected in &self.events {
            if Event::read(&self.wmi, expected.record_number)? != *expected {
                return Err("Windows Redis 原卷事件在观察窗口内变化".into());
            }
        }
        Ok(())
    }

    fn sample(&self, registered: &Registered) -> Result<[u64; 2]> {
        registered.check_terminal()?;
        self.supervisor.alive()?;
        self.product.alive()?;
        let launch = &registered.launch;
        let executable = document::text(
            &self.supervisor.expected["executable"],
            "Windows Redis 监督器路径",
        )?;
        if !same_path(
            document::text(&launch.owner["executable"], "Windows Redis 启动器路径")?,
            executable,
        ) || !matches!(
            self.supervisor
                .handle
                .QueryFullProcessImageName(co::PROCESS_NAME::WIN32),
            Err(co::ERROR::NOT_READY)
        ) {
            return Err("仅允许原 Windows Redis 监督器的 Win32 映像返回设备未就绪".into());
        }
        let native = self
            .supervisor
            .handle
            .QueryFullProcessImageName(co::PROCESS_NAME::NATIVE)
            .map_err(|_| "Windows Redis 监督器原生映像查询失败")?;
        let proof = host_boot_proof()?;
        let boot = same_boot(&self.boot, &proof)?;
        let observed = proof["observed_ticks"]
            .as_u64()
            .ok_or("Windows Redis 主机时钟不可用")?;
        if started(&launch.owner)? <= boot || started(&self.product.expected)? > observed {
            return Err("Windows Redis 原启动链不属于本次主机运行窗口".into());
        }
        let times = verify_mount(
            &self.events,
            executable,
            &native,
            started(&self.supervisor.expected)?,
            boot,
            observed,
        )?;
        self.supervisor
            .check_command(&self.wmi, &launch.owner, &launch.arguments()?)?;
        self.product
            .check_command(&self.wmi, &self.supervisor.expected, &["redis.conf"])?;
        let product = &self.product.expected;
        if identity::windows_snapshot(&self.product.handle, self.product.pid)? != *product {
            return Err("Windows Redis 原产品进程映像或身份变化".into());
        }
        super::common::bound_file(
            &launch.backend,
            &launch.request["configuration"],
            "原 Redis 配置",
        )?;
        let tool = document::text(&launch.request["tool"]["path"], "Windows Redis 产品映像")?;
        exact_arguments(product, tool, &["redis.conf"])
            .map_err(|_| "Windows Redis 产品参数核验失败")?;
        let port = u16::try_from(
            launch.request["port"]
                .as_u64()
                .ok_or("Windows Redis 端口无效")?,
        )?;
        if !process::loopback_listener(product, port).map_err(|_| "Windows Redis 原监听核验失败")?
        {
            return Err("Windows Redis 登记进程未监听原回环端口".into());
        }
        self.supervisor.alive()?;
        self.product.alive()?;
        Ok(times)
    }

    fn authenticate(&self, registered: &Registered, full: bool) -> Result<[u64; 2]> {
        let request = &registered.launch.request;
        let runtime = &registered.runtime;
        let initial = self.sample(registered)?;
        let facts =
            facts::bounded_windows(&registered.launch.backend, request, &runtime["process"])
                .map_err(|_| "Windows Redis 原认证观察失败")?;
        if full {
            self.recheck_events()?;
        }
        if self.sample(registered)? != initial {
            return Err("Windows Redis 原卷事件时间变化".into());
        }
        facts::check(
            request,
            &runtime["process"],
            &facts,
            &runtime["redis"]["run_id"],
        )?;
        if facts != runtime["facts"] {
            return Err("Windows Redis 认证结果与原登记不同".into());
        }
        Ok(initial)
    }
}

/// 在同一线程持有两端进程和只读登记句柄。首尾读取完整卷事件，中间仅复用静态事件。
pub(in crate::recovery) struct RemountWindow {
    registered: Registered,
    window: Window,
}

impl RemountWindow {
    pub(in crate::recovery) fn open(
        backend: &Path,
        request: &Value,
        runtime: &Value,
        events: &Value,
        expected: &Value,
    ) -> Result<Self> {
        let (window, observed) = Self::begin(backend, request, runtime, events)?;
        require_original(&observed, expected)?;
        Ok(window)
    }

    fn begin(
        backend: &Path,
        request: &Value,
        runtime: &Value,
        events: &Value,
    ) -> Result<(Self, Value)> {
        document::exact(events, &["before", "after"], "Windows Redis 卷事件")?;
        let before = number(&events["before"])?;
        let after = number(&events["after"])?;
        if before >= after {
            return Err("Windows Redis 卷事件号必须严格递增".into());
        }
        let registered = Registered::open(backend, Some(request), runtime)?;
        let result = (|| -> Result<_> {
            let window = Window::open(&registered, before, after)?;
            let [before_ticks, after_ticks] = window.authenticate(&registered, true)?;
            let report = json!({"before":before, "after":after,"before_ticks":before_ticks,"after_ticks":after_ticks});
            Ok((window, report))
        })();
        let (window, report) = registered.finish(result)?;
        Ok((Self { registered, window }, report))
    }

    pub(in crate::recovery) fn check(&self) -> Result<()> {
        self.window.authenticate(&self.registered, false)?;
        Ok(())
    }

    pub(in crate::recovery) fn finish(&self) -> Result<()> {
        self.registered.finish((|| {
            self.registered.check_evidence()?;
            self.window.recheck_events()?;
            self.window.authenticate(&self.registered, true)?;
            Ok(())
        })())
    }
}

/// 仅核对封存的卷事件，不把已退出的旧映像当作当前在线身份。
pub(in crate::recovery) fn historical_events(runtime: &Value, events: &Value) -> Result<Value> {
    document::exact(events, &["before", "after"], "原卷事件")?;
    let before = number(&events["before"])?;
    let after = number(&events["after"])?;
    let wmi = WMIConnection::new().map_err(|_| "无法打开卷事件查询")?;
    let first = Event::read(&wmi, before)?;
    let last = Event::read(&wmi, after)?;
    let exe = document::text(&runtime["supervisor"]["executable"], "原监督映像")?;
    let drive = exe.get(..2).ok_or("原监督映像缺少盘符")?;
    let proof = host_boot_proof()?;
    let boot = verify_host_boot_proof(&proof)?;
    let before_ticks = timing::filetime(&first.time_generated)?;
    let after_ticks = timing::filetime(&last.time_generated)?;
    let created = started(&runtime["supervisor"])?;
    if before >= after
        || first.volume(drive)? == last.volume(drive)?
        || boot >= before_ticks
        || before_ticks >= created
        || created >= after_ticks
        || after_ticks > proof["observed_ticks"].as_u64().ok_or("当前启动时钟缺失")?
    {
        return Err("封存的原 Redis 卷事件与创建刻度不符".into());
    }
    Ok(json!({"before":before,"after":after,"before_ticks":before_ticks,"after_ticks":after_ticks}))
}

/// 首尾核对全部原件，窗口内仍逐次认证当前代次并复核端口归属。
pub(in crate::recovery) struct SuccessorWindow(Registered);

impl SuccessorWindow {
    pub(in crate::recovery) fn open(backend: &Path, evidence: &Value) -> Result<Self> {
        let request = super::common::read_bound(backend, &evidence["request"], "后继请求")?;
        let runtime = super::common::read_bound(backend, &evidence["runtime"], "后继运行")?;
        if evidence["redis"] != runtime["redis"] {
            return Err("后继运行身份不一致".into());
        }
        let value = Self(Registered::open(backend, Some(&request), &runtime)?);
        value.0.check_terminal()?;
        value.0.observe_running()?;
        value.check()?;
        Ok(value)
    }
    pub(in crate::recovery) fn check(&self) -> Result<()> {
        self.0.check_terminal()?;
        self.0.observe_with_arguments(true)?;
        Ok(())
    }
    pub(in crate::recovery) fn finish(&self) -> Result<()> {
        self.0.finish(self.0.check_evidence().and_then(|()| {
            self.0.check_terminal()?;
            self.0.observe_running().map(|_| ())
        }))
    }
}

fn require_original(observed: &Value, expected: &Value) -> Result<()> {
    if observed != expected {
        return Err("Windows Redis 原卷事件号或时间与事故登记不同".into());
    }
    Ok(())
}

pub(in crate::recovery) fn observe(
    backend: &Path,
    request: &Value,
    runtime: &Value,
    events: &Value,
) -> Result<Value> {
    let (_, report) = RemountWindow::begin(backend, request, runtime, events)?;
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn event(number: u32, volume: &str, second: u8) -> Event {
        Event {
            logfile: "System".into(),
            record_number: number,
            source_name: "Microsoft-Windows-Ntfs".into(),
            event_code: 98,
            insertion_strings: vec!["E:".into(), volume.into(), "0".into()],
            time_generated: format!("202612140000{second:02}.123456+000"),
        }
    }

    #[test]
    fn remount_window_binds_all_four_event_fields_and_rejects_boot_rollback() -> Result<()> {
        let expected = json!({"before":7,"after":9,"before_ticks":100,"after_ticks":200});
        require_original(&expected, &expected)?;
        for field in ["before", "after", "before_ticks", "after_ticks", "extra"] {
            let mut changed = expected.clone();
            changed[field] = json!(42);
            assert!(require_original(&expected, &changed).is_err());
        }
        let proof = |boot: u64, uptime: u64, time: &str| {
            json!({
                "format_version":1,"kind":"host-boot-proof","source":"GetTickCount64",
                "margin_seconds":300,"observed_ticks":boot+uptime,"uptime_ticks":uptime,
                "boot_ticks":boot,"boot_time":time
            })
        };
        let initial = 130_000_000_000_000_019_u64 - 36_000_000_000;
        let time = "2012-12-14T22:06:40.000001+00:00";
        let first = proof(initial, 100_000, time);
        assert_eq!(same_boot(&first, &proof(initial, 200_000, time))?, initial);
        assert!(same_boot(&first, &proof(initial, 90_000, time)).is_err());
        let shifted = proof(
            initial + 610_000_000,
            200_000,
            "2012-12-14T22:07:41.000001+00:00",
        );
        assert!(verify_host_boot_proof(&shifted).is_ok());
        assert!(same_boot(&first, &shifted).is_err());
        Ok(())
    }

    #[test]
    fn remount_needs_original_native_volume_and_ordered_boot_window() -> Result<()> {
        let original = r"\Device\HarddiskVolume5";
        let next = r"\Device\HarddiskVolume51";
        let mut events = [event(7, original, 1), event(9, next, 3)];
        let started = timing::filetime("20261214000002.123456+000")?;
        let first = started - 10_000_000;
        let last = started + 10_000_000;
        let exe = r"E:\test\app.exe";
        let native = r"\Device\HarddiskVolume5\test\app.exe";
        let check = |pair: &[Event; 2], path: &str, image: &str, boot, created, now| {
            verify_mount(pair, path, image, created, boot, now)
        };
        assert_eq!(
            check(&events, exe, native, first - 1, started, last)?,
            [first, last]
        );
        for (boot, created, now) in [
            (first, started, last),
            (0, first, last),
            (0, last, last),
            (0, started, last - 1),
        ] {
            assert!(check(&events, exe, native, boot, created, now).is_err());
        }
        for path in [
            r"D:\test\app.exe",
            r"\\?\E:\test\app.exe",
            r"E:\test\..\app.exe",
        ] {
            assert!(check(&events, path, native, 0, started, last).is_err());
        }
        for image in [
            r"\Device\HarddiskVolume51\test\app.exe",
            r"\??\E:\test\app.exe",
            r"\Device\HarddiskVolume5\test\other.exe",
        ] {
            assert!(check(&events, exe, image, 0, started, last).is_err());
        }
        for invalid in [
            event(7, next, 3),
            event(9, original, 3),
            event(9, r"\Device\HarddiskVolume05", 3),
        ] {
            events[1] = invalid;
            assert!(check(&events, exe, native, 0, started, last).is_err());
        }
        events[1] = event(9, next, 3);
        events[1].insertion_strings.push("0".into());
        assert!(check(&events, exe, native, 0, started, last).is_err());
        Ok(())
    }

    #[test]
    fn remount_process_requires_launcher_pid_exact_arguments_and_microsecond_bucket() -> Result<()>
    {
        let mut row = ProcessRow {
            process_id: 6,
            parent_process_id: 5,
            creation_date: "20261214000002.123456+000".into(),
            command_line: r#""E:\test folder\app.exe" "redis.conf""#.into(),
        };
        let ticks = timing::filetime(&row.creation_date)?;
        let mut expected =
            json!({"pid":6,"executable":r"E:\test folder\app.exe","started":(ticks+9).to_string()});
        let owner = json!({"pid":5,"started":(ticks-1).to_string()});
        row.check(&expected, &owner, &["redis.conf"])?;
        row.parent_process_id = 4;
        assert!(row.check(&expected, &owner, &["redis.conf"]).is_err());
        row.parent_process_id = 5;
        assert!(row.check(&expected, &owner, &["other"]).is_err());
        row.command_line.push_str(" extra");
        assert!(row.check(&expected, &owner, &["redis.conf"]).is_err());
        expected["started"] = json!((ticks + 10).to_string());
        assert!(
            row.check(&expected, &owner, &["redis.conf", "extra"])
                .is_err()
        );
        Ok(())
    }
}
