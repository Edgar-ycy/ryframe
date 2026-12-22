//! 原 Windows 测量副本因主机关机中断。只封存本地控制权，远端写入仍须逐项对账。
use super::prefix;
use crate::{
    Result,
    local_test_path::{LocalTestPathKind, validate_local_test_path},
    recovery::{
        clone::native::{
            lifecycle::{
                identity,
                lock::{self, LockSnapshot, ProcessGuard},
            },
            resources::common,
            target_verify::guard::Inputs,
        },
        fixture_control::successor::reboot_terminal,
        inputs::{
            document::{self, Document, binding},
            measurement::resumed::finish,
            publish,
        },
        runtime::restore_guard::interrupted as registration,
        source::evidence::reference_workflow::InterruptedWork,
    },
};
use serde_json::{Value, json};
use std::{
    fs,
    io::ErrorKind,
    os::windows::fs::MetadataExt,
    path::{Path, PathBuf},
};

const OWNER: &str = "8a05e97cb338015abd31ab9aaa9e040a109545d6fc548890f9908cc513531079";
const REF_OWNER: &str = "0b6dbac3125682459060ca3d73384997c79666d3983f2920ea2fc538fe448ec5";
const CLAIMED_AT: u64 = 134_419_817_143_164_217;
const RUNTIME: &str = "cc104cfecc12087c3cb83b471e5fe6fc2428e8da6a94b742615c5084b211198f";
const TARGET: &str = "3e0dc17b9fabb98f3779363bf1c3093ff39bb6d660cb452732e9ad9918cb951b";
const ORIGINAL: &str = "bea56d2bd27d8c02995462bd02f466ccf651f4a5706e4a0677738750c8e98165";
const RESULT: &str = "interruption-close-0001.json";
const FIXTURES: &str =
    ".local-tests/g4b/backend/.local-tests/p4/backend/.local-tests/reference-fixture";

// 服务监督收据按原生路径逐字节比较，固定目录段须使用与创建时相同的分隔符。
fn service_path(backend: &Path, name: &str) -> PathBuf {
    backend
        .join(FIXTURES)
        .join(name)
        .join("service-run")
        .components()
        .collect()
}

pub(in crate::recovery::inputs) fn run(
    backend: &Path,
    input: &Path,
    output: Option<&Path>,
) -> Result<()> {
    let root = backend.join(".local-tests").join("p16r4");
    let directory = root.join("restore-work-r2-a.continuation");
    if input != directory.join("registration.json") {
        return Err("中断锁收口只允许原续传注册文件".into());
    }
    let destination = root.join(RESULT);
    let intent = destination.with_added_extension("intent");
    if let Some(target) = output {
        if target != destination {
            return Err("收口结果必须使用原测量根下的 interruption-close-0001.json".into());
        }
        for path in [&destination, &intent] {
            vacant(backend, path)?;
        }
    }
    let prepare = |owner: &Value| Window::open(backend, input, owner);
    if output.is_none() {
        let evidence = registration::inspect(backend, |owner| {
            let window = prepare(owner)?;
            let report = window.evidence()?;
            window.check(0)?;
            Ok(report)
        })?;
        println!(
            "{}",
            json!({"kind":"measurement-interruption-lock-inspection",
            "status":"observed","evidence":evidence,"remote_writes_reconciled":false,
            "locks_released":false,"restart_authorized":false})
        );
        return Ok(());
    }

    registration::reconcile(
        backend,
        |owner| {
            let window = prepare(owner)?;
            let evidence = window.evidence()?;
            let claim = json!({"format_version":1,"kind":"measurement-interruption-lock-intent",
                "owner":owner,"evidence":evidence,"result":destination,
                "remote_writes_reconciled":false,"restart_authorized":false});
            publish::publish_verified(&intent, &claim, || {
                window.check(0)?;
                vacant(backend, &destination)?;
                Ok(true)
            })?;
            let issued = document::read(&intent, backend, "中断收口意图")?;
            if issued.value != claim {
                return Err("已发布的中断锁意图内容不同".into());
            }
            let held = Inputs::open([issued.path.clone()])?;
            window.check(0)?;
            Ok((window, issued, held))
        },
        |(window, issued, held), archive, current| {
            let receipt = read_archive(backend, &archive, &issued)?;
            let before = || {
                current()?;
                held.check()?;
                issued.assert_unchanged()?;
                receipt.assert_unchanged()?;
                vacant(backend, &destination)
            };
            let closed = (|| {
                before()?;
                let fresh = window.evidence()?;
                if fresh != issued.value["evidence"] {
                    return Err("原账本、文件身份或存储终态在同一窗口发生变化".into());
                }
                window.release(&before)
            })();
            finish(closed, before())?;
            Ok((window, issued, held, receipt))
        },
        |(window, issued, held, receipt), current| {
            let check = || {
                current()?;
                held.check()?;
                issued.assert_unchanged()?;
                receipt.assert_unchanged()?;
                window.check(3)
            };
            let outcome = json!({"format_version":1,"kind":"measurement-interruption-lock-closure",
                "status":"locks_released","evidence":issued.value["evidence"],
                "intent":binding(&issued),"owner_archive":binding(&receipt),
                "remote_writes_reconciled":false,"restart_authorized":false});
            let published =
                publish::publish_verified(&destination, &outcome, || check().map(|()| true));
            finish(published, check())
        },
    )?;
    let result = document::read(&destination, backend, "中断锁收口结果")?;
    println!(
        "{}",
        json!({"kind":"measurement-interruption-lock-closure","result":binding(&result),
        "status":"locks_released","remote_writes_reconciled":false,"restart_authorized":false})
    );
    Ok(())
}

fn read_archive(backend: &Path, archive: &Value, intent: &Document) -> Result<Document> {
    let path = Path::new(archive["receipt"].as_str().ok_or("原 owner 归档缺少路径")?);
    let receipt = document::read(path, backend, "登记锁前驱")?;
    let expected = json!({"format_version":1,"kind":"restore-runtime-registration-reconciliation",
        "owner":intent.value["owner"],"observed_identity":null,"remote_writes_reconciled":false});
    let mut complete = expected.clone();
    complete["receipt"] = json!(path);
    if receipt.value != expected || complete != *archive {
        return Err("归档与原控制器退出证据不一致".into());
    }
    Ok(receipt)
}

fn vacant(backend: &Path, target: &Path) -> Result<()> {
    validate_local_test_path(target, backend, LocalTestPathKind::OutputFile)
        .map_err(|error| format!("中断锁收口路径不可用 {error}"))?;
    Ok(())
}

fn absent(path: &Path) -> Result<()> {
    match fs::symlink_metadata(path) {
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
        Ok(_) => Err("已收口的锁重新出现，保留现场".into()),
        Err(error) => Err(format!("无法核实锁已释放 {error}").into()),
    }
}

struct Service {
    run: PathBuf,
    guard: ProcessGuard,
    lock: LockSnapshot,
}

impl Service {
    fn acquire(backend: &Path, name: &str, predecessor: &Value) -> Result<Self> {
        let path = service_path(backend, name);
        let run = common::local_directory(backend, &path, "原服务目录")?;
        let guard = ProcessGuard::acquire_existing(&run)?;
        let lock = lock::lock_snapshot(&run)?;
        let Some((_, _, owner)) = &lock else {
            return Err("原服务锁已不在现场".into());
        };
        same_owner(&predecessor["identity"], &owner["identity"])?;
        guard.check()?;
        Ok(Self { run, guard, lock })
    }

    fn check(&self, released: bool) -> Result<()> {
        self.guard.check()?;
        if released {
            absent(&self.run.join("run.lock"))
        } else {
            lock::check_recovery_snapshot(&self.run, &self.lock)
        }
    }

    fn release(&self) -> Result<()> {
        let (_, _, owner) = self.lock.as_ref().ok_or("原锁缺失")?;
        self.check(false)?;
        lock::recover_dead(&self.run, owner, Some(&self.lock))?;
        self.check(true)
    }
}

fn same_owner(expected: &Value, actual: &Value) -> Result<()> {
    if expected["pid"] != 36504
        || expected["started"] != "134419816979108253"
        || expected["executable"].as_str().is_none_or(str::is_empty)
        || actual != expected
    {
        return Err("原登记、服务锁与已中断进程身份不一致".into());
    }
    Ok(())
}

struct Window<'a> {
    backend: &'a Path,
    ledger: PathBuf,
    work: PathBuf,
    reference_lock: (u64, u64),
    files: Inputs,
    owned: InterruptedWork,
    reference: Document,
    original: Document,
    input: Document,
    restore: Service,
    measurement: Service,
}

fn reference_id(path: &Path, claimed_at: u64) -> Result<(u64, u64)> {
    let metadata = fs::symlink_metadata(path)?;
    if !metadata.is_dir()
        || metadata.file_attributes() & 0x400 != 0
        || metadata.creation_time() != claimed_at
        || metadata.last_write_time() != claimed_at
        || fs::read_dir(path)?.next().transpose()?.is_some()
    {
        return Err("原参考锁的创建时间、修改时间、目录类型或成员不符".into());
    }
    common::device_inode_for(path, &metadata)
}

fn original_process() -> Result<()> {
    if identity::process(36504)?.is_some() {
        return Err("原复制控制器仍在运行或 PID 已被复用".into());
    }
    Ok(())
}

impl<'a> Window<'a> {
    fn open(backend: &'a Path, path: &Path, owner: &Value) -> Result<Self> {
        let control = backend.join(".local-tests");
        let old = document::read(
            &control
                .join("restore-runtime-registration.lock")
                .join("owner.json"),
            backend,
            "原登记锁",
        )?;
        if old.sha256() != OWNER || old.value != *owner {
            return Err("登记锁未绑定到原复制进程".into());
        }
        original_process()?;
        let ledger = path.parent().ok_or("原续传登记缺少父目录")?.to_owned();
        let input = document::read(path, backend, "续传登记")?;
        let work = control.join("p16r4").join("restore-work-r2-a");
        let original = document::read(
            &work.join("restore-begin-candidate").join("intent.json"),
            backend,
            "恢复开始意图",
        )?;
        let bound = &input.value["bindings"];
        if input.sha256() != ORIGINAL
            || original.sha256()
                != "de662d1f2bdedf852d552d9d9d731617e299b7695f78a0216cbcf66408700e3b"
            || bound["target_side"] != "candidate"
            || bound["runtime_registration"]["sha256"] != RUNTIME
            || bound["target_plan"]["sha256"] != TARGET
            || original.value["bindings"]["runtime_registration"] != bound["runtime_registration"]
            || original.value["bindings"]["target_plan"] != bound["target_plan"]
        {
            return Err("原续传登记、开始意图和目标计划不一致".into());
        }
        let (_, runtime) =
            document::bound_file(backend, &bound["runtime_registration"], "原运行登记")?;
        let (_, target) = document::bound_file(backend, &bound["target_plan"], "原目标计划")?;
        let (_, reference) =
            document::bound_file(backend, &runtime.value["reference_plan"], "原参考计划")?;
        if runtime.value["target_plan"] != binding(&target)
            || original.value["bindings"]["reference_plan"] != binding(&reference)
            || original.value["reference_work"]["owner"]["sha256"] != REF_OWNER
        {
            return Err("中断前参考工作目录或运行登记绑定不同".into());
        }
        let files = Inputs::open(
            [&runtime, &target, &reference, &input, &original].map(|doc| doc.path.clone()),
        )?;
        for doc in [&runtime, &target, &reference, &input, &original] {
            doc.assert_unchanged()?;
        }
        let owned = InterruptedWork::inspect(
            backend,
            &reference.value["reference_plan"],
            &original.value["reference_work"],
        )?;
        let reference_lock = reference_id(&work.join(".reference-lock"), CLAIMED_AT)?;
        let restore = Service::acquire(backend, "r4b", owner)?;
        let measurement = Service::acquire(backend, "b1dx16", owner)?;
        old.assert_unchanged()?;
        let window = Self {
            backend,
            ledger,
            work,
            reference_lock,
            files,
            owned,
            reference,
            original,
            input,
            restore,
            measurement,
        };
        window.check(0)?;
        Ok(window)
    }

    fn check(&self, released: usize) -> Result<()> {
        original_process()?;
        self.files.check()?;
        self.owned
            .check(&self.work, &self.reference.value["reference_plan"])?;
        self.restore.check(released >= 1)?;
        self.measurement.check(released >= 2)?;
        let path = self.work.join(".reference-lock");
        if released == 3 {
            absent(&path)
        } else if reference_id(&path, CLAIMED_AT)? == self.reference_lock {
            Ok(())
        } else {
            Err("原参考锁目录已被替换".into())
        }
    }

    fn evidence(&self) -> Result<Value> {
        self.check(0)?;
        let inspect = || {
            let prefix = prefix::inspect(self.backend, &self.ledger)?;
            let restore = reboot_terminal::inspect(self.backend, &self.restore.run)?;
            let measurement = reboot_terminal::inspect(self.backend, &self.measurement.run)?;
            Ok(
                json!({"registration":binding(&self.input),"begin":binding(&self.original),
                "reference":binding(&self.reference),"reference_lock":self.reference_lock,
                "reference_lock_created":CLAIMED_AT,"restore_lock":self.restore.lock,
                "measurement_lock":self.measurement.lock,"restore":restore,"measurement":measurement,
                "prefix":prefix}),
            )
        };
        finish(inspect(), self.check(0))
    }

    fn release(&self, before: &dyn Fn() -> Result<()>) -> Result<()> {
        self.check(0)?;
        before()?;
        self.restore.release()?;
        self.check(1)?;
        before()?;
        self.measurement.release()?;
        self.check(2)?;
        before()?;
        let lock = self.work.join(".reference-lock");
        if reference_id(&lock, CLAIMED_AT)? != self.reference_lock {
            return Err("参考锁移除前身份已变化".into());
        }
        fs::remove_dir(lock)?;
        self.check(3)
    }
}

#[cfg(test)]
#[path = "../../../../tests/unit/recovery/inputs/interrupted/locks.rs"]
mod tests;
