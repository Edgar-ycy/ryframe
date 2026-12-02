//! 仅观察已登记 h 第97代的重启中断；不生成正常退出证明，也不取得或释放锁。
use super::{
    INTENT_SHA, MODE, PROCESS_SHA, parse_time, receipt_identity, require_absent, same_digest,
};
use crate::{
    Result,
    local_test_path::{LocalTestPathKind, validate_absolute_path},
    recovery::{
        clone::native::{json as document, resources::common},
        inputs::source_runtime::RETRY_DIRECTORY,
        source::evidence::{host_boot_proof, reboot_process_exited, verify_host_boot_proof},
    },
};
use serde_json::{Value, json};
use std::{
    collections::BTreeSet,
    fs,
    path::{Path, PathBuf},
};

const RUN: &str = "D:/project/rustProject/ryframe/.local-tests/worker-source-20261101/backend/.local-tests/c-wkc61101/wkc61111h-p2-r1-continuous-20261111-r1/clone-run";
const OBSERVER: &str = "D:/project/rustProject/ryframe/ryframe/.local-tests/20261129-h-source-verify-before-retry-g0097-r1";
const TOOL: &str = "D:/project/rustProject/ryframe/ryframe/.local-tests/20261129-source-verify-before-retry-native-r2/xtask.exe";
const TOOL_SHA: &str = "90e3a3dee8bc91ea6e1bba4178d30a5c42f5544ef2236ff9192c426a19af5bfa";
const START_SHA: &str = "050860e4ce8c88756b45e9d129a41df31d8903ddea7b1ef6ac6bb67c1f753acc";
const OWNER_SHA: &str = "f92df27b74f9d9db37bb93a396602185156e7144fdf4a62309c5d369489b90cc";
const EMPTY_SHA: &str = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";
const PID: u32 = 45124;
const STARTED: u64 = 134_403_801_109_140_270;
const BOOT_DRIFT: u64 = 60 * 10_000_000;
const FILES: [&str; 4] = ["intent.json", "process.json", "stdout.log", "stderr.log"];

pub(in crate::recovery::source::evidence) struct Observation {
    generation: PathBuf,
    observer: PathBuf,
    originals: Originals,
    boot: Value,
    identity: Value,
}

/// 只接受已登记的原路径；主机启动证明只在本函数内从当前内核采集。
pub(in crate::recovery::source::evidence) fn observe(
    start: &Value,
    generation: &Path,
    observer: &Path,
    declared_owner: &Value,
    actual_owner: &Path,
) -> Result<Observation> {
    validate_paths(start, generation, observer, actual_owner)?;
    let mut originals = read_originals(generation, observer, actual_owner)?;
    declare_owner(declared_owner, &mut originals)?;
    let identity = validate_registration(start, &originals)?;
    let boot = host_boot_proof()?;
    check_host(&identity, &boot, common::process_identity(PID))?;
    let observation = Observation {
        generation: generation.to_owned(),
        observer: observer.to_owned(),
        originals,
        boot,
        identity,
    };
    observation.verify_originals(actual_owner)?;
    Ok(observation)
}

impl Observation {
    /// 明确登记中断观察，不写入 exit、退出码或 released 等正常退场字段。
    pub(in crate::recovery::source::evidence) fn evidence(&self) -> Value {
        json!({"source_generation":self.originals.start,"observer":self.originals.files,
            "owner":self.originals.owner,"identity":self.identity,
            "file_identities":self.originals.identities,
            "directory_identities":self.originals.directories})
    }

    pub(in crate::recovery::source::evidence) fn host_boot(&self) -> &Value {
        &self.boot
    }

    /// 调用方持有正式互斥及原件保护时仍须复核；本对象本身不授予接管权限。
    pub(in crate::recovery::source::evidence) fn verify_originals(
        &self,
        actual_owner: &Path,
    ) -> Result<()> {
        validate_paths(
            &self.originals.start,
            &self.generation,
            &self.observer,
            actual_owner,
        )?;
        let mut actual = read_originals(&self.generation, &self.observer, actual_owner)?;
        declare_owner(&self.originals.owner, &mut actual)?;
        if actual != self.originals {
            return Err("第97代中断观察的原文件、成员或身份变化".into());
        }
        validate_registration(&self.originals.start, &actual)?;
        let current = host_boot_proof()?;
        let original_boot = verify_host_boot_proof(&self.boot)?;
        let current_boot = check_host(&self.identity, &current, common::process_identity(PID))?;
        if original_boot.abs_diff(current_boot) > BOOT_DRIFT {
            return Err("第97代中断观察不属于同一次当前主机启动".into());
        }
        Ok(())
    }
}

#[derive(PartialEq)]
struct Originals {
    files: Value,
    owner: Value,
    start: Value,
    intent: Value,
    process: Value,
    owner_document: Value,
    directories: [(u64, u64); 3],
    identities: Vec<(u64, u64)>,
}

fn validate_paths(start: &Value, generation: &Path, observer: &Path, owner: &Path) -> Result<()> {
    document::exact(start, &["path", "bytes", "sha256"], "第97代原START绑定")?;
    if generation != Path::new(RUN).join("g0097")
        || observer != Path::new(OBSERVER)
        || !allowed_owner(owner)
        || Path::new(document::text(&start["path"], "第97代原START路径")?)
            != Path::new(RUN).join("results").join("0097.json")
        || !same_digest(&start["sha256"], &json!(START_SHA))
    {
        return Err("中断观察仅接受第97代原START、原监督目录和原owner路径".into());
    }
    Ok(())
}

fn allowed_owner(path: &Path) -> bool {
    path == Path::new(RUN).join("run.lock").join("owner.json")
        || path
            == Path::new(RUN)
                .join("g0097")
                .join("reboot-interruption")
                .join("run.lock")
                .join("owner.json")
}

fn declare_owner(declared: &Value, originals: &mut Originals) -> Result<()> {
    document::exact(declared, &["path", "bytes", "sha256"], "第97代原owner绑定")?;
    if !allowed_owner(Path::new(document::text(
        &declared["path"],
        "原owner声明路径",
    )?)) || declared["bytes"] != originals.owner["bytes"]
        || !same_digest(&declared["sha256"], &json!(OWNER_SHA))
        || !same_digest(&declared["sha256"], &originals.owner["sha256"])
    {
        return Err("第97代owner声明与原件实际字节或唯一受管位置不同".into());
    }
    // 原件可在父控制器内同卷改名；保留原描述符，物理身份仍由同一快照逐项核对。
    originals.owner = declared.clone();
    Ok(())
}

fn read_originals(generation: &Path, observer: &Path, owner: &Path) -> Result<Originals> {
    validate_absolute_path(generation, LocalTestPathKind::ExistingDirectory)?;
    let output = generation.join(RETRY_DIRECTORY).join("source-runtime.json");
    require_absent(&output, "第97代原来源验证发布")?;
    let owner_directory = owner.parent().ok_or("第97代owner缺少原运行锁目录")?;
    let directories = [
        exact_members(observer, &FILES)?,
        exact_members(owner_directory, &["owner.json"])?,
        common::device_inode_for(generation, &fs::symlink_metadata(generation)?)?,
    ];
    let run = generation.parent().ok_or("第97代观察缺少原运行目录")?;
    let start_path = run.join("results").join("0097.json");
    let mut identities = Vec::new();
    let start = read_binding(&start_path, &mut identities)?;
    let owner_binding = read_binding(owner, &mut identities)?;
    let mut files = json!({});
    for name in FILES {
        let path = observer.join(name);
        if name.ends_with(".log") && fs::symlink_metadata(&path)?.len() != 0 {
            return Err("第97代中断观察只接受原空监督日志".into());
        }
        files[name] = read_binding(&path, &mut identities)?;
    }
    let originals = Originals {
        files,
        owner: owner_binding,
        start,
        intent: document::read(&observer.join("intent.json"))?,
        process: document::read(&observer.join("process.json"))?,
        owner_document: document::read(owner)?,
        directories,
        identities,
    };
    if [
        exact_members(observer, &FILES)?,
        exact_members(owner_directory, &["owner.json"])?,
        common::device_inode_for(generation, &fs::symlink_metadata(generation)?)?,
    ] != originals.directories
    {
        return Err("第97代中断观察的原目录在读取期间变化".into());
    }
    require_absent(&output, "第97代原来源验证发布")?;
    Ok(originals)
}

fn read_binding(path: &Path, identities: &mut Vec<(u64, u64)>) -> Result<Value> {
    validate_absolute_path(path, LocalTestPathKind::ExistingFile)?;
    let identity = receipt_identity(path)?;
    let binding = common::binding(path)?;
    if receipt_identity(path)? != identity {
        return Err("第97代中断观察原件在读取期间被替换".into());
    }
    identities.push(identity);
    Ok(binding)
}

fn exact_members(directory: &Path, expected: &[&str]) -> Result<(u64, u64)> {
    validate_absolute_path(directory, LocalTestPathKind::ExistingDirectory)?;
    let members = fs::read_dir(directory)?
        .take(expected.len() + 1)
        .map(|entry| Ok(entry?.file_name()))
        .collect::<std::io::Result<BTreeSet<_>>>()?;
    if members.len() != expected.len()
        || expected
            .iter()
            .any(|name| !members.contains(std::ffi::OsStr::new(name)))
    {
        return Err("第97代中断观察原目录缺件或存在未登记成员".into());
    }
    common::device_inode_for(directory, &fs::symlink_metadata(directory)?)
}

fn validate_registration(start: &Value, originals: &Originals) -> Result<Value> {
    if originals.start != *start
        || !same_digest(&originals.start["sha256"], &json!(START_SHA))
        || !same_digest(&originals.owner["sha256"], &json!(OWNER_SHA))
    {
        return Err("第97代中断观察未绑定原START和原owner字节".into());
    }
    for (name, sha) in [
        ("intent.json", INTENT_SHA),
        ("process.json", PROCESS_SHA),
        ("stdout.log", EMPTY_SHA),
        ("stderr.log", EMPTY_SHA),
    ] {
        if !same_digest(&originals.files[name]["sha256"], &json!(sha)) {
            return Err("第97代中断观察四份原监督文件摘要不同".into());
        }
    }
    let expected_identity = registered_identity();
    let identity = common::validate_process_identity(&originals.owner_document["identity"])?;
    document::exact(
        &originals.owner_document,
        &["format_version", "directory", "manifest_sha256", "identity"],
        "第97代原owner",
    )?;
    let intent = &originals.intent;
    let process = &originals.process;
    let output = Path::new(RUN)
        .join("g0097")
        .join(RETRY_DIRECTORY)
        .join("source-runtime.json");
    let created = parse_time(&process["created_utc"], "第97代原控制器创建时间")?;
    if originals.owner_document["format_version"] != 1
        || identity["pid"] != expected_identity["pid"]
        || identity["started"] != expected_identity["started"]
        || Path::new(document::text(&identity["executable"], "原owner工具路径")?) != Path::new(TOOL)
        || Path::new(document::text(
            &originals.owner_document["directory"],
            "原owner运行目录",
        )?) != Path::new(RUN)
        || intent["operation"] != MODE
        || process["mode"] != MODE
        || process["pid"] != PID
        || Path::new(document::text(&intent["original_start"], "原监督START")?)
            != Path::new(RUN).join("results").join("0097.json")
        || Path::new(document::text(&intent["output"], "原监督意图输出")?) != output
        || Path::new(document::text(&process["output"], "原监督进程输出")?) != output
        || Path::new(document::text(&intent["tool"], "原监督工具")?) != Path::new(TOOL)
        || !same_digest(&intent["tool_sha256"], &json!(TOOL_SHA))
        || !same_digest(&process["tool_sha256"], &json!(TOOL_SHA))
        || created.unix_timestamp_nanos() != (i128::from(STARTED) - 116_444_736_000_000_000) * 100
    {
        return Err("第97代中断观察的原路径、控制器身份或工具登记不同".into());
    }
    Ok(identity)
}

fn registered_identity() -> Value {
    json!({"pid":PID,"started":STARTED.to_string(),"executable":TOOL})
}

fn check_host(identity: &Value, proof: &Value, current: Result<Option<Value>>) -> Result<u64> {
    let boot = verify_host_boot_proof(proof)?;
    if !reboot_process_exited(identity, boot)? || current?.is_some() {
        return Err("第97代原控制器未由当前重启证明退场，或PID仍存在、已复用".into());
    }
    Ok(boot)
}

#[cfg(test)]
#[path = "../../../../../tests/unit/recovery/source/runtime/retry_observer/interrupted.rs"]
mod tests;
