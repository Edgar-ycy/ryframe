//! 性能副本只从独立复制完成证据和真实超时失败登记签收，不推进产品恢复状态。
use std::path::Path;

use super::{
    backup::direct, bindings::with_completed_target, document, domain, independent_b1::Verified,
    publish::publish_verified, target,
};
use crate::{
    Result,
    cli::MeasurementInputOptions,
    local_test_path::{LocalTestPathKind, same_local_test_file, validate_local_test_path},
    recovery::{
        clone::native::{
            cache::{
                binding::source::relationship::paths_overlap, handoff::locks::registered_target,
            },
            resources::common,
            target_verify::input::request_review::Kind,
        },
        fixture_control::successor::{observe_failed, verify_timeout},
        runtime::{
            dataset_authority::{measurement_dataset, reads::Window},
            restore_guard::with_completed_measurement,
        },
        source::evidence::reference_workflow::CompletedIndependentRestore,
    },
};
use serde_json::{Value, json};

pub(in crate::recovery) mod intents;
#[cfg(windows)]
pub(in crate::recovery) mod resumed;
#[cfg(windows)]
pub(in crate::recovery) use resumed::publication::verify_materialized;

const KIND: &str = "b1-measurement-data-source";

pub(in crate::recovery) fn require_target(backend: &Path, evidence: &Verified<'_>) -> Result<()> {
    let arm = &evidence.arm;
    let request = &arm.target_request.document.value;
    let selected = arm.observed_target();
    let plan = evidence.reference_plan();
    let scope = document::text(&plan["target"]["scope_id"], "测量范围")?;
    let source = document::text(&plan["source"]["scope_id"], "正式源范围")?;
    let export = arm.source_export();
    if !direct::is_direct(export)
        || selected.side != "candidate"
        || request["side"] != "candidate"
        || request.get("candidate_relationship").is_some()
        || source == scope
        || request["target"]["scope_id"] != scope
        || evidence.backup.manifest["scope_id"] != source
    {
        return Err("仅接受来自独立正式备份的测量副本".into());
    }
    let review = target::read_review(backend, &request["review"], Kind::B1RuntimeMeasurement)?;
    if review.value["scopes"]["candidate"] != arm.target_request.selected {
        return Err("独立测量审阅与原目标请求不同".into());
    }
    let service = registered_target(backend, &selected.registration, &selected.generation)?;
    let origin = document::binding_shape(&export["result"], "正式导出结果")?;
    let root = origin
        .path
        .ancestors()
        .find(|p| {
            p.file_name()
                .is_some_and(|name| name == "candidate-source-export")
        })
        .and_then(Path::parent)
        .ok_or("直建正式导出不在原服务目录")?;
    if paths_overlap(&service.to_string_lossy(), &root.to_string_lossy()) {
        return Err("性能副本必须拥有独立的存储服务".into());
    }
    review.assert_unchanged()
}

fn check_scale(manifest: &Value) -> Result<()> {
    let databases = document::array(&manifest["databases"], "四库备份")?;
    let mut posts = 0u64;
    let mut tenants = 0u64;
    for db in databases {
        for table in document::array(&db["tables"], "表库存")? {
            let rows = document::integer(&table["rows"], "备份表行数")?;
            match table["table"].as_str() {
                Some("sys_post") => posts = posts.checked_add(rows).ok_or("岗位数量溢出")?,
                Some("sys_tenant") => tenants = tenants.checked_add(rows).ok_or("租户数量溢出")?,
                _ => {}
            }
        }
    }
    let buckets = document::array(&manifest["objects"], "备份对象桶")?;
    let mut objects = 0usize;
    for bucket in buckets {
        objects = objects
            .checked_add(document::array(&bucket["entries"], "备份对象")?.len())
            .ok_or("对象数量溢出")?;
    }
    if databases.len() != 4
        || posts < 100_000
        || tenants != 11
        || buckets.len() != 5
        || objects != 256
    {
        return Err("测量副本未覆盖四库、系统和十个业务租户、原十万岗位及五桶 256 个对象".into());
    }
    Ok(())
}

fn original_writes(
    backend: &Path,
    evidence: &Verified<'_>,
    completed: &CompletedIndependentRestore<'_>,
) -> Result<Value> {
    let manifest = &completed.manifest().value;
    check_scale(manifest)?;
    let root = Path::new(document::text(
        &evidence.backup.result["backup_root"],
        "正式备份根",
    )?);
    intents::verify(
        backend,
        evidence.reference_plan(),
        manifest,
        root,
        &evidence.arm.target_request.execution,
    )
}

fn independent_path(evidence: &Verified<'_>, output: &Path) -> Result<()> {
    evidence.arm.require_disjoint(output)?;
    for protected in [
        &evidence.reference_plan()["work_dir"],
        &evidence.backup.result["backup_root"],
    ] {
        if paths_overlap(
            &output.to_string_lossy(),
            document::text(protected, "受保护的正式目录")?,
        ) {
            return Err("测量签收不得写入正式工作目录或备份".into());
        }
    }
    Ok(())
}

fn check_selected(
    backend: &Path,
    options: &MeasurementInputOptions,
    completed: &CompletedIndependentRestore<'_>,
) -> Result<()> {
    let (reference, target, backup) = completed.plans();
    for (provided, bound) in [
        (&options.reference_plan, reference),
        (&options.target_plan, target),
        (&options.backup_receipt, backup),
        (&options.runtime_registration, completed.registration()),
    ] {
        if !same_local_test_file(backend, provided, &bound.path)? {
            return Err("指定输入与完整复制的原件不同".into());
        }
        bound.assert_unchanged()?;
    }
    Ok(())
}

pub(super) fn run(backend: &Path, options: &MeasurementInputOptions) -> Result<()> {
    let output = validate_local_test_path(&options.output, backend, LocalTestPathKind::OutputFile)?;
    let directory = output.with_added_extension("observations");
    validate_local_test_path(&directory, backend, LocalTestPathKind::NewDirectory)?;
    if let Some((result, sha)) = &options.continuation {
        #[cfg(windows)]
        return resumed::publication::run(backend, options, result, sha, &output, &directory);
        #[cfg(not(windows))]
        {
            let _ = (result, sha);
            return Err("已签收续传的测量复验仅支持原 Windows 本机".into());
        }
    }
    let value = with_completed_measurement(
        backend,
        &options.runtime_registration,
        |evidence, completed, storage, check| {
            check_selected(backend, options, completed)?;
            independent_path(evidence, &output)?;
            independent_path(evidence, &directory)?;
            let writes = original_writes(backend, evidence, completed)?;
            let dataset = measurement_dataset(backend, &evidence.backup.result)?;
            let plan = evidence.reference_plan();
            let running = &completed.running().value;
            let (record, start) = observe_failed(backend, plan, running, check)?;
            common::ensure_new_directory(backend, &directory, "测量观察证据")?;
            let mut images = Vec::new();
            for phase in ["first", "last"] {
                let work = directory.join(phase);
                let image = completed.measure_target(backend, evidence, storage, &work, check)?;
                images.push(image);
            }
            let (after, end) = observe_failed(backend, plan, running, check)?;
            if after != record || original_writes(backend, evidence, completed)? != writes {
                return Err("观测期间产品失败记录或原复制写入证据变化".into());
            }
            check()?;
            let proof = json!({"product_failure":record,"product_observed_at":[start,end],"observations":images});
            crate::recovery::clone::native::json::write_new(
                &directory.join("product.json"),
                &proof,
            )?;
            let value = assemble(evidence, completed, &proof, &writes, &dataset)?;
            verify_completed(backend, &value, evidence, completed)?;
            check()?;
            Ok(value)
        },
    )?;
    // 控制锁和目标存储锁均已正常释放。只重读原件，发布失败禁止重放采集。
    let window = Window::direct()?;
    let result = (|| {
        let reference = document::read(&options.reference_plan, backend, "原参考计划")?;
        let target = document::read(&options.target_plan, backend, "原目标计划")?;
        let backup = document::read(&options.backup_receipt, backend, "原备份")?;
        with_completed_target(
            backend,
            &reference,
            &target,
            &backup,
            |evidence, completed| {
                check_selected(backend, options, completed)?;
                verify_completed(backend, &value, evidence, completed)
            },
        )
    })();
    window.finish(result)?;
    publish_verified(&output, &value, || {
        window.finish(Ok(()))?;
        Ok(true)
    })?;
    println!(
        "{}",
        serde_json::to_string(
            &json!({"status":"measurement_bindings_published","result":common::binding(&output)?,"measurement_sha256":value["measurement_sha256"],"remote_writes":0,"restore_qualified":false})
        )?
    );
    Ok(())
}

fn assemble(
    evidence: &Verified<'_>,
    completed: &CompletedIndependentRestore<'_>,
    proof: &Value,
    writes: &Value,
    dataset: &Value,
) -> Result<Value> {
    document::exact(
        proof,
        &["product_failure", "product_observed_at", "observations"],
        "测量专用观察",
    )?;
    let failed = &proof["product_failure"];
    let [first, last] = document::array(&proof["product_observed_at"], "产品库时钟")? else {
        return Err("测量观察必须具备首尾产品库时钟".into());
    };
    for now in [first, last] {
        verify_timeout(&completed.running().value, failed, now)?;
    }
    if domain::timestamp(first, "首次观察")? > domain::timestamp(last, "末次观察")? {
        return Err("测量期间产品时钟倒退".into());
    }
    let (reference, target, backup) = completed.plans();
    let mut value = json!({
        "format_version":1,"kind":KIND,"reference_plan":document::binding(reference),
        "target_plan":document::binding(target),"backup_receipt":document::binding(backup),
        "runtime_registration":document::binding(completed.registration()),
        "manifest":document::binding(completed.manifest()),"dataset":dataset,
        "copy":completed.completion_observation()?,"source_export":evidence.arm.source_export(),
        "scope_id":evidence.reference_plan()["target"]["scope_id"],
        "generation":evidence.arm.observed_target().generation,
        "product_failure":failed,"product_observed_at":proof["product_observed_at"],
        "observations":proof["observations"],"write_evidence":writes,
        "remote_writes":0,"restore_qualified":false
    });
    value["measurement_sha256"] = json!(document::hash(&value)?);
    Ok(value)
}

/// 由已完成目标的同一读取窗口调用。不读取角色启动后的可变业务表和会话。
pub(in crate::recovery) fn verify_completed(
    backend: &Path,
    value: &Value,
    evidence: &Verified<'_>,
    completed: &CompletedIndependentRestore<'_>,
) -> Result<()> {
    require_target(backend, evidence)?;
    let [first, last] = document::array(&value["observations"], "测量观察")? else {
        return Err("缺少两份独立测量现场".into());
    };
    let descriptor = document::binding_shape(first, "测量首份现场")?;
    let root = descriptor
        .path
        .ancestors()
        .nth(3)
        .ok_or("测量观察路径不完整")?;
    independent_path(evidence, root)?;
    let proof = document::read(&root.join("product.json"), backend, "测量产品终态观察")?;
    let writes = original_writes(backend, evidence, completed)?;
    let dataset = measurement_dataset(backend, &evidence.backup.result)?;
    if *value != assemble(evidence, completed, &proof.value, &writes, &dataset)? {
        return Err("测量来源与原复制、运行登记、产品失败或观察证据不一致".into());
    }
    for (phase, binding) in [("first", first), ("last", last)] {
        completed.verify_measurement(backend, evidence, &root.join(phase), binding)?;
    }
    proof.assert_unchanged()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn measurement_scale_rejects_incomplete_copies() -> Result<()> {
        let mut databases = vec![json!({"tables":[{"table":"sys_post","rows":25000}]}); 4];
        databases[0]["tables"]
            .as_array_mut()
            .unwrap()
            .push(json!({"table":"sys_tenant","rows":11}));
        let mut buckets = vec![json!({"entries":[]}); 5];
        buckets[0]["entries"] = json!(vec![Value::Null; 256]);
        let manifest = json!({"databases":databases,"objects":buckets});
        check_scale(&manifest)?;
        for (path, value) in [
            ("/databases/0/tables/0/rows", json!(24999)),
            ("/databases/0/tables/1/rows", json!(10)),
            ("/databases/2/tables/0/rows", json!(u64::MAX)),
            ("/objects/0/entries", json!(vec![Value::Null; 255])),
            ("/objects", json!(&buckets[..4])),
            ("/databases", json!(&databases[..3])),
        ] {
            let mut changed = manifest.clone();
            *changed.pointer_mut(path).unwrap() = value;
            assert!(check_scale(&changed).is_err(), "{path}");
        }
        Ok(())
    }
}
