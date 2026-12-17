//! 第五代测量专用签发。实时采集一次，发布和启动前从独立归档重建，均不授予写入权限。
use super::super::{
    KIND, MeasurementInputOptions, Path, Result, Value, Verified, Window, document,
    independent_path, json, measurement_dataset, publish_verified, require_target,
    same_local_test_file,
};
use super::{archive::Archive, fifth::approved::Approved, finish, with_approval};
use crate::recovery::{
    inputs::{
        document::{Document, binding},
        interrupted::with_observation,
    },
    source::evidence::reference_workflow::{measure_interrupted, with_materialized},
};
use crate::{
    local_test_path::{LocalTestPathKind, validate_local_test_path},
    recovery::clone::native::{json::publish_new, target_verify::guard::Inputs},
};

fn with_archive<T>(
    backend: &Path,
    result: &Path,
    sha: &str,
    visit: impl FnOnce(&Archive, &Approved, &dyn Fn() -> Result<()>) -> Result<T>,
) -> Result<T> {
    let archive = Archive::open(backend, result, sha)?;
    let value = with_observation(backend, &archive.request, &archive.report, |check| {
        with_approval(
            backend,
            &archive.approval,
            &archive.review,
            &archive.report,
            |generation| {
                let generation = generation.ok_or("测量签发需要第五代独立审阅")?;
                let checkpoint = || {
                    check()?;
                    archive.checkpoint()?;
                    generation.checkpoint()
                };
                checkpoint()?;
                finish(visit(&archive, generation, &checkpoint), checkpoint())
            },
        )
    });
    finish(value, archive.finish())
}

fn selected(backend: &Path, options: &MeasurementInputOptions, archive: &Archive) -> Result<()> {
    let review = &archive.review.value;
    let original = &review["original_bindings"];
    for (path, bound) in [
        (&options.reference_plan, &review["reference_plan"]),
        (&options.target_plan, &original["target_plan"]),
        (
            &options.runtime_registration,
            &original["runtime_registration"],
        ),
        (&options.backup_receipt, &original["backup_receipt"]),
    ] {
        let (descriptor, file) = document::bound_file(backend, bound, "续传原登记")?;
        if !same_local_test_file(backend, path, &descriptor.path)? {
            return Err("本次命令的计划、登记或备份与续传原件不同".into());
        }
        file.assert_unchanged()?;
    }
    Ok(())
}

pub(in crate::recovery::inputs::measurement) fn run(
    backend: &Path,
    options: &MeasurementInputOptions,
    result: &Path,
    sha: &str,
    output: &Path,
    directory: &Path,
) -> Result<()> {
    let seal = output.with_added_extension("published.json");
    validate_local_test_path(&seal, backend, LocalTestPathKind::OutputFile)?;
    if output.try_exists()?
        || seal.try_exists()?
        || output.parent() != result.parent()
        || directory.parent() != result.parent()
    {
        return Err("测量签收限原续传同级的全新输出".into());
    }
    let value = with_archive(backend, result, sha, |archive, generation, check| {
        selected(backend, options, archive)?;
        let copy = measure_interrupted(
            backend,
            archive,
            generation,
            directory,
            options.review_expired_registration,
            check,
        )?;
        if options.review_expired_registration {
            return Ok(copy);
        }
        let window = Window::direct()?;
        let value = rebuild(backend, archive, generation, output, |_, _, projected| {
            if projected["copy"] != copy {
                return Err("测量副本静态重建与本次采集结果不一致".into());
            }
            Ok(projected)
        });
        window.finish(value)
    })?;
    if options.review_expired_registration {
        // 仅在全部锁释放、原件终检均成功后写本地报告。审阅不产生测量签收。
        publish_new(output, &value, "登记审阅")?;
        println!(
            "{}",
            serde_json::to_string(&json!({
                "status":"measurement_registration_reviewed","registration_status":value["status"],
                "remote_writes":0,"write_authorized":false,"measurement_issued":false
            }))?
        );
        return Ok(());
    }
    // 原运行锁已退出。重新打开一组只读原件，在同一读取窗口守护发布前后。
    let window = Window::direct()?;
    let verified = with_archive(backend, result, sha, |archive, generation, check| {
        selected(backend, options, archive)?;
        rebuild(backend, archive, generation, output, |_, _, projected| {
            if projected != value {
                return Err("测量签收封口前原件或来源发生变化".into());
            }
            publish_verified(output, &value, || {
                check()?;
                window.finish(Ok(true))
            })?;
            let held = Inputs::hold_file(output)?;
            let source = document::read(output, backend, "测量来源")?;
            super::archive::canonical(&source)?;
            if source.value != value {
                return Err("终检前测量来源已变化".into());
            }
            Ok((held, source))
        })
    });
    let (held, source) = window.finish(verified)?;
    held.check()?;
    publish_new(&seal, &receipt(&source), "测量来源成功签收")?;
    println!(
        "{}",
        serde_json::to_string(&json!({
            "status":"measurement_bindings_published","result":binding(&source),"seal":seal,
            "measurement_sha256":value["measurement_sha256"],"remote_writes":0,"restore_qualified":false
        }))?
    );
    Ok(())
}

fn rebuild<T>(
    backend: &Path,
    archive: &Archive,
    generation: &Approved,
    output: &Path,
    visit: impl FnOnce(&Verified<'_>, &Document, Value) -> Result<T>,
) -> Result<T> {
    let directory = output.with_added_extension("observations");
    if directory.parent() != archive.result.path.parent() {
        return Err("续传测量观察不在原登记范围内".into());
    }
    let product = document::read(&directory.join("product.json"), backend, "测量产品终态观察")?;
    let result = with_materialized(
        backend,
        archive,
        generation,
        &directory,
        &product,
        |evidence, registration, copy| {
            require_target(backend, evidence)?;
            independent_path(evidence, output)?;
            independent_path(evidence, &directory)?;
            independent_path(evidence, &output.with_added_extension("published.json"))?;
            let dataset = measurement_dataset(backend, &evidence.backup.result)?;
            let review = &archive.review.value;
            let original = &review["original_bindings"];
            if binding(registration) != original["runtime_registration"]
                || binding(evidence.envelope) != review["reference_plan"]
                || binding(&evidence.backup_document) != original["backup_receipt"]
                || binding(&product) != copy["product_observation"]
                || product.raw != document::canonical_bytes(&product.value)?
            {
                return Err("测量观察、原备份、计划或运行登记变化".into());
            }
            let mut value = json!({
                "format_version":2,"kind":KIND,"reference_plan":review["reference_plan"],
                "target_plan":original["target_plan"],"backup_receipt":original["backup_receipt"],
                "runtime_registration":binding(registration),"manifest":review["manifest"],"dataset":dataset,
                "copy":copy,"source_export":evidence.arm.source_export(),
                "scope_id":evidence.reference_plan()["target"]["scope_id"],
                "generation":evidence.arm.observed_target().generation,
                "product_failure":product.value["product_failure"],
                "product_observed_at":product.value["product_observed_at"],
                "observations":product.value["observations"],
                "write_evidence":archive.result.value["copy"]["copy"]["writes"],
                "remote_writes":0,"restore_qualified":false
            });
            value["measurement_sha256"] = json!(document::hash(&value)?);
            visit(evidence, registration, value)
        },
    );
    finish(result, product.assert_unchanged())
}

// 单链接输出也可能来自发布后校验失败的尝试。只有全部终检完成才会生成独立签收。
fn receipt(source: &Document) -> Value {
    json!({
        "format_version":1,"kind":"interrupted-measurement-bindings-published",
        "result":binding(source),"continuation":source.value["copy"]["continuation"],
        "product_observation":source.value["copy"]["product_observation"]
    })
}

fn publication_guard(source: &Document) -> Result<Inputs> {
    let path = source.path.with_added_extension("published.json");
    let held = Inputs::open([source.path.clone(), path.clone()])?;
    let seal = document::read_native(&path, "测量来源成功签收")?;
    super::archive::canonical(source)?;
    super::archive::canonical(&seal)?;
    if seal.value != receipt(source)
        || held.file_digest(&source.path)?.sha256 != source.sha256()
        || held.file_digest(&path)?.sha256 != seal.sha256()
    {
        return Err("测量来源、续传或产品观察与成功签收不同".into());
    }
    held.check()?;
    Ok(held)
}

/// 静态重建由调用方的正式入口独立执行。本次仅沿两份签收绑定第五代，不读取业务后像。
pub(in crate::recovery) fn check_runtime_services(
    backend: &Path,
    source: &Document,
    owner: &dyn Fn() -> Result<()>,
) -> Result<()> {
    use crate::recovery::runtime::dataset_authority::reads;
    if reads::is_active() || reads::history::is_active() {
        return Err("测量服务短锁不允许嵌套读取窗口".into());
    }
    owner()?;
    let publication = publication_guard(source)?;
    let read = |descriptor: &Value| {
        document::bound_file(backend, descriptor, "测量服务来源").map(|(_, file)| file)
    };
    let result = read(&source.value["copy"]["continuation"])?;
    let seal = document::read(
        &result.path.with_added_extension("published.json"),
        backend,
        "续传成功签收",
    )?;
    let approval = read(&result.value["authority"])?;
    let review = read(&result.value["review"])?;
    let report = read(&result.value["observation"])?;
    let request = read(&report.value["request"])?;
    let reference = read(&request.value["reference_plan"])?;
    let begin = read(&report.value["observation"]["bindings"]["begin_receipt"])?;
    let files = [&result, &seal, &request, &reference, &begin];
    let held = Inputs::open(files.map(|file| file.path.clone()))?;
    for file in files {
        file.assert_unchanged()?;
    }
    super::archive::canonical(&result)?;
    super::archive::canonical(&seal)?;
    super::archive::check_publication(&result, &seal, &approval, &report, &review, &request)?;
    check_runtime_binding(source, &result, &review)?;
    let current = Approved::open(backend, &approval, &review, &report)?;
    let boundary = || {
        owner()?;
        publication.check_identities()?;
        held.check_identities()?;
        current.checkpoint()
    };
    let observed = current.runtime_services(backend, &reference, &begin, &boundary);
    let verified = finish(observed, current.finish());
    let verified = finish(verified, held.check());
    let verified = finish(verified, publication.check());
    finish(verified, owner())
}

fn check_runtime_binding(source: &Document, result: &Document, review: &Document) -> Result<()> {
    let value = &source.value;
    let original = &review.value["original_bindings"];
    if value["format_version"] != 2
        || value["kind"] != KIND
        || value["restore_qualified"] != false
        || value["copy"]["continuation"] != binding(result)
        || source.path.parent() != result.path.parent()
        || value["scope_id"] != review.value["scope"]
        || value["reference_plan"] != review.value["reference_plan"]
        || value["runtime_registration"] != original["runtime_registration"]
        || value["target_plan"] != original["target_plan"]
        || value["backup_receipt"] != original["backup_receipt"]
    {
        return Err("测量来源与第五代原登记、范围或续传结果不同".into());
    }
    Ok(())
}

/// 调用方已持有本次读取窗口。禁止以运行后的可变数据代替签发时的实像。
pub(in crate::recovery) fn verify_materialized<T>(
    backend: &Path,
    source: &Document,
    visit: impl FnOnce(&Verified<'_>, &Document) -> Result<T>,
) -> Result<T> {
    let held = publication_guard(source)?;
    let file = document::binding_shape(&source.value["copy"]["continuation"], "已封口续传结果")?;
    let result = with_archive(
        backend,
        &file.path,
        &file.sha256,
        |archive, generation, _| {
            if binding(&archive.result) != source.value["copy"]["continuation"] {
                return Err("测量来源与续传原件不符".into());
            }
            rebuild(
                backend,
                archive,
                generation,
                &source.path,
                |evidence, registration, value| {
                    if source.value != value || source.raw != document::canonical_bytes(&value)? {
                        return Err("测量来源、归档或首尾证据与完整重建不符".into());
                    }
                    visit(evidence, registration)
                },
            )
        },
    );
    finish(finish(result, source.assert_unchanged()), held.check())
}

#[cfg(test)]
#[path = "../../../../../tests/unit/recovery/inputs/measurement/resumed/publication.rs"]
mod tests;
