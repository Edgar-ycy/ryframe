//! 仅接受本轮已封口的 P16 RustFS 成员表中两个已由系统进程复用的 Git PID。
//! 不从空行推断退出，不对复用者做任何操作。其余成员仍走原先的句柄检查。
use super::{
    Case, MEASUREMENT, authority, current_process, exits, identity, reboot_process_exited,
};
use crate::Result;
use serde::Deserialize;
use serde_json::Value;
use std::{collections::BTreeMap, path::Path};
use winsafe::{HPROCESS, co, prelude::kernel_Hprocess};

pub(super) const STOPPED: &str = "0f98e753fdb2c80913f4e45487d1570e41746974eb0985f81bce1a248917f0ae";
const SLOTS: [(u32, u64, u64); 2] = [
    (2128, 134418929189166649, 134420611005430389),
    (4888, 134418929146020087, 134420611018206950),
];

#[derive(Deserialize, Clone)]
#[serde(rename_all = "PascalCase")]
struct Row {
    name: String,
    #[serde(rename = "IDProcess")]
    pid: u32,
    elapsed_time: u64,
    #[serde(rename = "Timestamp_Sys100NS")]
    observed: u64,
    #[serde(rename = "Frequency_Sys100NS")]
    frequency: u64,
    working_set: u64,
    private_bytes: u64,
    virtual_bytes: u64,
    thread_count: u32,
    handle_count: u32,
}

impl Row {
    fn counters(&self) -> [u64; 5] {
        [
            self.working_set,
            self.private_bytes,
            self.virtual_bytes,
            u64::from(self.thread_count),
            u64::from(self.handle_count),
        ]
    }
}

fn table(rows: Vec<Row>, anchor: (u32, u64)) -> Result<BTreeMap<u32, u64>> {
    let mut total = None;
    let mut idle = false;
    let mut sums = [0_u64; 5];
    let mut processes = BTreeMap::new();
    for row in rows {
        if row.name == "_Total" {
            if row.pid != 0 || total.replace(row.counters()).is_some() {
                return Err("原始进程快照总计行重复或身份异常".into());
            }
            continue;
        }
        if row.pid == 0 {
            if row.name != "Idle" || idle {
                return Err("原始进程快照空闲进程不唯一".into());
            }
            idle = true;
        } else if row.name.is_empty()
            || row.elapsed_time == 0
            || row.elapsed_time > row.observed
            || row.frequency != 10_000_000
            || processes.insert(row.pid, row.elapsed_time).is_some()
        {
            return Err("原始进程快照的 PID 或精确创建刻度无效".into());
        }
        for (sum, value) in sums.iter_mut().zip(row.counters()) {
            *sum = sum.checked_add(value).ok_or("原始进程快照计数溢出")?;
        }
    }
    if !idle || total != Some(sums) || processes.get(&anchor.0) != Some(&anchor.1) {
        return Err("原始进程快照不完整、总计或当前进程句柄创建时间不一致".into());
    }
    Ok(processes)
}

fn capture() -> Result<BTreeMap<u32, u64>> {
    let pid = std::process::id();
    let handle = HPROCESS::OpenProcess(co::PROCESS::QUERY_LIMITED_INFORMATION, false, pid)?;
    let (created, exited) = identity::windows_lifetime(&handle, pid)?;
    let rows=wmi::WMIConnection::new()
        .map_err(|_|"无法连接本机原始进程计数器")?
        .raw_query("SELECT Name,IDProcess,ElapsedTime,Timestamp_Sys100NS,Frequency_Sys100NS,WorkingSet,PrivateBytes,VirtualBytes,ThreadCount,HandleCount FROM Win32_PerfRawData_PerfProc_Process")
        .map_err(|_|"完整读取原始进程计数器失败")?;
    if exited != 0 || created == 0 || identity::windows_lifetime(&handle, pid)? != (created, 0) {
        return Err("核验控制器句柄在快照期间变化".into());
    }
    table(rows, (pid, created))
}

fn assigned(case: &Case, item: &Value, boot: u64) -> Result<Option<(u32, u64)>> {
    if case.scope != MEASUREMENT.scope
        || case.inventory != MEASUREMENT.inventory
        || case.stopped != Some(285)
    {
        return Ok(None);
    }
    for (pid, previous, current) in SLOTS {
        if item["pid"] == pid
            && item["started"].as_str() == Some(previous.to_string().as_str())
            && item["executable"]
                .as_str()
                .and_then(|path| Path::new(path).file_name())
                .is_some_and(|name| name == "git.exe")
        {
            if !reboot_process_exited(item, boot)? || current <= previous || current < boot {
                return Err("受限成员的原记录或复用时刻未跨过本次重启".into());
            }
            return Ok(Some((pid, current)));
        }
    }
    Ok(None)
}

fn denied(pid: u32) -> Result<bool> {
    match HPROCESS::OpenProcess(
        co::PROCESS::QUERY_LIMITED_INFORMATION | co::PROCESS::SYNCHRONIZE,
        false,
        pid,
    ) {
        Ok(_) | Err(co::ERROR::INVALID_PARAMETER) => Ok(false),
        Err(co::ERROR::ACCESS_DENIED) => Ok(true),
        Err(error) => Err(format!("核对历史 Git 成员 {pid} 失败：{error}").into()),
    }
}

fn observe(
    required: &BTreeMap<u32, u64>,
    read: impl FnOnce() -> Result<BTreeMap<u32, u64>>,
) -> Result<()> {
    if required.is_empty() {
        return Ok(());
    }
    let sample = read()?;
    for (pid, created) in required {
        if sample.get(pid) != Some(created) {
            return Err(format!("未能从完整快照中确认历史 Git 成员 {pid} 的已核实复用身份").into());
        }
    }
    Ok(())
}

pub(super) fn verify(
    case: &Case,
    recorded: &[Value],
    addresses: &[String; 3],
    boot: u64,
) -> Result<()> {
    let mut required = BTreeMap::new();
    let mut normal = Vec::new();
    for item in recorded {
        if let Some((pid, created)) = assigned(case, item, boot)?
            && denied(pid)?
        {
            if required.insert(pid, created).is_some() {
                return Err("独立快照绑定的原成员重复".into());
            }
        } else {
            normal.push(item.clone());
        }
    }
    observe(&required, capture)?;
    let checked = exits(
        &normal,
        addresses,
        boot,
        current_process,
        authority::require_closed,
    );
    let after = observe(&required, capture);
    super::finish(checked, after)?;
    for pid in required.keys() {
        if !denied(*pid)? {
            return Err("快照前后受限成员的句柄状态发生变化".into());
        }
    }
    Ok(())
}

#[cfg(test)]
#[path = "../../../../../tests/unit/recovery/fixture_control/successor/reboot_snapshot.rs"]
mod tests;
