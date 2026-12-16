//! 原 r4next 同一物理代次的只读历史。发布收据与原件须同时成立，实时观察由持锁调用方执行。
use super::{super::guard::Inputs, registration::combine};
use crate::{
    Result,
    recovery::{
        clone::native::{
            cache::candidate::dual, digest, json as document, lifecycle::state, resources::common,
        },
        fixture_control::{
            services::{history, lifecycle::query},
            successor::dual_restart::verify_reconciliation,
        },
    },
};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

const REQUEST: &str = "2bd8a87671b0470bb6ac11475a16f5f3379001a096d506c886f70a1b9b3a0e98";
const SERVICE: &str = "services-fixture-seed-v1p14r4";

const FAILED_STATE: &str = "651661f7ce27f1afcc59d2605c01ad7c145d77db9afef14712ac8040474dee7e";
const FAILURE: &str = "306b0e75eb37a3c602f4236960325fd600755d0e02590e64732f894e337c19b6";
const READY: &str = "2d9a526950ef78935b1f21479edb62e36553a0b75cbbe30876986890cddeb27f";

#[derive(Clone, Copy, PartialEq, Eq)]
enum Publication {
    Started,
    Reconciled,
}

impl Publication {
    fn files(self) -> &'static [&'static str] {
        match self {
            Self::Started => &["results/0001.json"],
            Self::Reconciled => &[
                "failure-0001.json",
                "reconcile-intent.json",
                "reconciled.json",
            ],
        }
    }

    fn receipt(self, child: &Path) -> Result<Value> {
        let path = match self {
            Self::Started => state::result_path(child, 1),
            Self::Reconciled => child.join("reconciled.json"),
        };
        common::binding(&path)
    }
}

pub(in crate::recovery) struct History {
    pub(in crate::recovery) child: PathBuf,
    pub(in crate::recovery) verified: Value,
    pub(in crate::recovery) receipt: Value,
    pub(in crate::recovery) result: Value,
    pub(super) terminal: Value,
    pub(super) storage_request: Value,
    held: Inputs,
    publication: Publication,
}

impl History {
    pub(in crate::recovery) fn check(&self) -> Result<()> {
        self.held.check()?;
        members(&self.child, self.publication)
    }
}

pub(super) fn applies(request: &Value) -> bool {
    request["target"]["scope_id"] == "fixture-candidate-v1p14r4next"
}

pub(in crate::recovery) fn read(
    backend: &Path,
    run: &Path,
    descriptor: &Value,
    request: &Value,
    original: &Value,
) -> Result<History> {
    require_scope(descriptor, request, original)?;
    let child = run.join("candidate-source-export/dual-successor");
    common::local_directory(backend, &child, "双服务子账本")?;
    // 依据原账本选择唯一布局，禁止由新收据把任意失败阶段转换成成功。
    let state_file = common::common_file(backend, &child.join("state.json"), "双服务状态文件")?;
    let publication = if common::binding(&state_file)?["sha256"] == FAILED_STATE {
        Publication::Reconciled
    } else {
        Publication::Started
    };
    members(&child, publication)?;
    let fixed = [
        "verified.json",
        "manifest.json",
        "state.json",
        "controller-0001.json",
        "terminal.json",
        "rustfs/request.json",
        "rustfs/ready.json",
        "rustfs/launch.json",
        "rustfs/process.json",
        "rustfs/rustfs-tree.json",
        "redis/request.json",
        "redis/runtime.json",
    ];
    let held = Inputs::open(
        fixed
            .iter()
            .chain(publication.files())
            .map(|file| child.join(file))
            .chain([
                run.join("manifest.json"),
                run.join("state.json"),
                common::bound_file(backend, descriptor, "r4next 请求")?,
            ]),
    )?;
    let result = (|| {
        if common::read_bound(backend, descriptor, "已签后继请求")? != *request {
            return Err("双服务后继请求内容变化".into());
        }
        let ledger = state::load(&child, true)?;
        let receipt = publication.receipt(&child)?;
        let attempt = match publication {
            Publication::Started => {
                let entry = successful(&ledger)?;
                if entry["result"] != receipt {
                    return Err("双服务原启动收据不属于唯一成功阶段".into());
                }
                entry
            }
            Publication::Reconciled => retained_failure(
                &ledger,
                &common::binding(&child.join("state.json"))?,
                &common::binding(&child.join("failure-0001.json"))?,
                &common::binding(&child.join("rustfs/ready.json"))?,
            )?,
        };
        let verified = common::binding(&child.join("verified.json"))?;
        let seal = common::read_bound(backend, &verified, "双服务最终签收")?;
        let terminal = document::read(&child.join("terminal.json"))?;
        require_seal(&seal, &terminal, &receipt)?;
        let manifest = &ledger["manifest"];
        let child_manifest = common::read_bound(backend, manifest, "双服务清单")?;
        if child_manifest["successor_request"] != *descriptor
            || child_manifest["terminal"] != common::binding(&child.join("terminal.json"))?
            || common::read_bound(backend, &terminal["original_request"], "原候选请求")?
                != *original
        {
            return Err("同代双服务清单、终态或候选请求不一致".into());
        }
        parent(backend, run, &child_manifest, &terminal)?;
        let result = common::read_bound(backend, &receipt, "双服务启动结果")?;
        let controller = common::binding(&state::controller_path(&child, 1))?;
        let reconciliation = match publication {
            Publication::Started => None,
            Publication::Reconciled => Some(common::binding(&child.join("reconcile-intent.json"))?),
        };
        require_result(&result, manifest, &controller, reconciliation.as_ref())?;
        if publication == Publication::Reconciled {
            verify_reconciliation(backend, &child, &result)?;
        }
        // 复用 actor 对持锁阶段的重建、原始签发、两组终态及实际控制器的核验。
        query::dual_storage_history(backend, &child, attempt)?;
        let storage_request = rustfs(backend, &child, &result["rustfs"])?;
        dual::history(backend, run, &child, &terminal, request, &result["redis"])?;
        Ok((
            verified,
            receipt,
            result,
            child_manifest["terminal"].clone(),
            storage_request,
        ))
    })();
    let (verified, receipt, result, terminal, storage_request) = combine(
        result,
        held.check().and_then(|_| members(&child, publication)),
    )?;
    Ok(History {
        child,
        verified,
        receipt,
        result,
        terminal,
        storage_request,
        held,
        publication,
    })
}

fn require_scope(descriptor: &Value, request: &Value, original: &Value) -> Result<()> {
    if descriptor["sha256"] != REQUEST
        || request["format_version"] != 2
        || request["kind"] != "devex-clone-fresh-target-successor"
        || request["side"] != "candidate"
        || !applies(request)
        || original["kind"] != "devex-clone-fresh-target"
        || original["format_version"] != 1
        || original["side"] != "candidate"
        || original["target"]["scope_id"] != "fixture-candidate-v1p14r4"
        || !original["storage"].is_object()
        || request["storage"] != original["storage"]
    {
        return Err("双服务历史只适用于已签发的 r4next 与原候选对应请求".into());
    }
    Ok(())
}

fn parent(backend: &Path, run: &Path, child: &Value, terminal: &Value) -> Result<()> {
    let ledger = state::load(run, true)?;
    let service = common::read_bound(backend, &ledger["manifest"], "原服务清单")?;
    history::validate_manifest(&service)?;
    if service["scope_id"] != SERVICE
        || child["kind"] != "candidate-dual-service-successor"
        || child["service_manifest"] != ledger["manifest"]
        || terminal["service_manifest"] != ledger["manifest"]
        || state::attempts(&ledger)?.len() != 3
    {
        return Err("双服务历史与原首代服务账本不一致".into());
    }
    history::validate(run, &ledger, true, true)?;
    Ok(())
}

fn retained_failure<'a>(
    ledger: &'a Value,
    original_state: &Value,
    failure: &Value,
    ready: &Value,
) -> Result<&'a Value> {
    let entry = unique_stage(ledger)?;
    if original_state["sha256"] != FAILED_STATE
        || failure["sha256"] != FAILURE
        || ready["sha256"] != READY
        || entry["status"] != "failed"
        || !entry["error_type"].is_string()
        || entry.get("result") != Some(&Value::Null)
    {
        return Err("双服务和解只接受原失败账本、失败收据和已就绪 RustFS".into());
    }
    Ok(entry)
}

fn unique_stage(ledger: &Value) -> Result<&Value> {
    let [entry] = state::attempts(ledger)? else {
        return Err("双服务历史需要唯一启动阶段".into());
    };
    if entry["number"] != 1
        || entry["stage"] != "storage-target"
        || entry["mode"] != "dual-successor"
        || !entry["finished_at"].is_string()
    {
        return Err("双服务启动阶段未收尾或不是原唯一阶段".into());
    }
    Ok(entry)
}

fn successful(ledger: &Value) -> Result<&Value> {
    let entry = unique_stage(ledger)?;
    if entry["status"] != "passed"
        || entry.get("error_type") != Some(&Value::Null)
        || !entry["result"].is_object()
    {
        return Err("双服务历史未成功收尾或仍有未决结果".into());
    }
    Ok(entry)
}

fn require_seal(seal: &Value, terminal: &Value, receipt: &Value) -> Result<()> {
    if *seal
        != json!({"format_version":1,"kind":"candidate-dual-verified",
        "terminal_sha256":digest::plan_hash(terminal)?,"receipt":receipt,"remote_writes":0})
    {
        return Err("双服务终检签收与终态或唯一结果不一致".into());
    }
    Ok(())
}

fn require_result(
    result: &Value,
    manifest: &Value,
    controller: &Value,
    reconciliation: Option<&Value>,
) -> Result<()> {
    let storage = &result["rustfs"];
    let mut expected = json!({"format_version":1,"kind":"candidate-dual-service-started",
        "manifest":manifest,"controller":controller,"rustfs":storage,
        "redis":result["redis"],"remote_writes":0});
    if let Some(intent) = reconciliation {
        expected["reconciliation"] = intent.clone();
    }
    if *result != expected
        || *storage
            != json!({"kind":"candidate-dual-rustfs-started","manifest":manifest,
            "controller":controller,"storage":storage["storage"],"ready":storage["ready"]})
        || !storage["storage"].is_object()
        || !storage["ready"].is_object()
        || !result["redis"].is_object()
    {
        return Err("双服务启动结果与控制器、清单或服务签收不一致".into());
    }
    Ok(())
}

fn rustfs(backend: &Path, child: &Path, result: &Value) -> Result<Value> {
    let dir = child.join("rustfs");
    let request = document::read(&dir.join("request.json"))?;
    let tree = common::binding(&dir.join("rustfs-tree.json"))?;
    let running = common::read_bound(backend, &tree, "双服务 RustFS 监督树")?;
    let ready = common::read_bound(backend, &result["ready"], "双服务 RustFS 就绪")?;
    let storage = json!({"identity":running["process"],"sha256":request["executable"]["sha256"],
        "process_receipt":common::binding(&dir.join("process.json"))?,
        "launch_receipt":common::binding(&dir.join("launch.json"))?,"tree":tree});
    if running["kind"] != "full-stack-process-tree"
        || running["format_version"] != 2
        || running["role"] != "rustfs"
        || running["scope_id"] != SERVICE
        || Path::new(document::text(
            &running["runtime_directory"],
            "RustFS 监督目录",
        )?) != dir
        || result["storage"] != storage
        || result["ready"] != common::binding(&dir.join("ready.json"))?
        || ready
            != json!({"storage":storage,"request":result["manifest"],"controller":result["controller"],
            "attempt":1,"listeners":[request["api_url"],request["console_url"]]})
    {
        return Err("双服务 RustFS 就绪、进程树或请求与签收不同".into());
    }
    Ok(request)
}

// 不能让遗留锁、未封口文件、第二次尝试或并列失败证据被成功状态遮盖。
fn members(child: &Path, publication: Publication) -> Result<()> {
    let exact = |dir: &Path, files: &[&str], dirs: &[&str]| -> Result<()> {
        let mut seen = 0;
        for entry in std::fs::read_dir(dir)? {
            let entry = entry?;
            let kind = entry.file_type()?;
            let name = entry.file_name();
            let name = name.to_str().ok_or("双服务账本成员名无效")?;
            if !(kind.is_file() && files.contains(&name) || kind.is_dir() && dirs.contains(&name))
                || digest::linked(&std::fs::symlink_metadata(entry.path())?)
            {
                return Err("双服务账本存在控制锁、链接、未决写入或额外成员".into());
            }
            seen += 1;
        }
        if seen != files.len() + dirs.len() {
            return Err("双服务账本未完整签收".into());
        }
        Ok(())
    };
    let mut root = vec![
        "manifest.json",
        "state.json",
        "controller-0001.json",
        "terminal.json",
        "verified.json",
    ];
    let results: &[&str] = match publication {
        Publication::Started => &["0001.json"],
        Publication::Reconciled => {
            root.extend_from_slice(publication.files());
            &[]
        }
    };
    exact(child, &root, &["results", "rustfs", "redis"])?;
    exact(&child.join("results"), results, &[])?;
    for service in ["rustfs", "redis"] {
        for entry in std::fs::read_dir(child.join(service))? {
            let name = entry?.file_name();
            let name = name.to_str().ok_or("双服务监督证据名无效")?;
            if conflicted(name) {
                return Err("双服务新代次已有失败、停止或控制证据".into());
            }
        }
    }
    Ok(())
}

fn conflicted(name: &str) -> bool {
    let name = name.trim_start_matches('.').to_ascii_lowercase();
    [
        "failed.json",
        "cancel.json",
        "exited.json",
        "stop.json",
        "actor-failed.json",
        "actor-cancel.json",
        "actor-failure-diagnostic.json",
    ]
    .iter()
    .any(|prefix| name.starts_with(prefix))
        || name.starts_with("rustfs-tree-")
        || name.starts_with("rustfs-members-") && name.contains("-stopped.json")
}

#[cfg(test)]
#[path = "../../../../../../tests/unit/recovery/clone/native/target_verify/fresh/dual_history.rs"]
mod tests;
