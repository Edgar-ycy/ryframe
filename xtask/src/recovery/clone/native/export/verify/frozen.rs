//! 停机导出的离线证明只消费原文件和保存的产物。
use std::{
    collections::BTreeMap,
    path::Path,
    sync::{Arc, OnceLock},
};

use serde_json::{Value, json};

use super::{
    super::{capture, database::Models, evidence, input, inventory},
    SavedObjectInputs, reject_failure,
};
use crate::{
    Result,
    recovery::{
        clone::native::{catalog, digest, json as document, sql},
        inputs::document::{Document, bound_file},
        source::evidence::verify_saved_object_captures,
    },
};

mod facts;
mod global;
pub(in crate::recovery::clone::native) use global::GlobalProofs;
mod held;
mod interrupted;
mod objects;

pub(in crate::recovery::clone::native::export) use interrupted::inspect_dumps;

#[cfg(windows)]
pub(in crate::recovery) use held::CaptureProofs;
pub(crate) use held::HeldPayloads;

/// 已验载荷可借用摘要。首尾重建只借用文件保护，所有内容仍须重读。
#[derive(Clone, Copy)]
pub(in crate::recovery) enum SavedProtection<'a> {
    Payloads(&'a HeldPayloads),
    #[cfg(windows)]
    Rebuild(&'a CaptureProofs<'a>),
}

#[derive(Clone)]
pub(crate) struct FrozenExport {
    pub(crate) request: Value,
    pub(crate) generation: Value,
    pub(crate) inventory: Value,
    pub(crate) captures: Arc<BTreeMap<String, BTreeMap<String, Value>>>,
    pub(crate) proof_files: Arc<ProofFiles>,
}

// 摘要与完成核验的同一份不可变清单共享生命周期。全量复核重新构造清单。
#[derive(Clone)]
pub(crate) struct ProofFiles {
    files: Value,
    sha256: OnceLock<std::result::Result<String, String>>,
}

impl ProofFiles {
    pub(crate) fn new(files: Value) -> Self {
        Self {
            files,
            sha256: OnceLock::new(),
        }
    }

    pub(crate) fn value(&self) -> &Value {
        &self.files
    }

    pub(crate) fn into_value(self) -> Value {
        self.files
    }

    pub(crate) fn sha256(&self) -> Result<&str> {
        self.sha256
            .get_or_init(|| digest::plan_hash(&self.files).map_err(|error| error.to_string()))
            .as_deref()
            .map_err(|error| error.clone().into())
    }
}

impl FrozenExport {
    /// 只复核原小型证明，SQL 和对象正文继续由绑定它们的步骤校验。
    pub(crate) fn check_proofs(&self, backend: &Path, descriptor: &Value) -> Result<()> {
        use crate::recovery::clone::native::resources::common;

        let export = common::bound_file(backend, descriptor, "原复制导出收据")?;
        let root = export.parent().ok_or("原复制导出缺少证据目录")?;
        reject_failure(root)?;
        for (name, binding) in document::object(self.proof_files.value(), "原导出小型证明")?
        {
            let path = common::common_file(backend, Path::new(name), "原导出小型证明")?;
            let actual = digest::file(&path)?;
            if binding["bytes"].as_u64() != Some(actual.bytes) || binding["sha256"] != actual.sha256
            {
                return Err("原导出小型证明在来源观察窗口内变化".into());
            }
            if path.file_name().is_some_and(|name| name == "capture.json") {
                reject_failure(path.parent().ok_or("原对象采集缺少证据目录")?)?;
            }
        }
        common::bound_file(backend, descriptor, "原复制导出收据")?;
        reject_failure(root)
    }
}

/// 复核指定冻结导出，不查询源端口、构建新产物或要求源码当前 HEAD。
pub(crate) fn verify(backend: &Path, descriptor: &Value) -> Result<FrozenExport> {
    verify_with_payloads(backend, descriptor, None)
}

pub(in crate::recovery) fn verify_with_payloads(
    backend: &Path,
    descriptor: &Value,
    held: Option<&HeldPayloads>,
) -> Result<FrozenExport> {
    verify_saved(backend, descriptor, held.map(SavedProtection::Payloads))
}

fn verify_saved(
    backend: &Path,
    descriptor: &Value,
    protection: Option<SavedProtection<'_>>,
) -> Result<FrozenExport> {
    let held = match protection {
        Some(SavedProtection::Payloads(payloads)) => Some(payloads),
        _ => None,
    };
    #[cfg(windows)]
    let tools = held.and_then(HeldPayloads::tools);
    #[cfg(not(windows))]
    let tools = None;
    let inputs = SavedObjectInputs::load_with_tools(backend, descriptor, tools)?;
    if let Some(held) = held {
        held.check(backend, descriptor, &inputs)?;
    }
    #[cfg(windows)]
    let local;
    #[cfg(windows)]
    let bound = if let Some((_, originals)) = held.and_then(HeldPayloads::frozen) {
        &originals.evidence
    } else {
        local = Evidence::load(&inputs.root, &inputs.export)?;
        &local
    };
    #[cfg(not(windows))]
    let bound = Evidence::load(&inputs.root, &inputs.export)?;
    let execution = input::execution_backend(backend, &inputs.request)?;
    let catalog = Models::load_saved(&execution)?;
    let generation = facts::verify(&inputs, &bound.values, &catalog)?;
    let receipts = receipts(backend, &execution, &inputs.request, &generation)?;
    #[cfg(windows)]
    if let Some(held) = held
        && let Some((original, _)) = held.frozen()
    {
        // 完整目录和全部证明文件均在写入锁内受保护，现场依赖仍每次读取。
        dumps(&inputs, &catalog, Some(held))?;
        for receipt in receipts {
            receipt.assert_unchanged()?;
        }
        // 九份原件的精确映射和读取窗口由前后的 held.check 核对。
        if generation != original.generation
            || catalog.fingerprint()? != Models::load_saved(&execution)?.fingerprint()?
        {
            return Err("受保护导出代次或源 catalog 发生变化".into());
        }
        inputs.check()?;
        held.check(backend, descriptor, &inputs)?;
        return Ok(FrozenExport {
            request: inputs.request,
            generation,
            inventory: inputs.inventory,
            captures: Arc::clone(&original.captures),
            proof_files: Arc::clone(&original.proof_files),
        });
    }
    let read_proofs = || {
        evidence::frozen_files(
            backend,
            &inputs.request["source"],
            &inputs.export,
            &inputs.root,
        )
    };
    let proof_files = read_proofs()?;
    let authority = verify_saved_object_captures(backend, descriptor, protection)?;
    dumps(&inputs, &catalog, held)?;
    let captures = objects::verify(
        backend,
        &inputs.root,
        &inputs.export,
        &proof_files,
        &authority,
    )?;
    for receipt in receipts {
        receipt.assert_unchanged()?;
    }
    bound.check(&inputs)?;
    if catalog.fingerprint()? != Models::load_saved(&execution)?.fingerprint()?
        || proof_files != read_proofs()?
    {
        return Err("源 catalog 或完整原始小型证据在核验期间变化".into());
    }
    inputs.check()?;
    let captures = captures.finish()?;
    if let Some(held) = held {
        held.check(backend, descriptor, &inputs)?;
    }
    Ok(FrozenExport {
        request: inputs.request,
        generation,
        inventory: inputs.inventory,
        captures: Arc::new(captures),
        proof_files: Arc::new(ProofFiles::new(proof_files)),
    })
}

#[cfg(test)]
#[test]
fn frozen_proof_digest_tracks_only_its_verified_manifest() -> Result<()> {
    let mut files = json!({"a/capture.json":{"bytes":4182,"sha256":"ab".repeat(32)}});
    let expected = digest::plan_hash(&files)?;
    let first = Arc::new(ProofFiles::new(files.clone()));
    let held = Arc::clone(&first);
    assert_eq!(first.sha256()?, expected);
    assert!(std::ptr::eq(first.sha256()?, held.sha256()?));
    files["a/capture.json"]["bytes"] = json!(4183);
    let next = ProofFiles::new(files.clone());
    assert_eq!(next.sha256()?, digest::plan_hash(&files)?);
    assert_ne!(next.sha256()?, held.sha256()?);
    Ok(())
}

const EVIDENCE: &[&str] = &[
    "request",
    "generation-before",
    "generation-after",
    "inventory-before",
    "inventory-after",
    "inventory-before-targets",
    "inventory-after-targets",
    "schema-before",
    "schema-after",
];

struct Evidence {
    values: BTreeMap<&'static str, Value>,
}

impl Evidence {
    fn load(root: &Path, export: &Value) -> Result<Self> {
        let bindings = document::exact(&export["evidence"], EVIDENCE, "原始导出证据")?;
        let values = EVIDENCE
            .iter()
            .map(|&name| {
                let path =
                    evidence::bound_relative(root, &bindings[name], &format!("{name}.json"))?;
                Ok((name, document::read(&path)?))
            })
            .collect::<Result<_>>()?;
        Ok(Self { values })
    }

    fn check(&self, inputs: &SavedObjectInputs) -> Result<()> {
        if Self::load(&inputs.root, &inputs.export)?.values != self.values {
            return Err("原始导出证据在核验期间变化".into());
        }
        Ok(())
    }
}

impl Models {
    fn load_saved(execution: &Path) -> Result<Self> {
        let loaded = catalog::load_ordered(execution, true)?;
        let (control, tenant) = loaded.full.ok_or("源导出缺少完整 schema catalog")?;
        // 让调用方的现有读取窗口同样保护 catalog 的实际文件。
        for path in loaded.sources {
            crate::recovery::runtime::dataset_authority::reads::file(&path)?;
        }
        Ok(Self {
            control: catalog::into_catalog(loaded.control),
            tenant: catalog::into_catalog(loaded.tenant),
            full_control: catalog::into_catalog(control),
            full_tenant: catalog::into_catalog(tenant),
        })
    }

    fn fingerprint(&self) -> Result<String> {
        digest::plan_hash(&json!({"control":self.control,"tenant":self.tenant}))
    }
}

fn receipts(
    backend: &Path,
    execution: &Path,
    request: &Value,
    generation: &Value,
) -> Result<[Document; 5]> {
    let (_, build) = bound_file(backend, &request["backend_build"], "源产品构建")?;
    let (_, maintenance) = bound_file(execution, &request["maintenance_build"], "源维护构建")?;
    let (_, runtime) = bound_file(backend, &request["runtime"], "源运行收据")?;
    let (_, api) = bound_file(backend, &request["processes"]["api"], "源 API 进程收据")?;
    let (_, worker) = bound_file(
        backend,
        &request["processes"]["worker"],
        "源 Worker 进程收据",
    )?;
    facts::receipts(
        generation,
        &build.value,
        &maintenance.value,
        &runtime.value,
        &api.value,
        &worker.value,
    )?;
    Ok([build, maintenance, runtime, api, worker])
}

fn dumps(inputs: &SavedObjectInputs, models: &Models, held: Option<&HeldPayloads>) -> Result<()> {
    let source = &inputs.request["source"];
    let dumps = document::array(&inputs.export["databases"], "源数据库转储")?;
    let bound = facts::dumps(source, dumps, &inputs.inventory, models)?;
    // 同一导出、请求、库存与 catalog 已重验，持有窗口首尾完整解析原 SQL。
    if let Some(held) = held {
        for item in bound {
            held.bound_file(&inputs.root, item)?;
        }
        return Ok(());
    }
    for item in &bound {
        bound_dump(&inputs.root, item)?;
    }
    let objects = inventory::object_index(&inputs.inventory)?;
    let endpoint = document::text(&inputs.export["source"]["s3"]["endpoint"], "源对象端点")?;
    let state = capture::dump::validate_dump_state(
        source,
        endpoint,
        &inputs.root,
        models,
        dumps,
        &objects,
        capture::dump::PhysicalRules::Frozen,
    )?;
    facts::tenant_identifiers(&state.logical_tenants, source)?;
    if inputs.export["enabled_system_schedule_rows"] != json!(state.schedules) {
        return Err("源实际业务关系或调度处置与导出结果不同".into());
    }
    for item in bound {
        bound_dump(&inputs.root, item)?;
    }
    Ok(())
}

fn bound_dump(root: &Path, binding: &Value) -> Result<()> {
    let name = document::text(&binding["file"], "源 SQL 转储路径")?;
    evidence::bound_relative(root, binding, name)?;
    Ok(())
}
