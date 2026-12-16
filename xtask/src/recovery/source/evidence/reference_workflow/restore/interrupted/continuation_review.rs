//! 从原 R2 备份、意图和本次现场派生待审范围。这里只生成数据，不创建续传账本。
use super::{
    Document, Original, Path, Result, Value,
    continuation_plan::{Evidence, Plan},
    continuation_run::validate_review,
    document::{self, binding, hash},
    json, path,
};
use crate::recovery::{
    clone::native::target_verify::guard::Inputs, inputs::inventory::HeldArtifacts,
};
use std::{collections::BTreeMap, fs};

pub(in crate::recovery) struct ReviewScope {
    original: Original,
    reference: Document,
    target: Document,
    backup: Document,
    manifest: Document,
    index: Document,
    files: Inputs,
    artifacts: HeldArtifacts,
    tasks: Value,
    sql: Value,
}

impl ReviewScope {
    pub(in crate::recovery) fn read(
        backend: &Path,
        report: &Document,
        output: &Path,
    ) -> Result<Self> {
        let read =
            |spec: &Value| document::bound_file(backend, spec, "续传审阅原件").map(|(_, f)| f);
        let input = read(&report.value["request"])?;
        let original = Original::read(backend, &input.value, output)?;
        let reference = read(&input.value["reference_plan"])?;
        let target = read(&input.value["target_plan"])?;
        let backup = read(&target.value["backup_receipt"])?;
        let result = &backup.value["result"];
        let manifest = read(&result["manifest"])?;
        let root = path(&result["backup_root"])?;
        let plan = &reference.value["reference_plan"];
        let work = path(&plan["work_dir"])?;
        absent(work)?;
        let sources = read(&target.value["candidate_sources"])?;
        if !crate::recovery::inputs::backup::direct::is_direct(&reference.value["source_export"])
            || result["source_export"] != reference.value["source_export"]
            || sources.value["source_export"] != reference.value["source_export"]
            || target.value["reference_plan_sha256"] != hash(&reference.value)?
            || report.value["observation"]["writes"] != original.writes
            || report.value["observation"]["manifest"] != binding(&manifest)
            || input.value["execution_root"] != json!(original.execution)
        {
            return Err("审阅原计划、来源导出、原始意图或备份清单不符".into());
        }
        let files = Inputs::open(
            [&input, &reference, &target, &backup, &manifest, &sources]
                .map(|file| file.path.clone()),
        )?;
        let artifacts = HeldArtifacts::open(root, &manifest.value)?;
        let index = document::read(
            &root.join("objects/uploads/index.json"),
            backend,
            "原上传索引",
        )?;
        let tasks = super::super::model::resources(
            &json!({"plan":plan,"root":root,"manifest":manifest.value}),
        )?;
        let sql = sql_evidence(backend, work, &original.writes)?;
        sources.assert_unchanged()?;
        input.assert_unchanged()?;
        let scope = Self {
            original,
            reference,
            target,
            backup,
            manifest,
            index,
            files,
            artifacts,
            tasks,
            sql,
        };
        scope.original.check(false)?;
        Ok(scope)
    }

    pub(in crate::recovery) fn finish(&self) -> Result<()> {
        let work = path(&self.reference.value["reference_plan"]["work_dir"])?;
        absent(work)?;
        self.original.check(false)?;
        self.files.check()?;
        for file in [
            &self.reference,
            &self.target,
            &self.backup,
            &self.manifest,
            &self.index,
        ] {
            file.assert_unchanged()?;
        }
        self.artifacts.check_end()?;
        absent(work)
    }

    pub(in crate::recovery) fn derive(
        &self,
        report: &Document,
        report_sha256: &str,
        current: &Value,
    ) -> Result<Value> {
        let plan = &self.reference.value["reference_plan"];
        let old = &report.value["observation"];
        let image = json!({"databases":current["inventory"]["observations"],"objects":current["objects"],"redis":current["redis"]});
        // 原摘要只标识原初始化。第五代的独立签收和实时进程由上层单独核验。
        let historical = &old["observed"]["state"];
        let original = &self.original.failed.value;
        let bindings = json!({"target_side":self.target.value["target_side"],"target_plan":binding(&self.target),
            "backup_receipt":binding(&self.backup),"record":original["record"],
            "begin_receipt":original["begin_receipt"],"runtime_registration":original["runtime_registration"]});
        let proof = Evidence {
            plan,
            manifest: &self.manifest,
            bindings: &bindings,
            failed: &self.original.failed,
            writes: &self.original.writes,
            report,
            report_sha256,
            current_summary: historical,
            current_image: &image,
        };
        let claims = Plan::derive(&proof, &self.tasks)?;
        let registered = claims.registration();
        let remaining = claims.remaining(path(&registered["directory"])?, registered)?;
        if current["tasks_sha256"] != registered["ordered_tasks_sha256"]
            || current["binding"]["target_plan"] != binding(&self.target)
            || current["binding"]["report"] != binding(report)
        {
            return Err("审阅现场未绑定同一组原任务、计划或观察".into());
        }
        let rows = pending(&self.index.value, remaining)?;
        let mut review = json!({"kind":"p16-r2-object-reconciliation-review","format_version":1,
            "ready_for_execution":false,"remote_writes":0,"scope":registered["scope_id"],
            "operation":"conditional_create_missing_objects_only","if_none_match":"*",
            "preserved_objects":39,"old_failed":binding(&self.original.failed),
            "observation_request":report.value["request"],"observation":binding(report),
            "manifest":binding(&self.manifest),"upload_index":binding(&self.index),"original_bindings":bindings,
            "generation_sha256":historical["generation_sha256"],"image_sha256":historical["image_sha256"],
            "four_sql_evidence":self.sql,"pending":rows});
        validate_review(
            &review,
            registered,
            historical,
            &plan["source"]["scope_id"],
            &self.index.value,
            remaining,
        )?;
        // 只复用旧版的范围验证。磁盘上的新结构不可直接送入首代执行器。
        review["format_version"] = json!(2);
        review["registration"] = registered.clone();
        review["pending_sha256"] = json!(hash(&review["pending"])?);
        review["reference_plan"] = binding(&self.reference);
        review["source_scope"] = plan["source"]["scope_id"].clone();
        review["source_export_sha256"] = json!(hash(&self.reference.value["source_export"])?);
        review["pending_count"] = json!(rows.len());
        Ok(review)
    }
}

pub(super) fn absent(work: &Path) -> Result<()> {
    match fs::symlink_metadata(work.with_added_extension("continuation")) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error.into()),
        Ok(_) => Err("已有续传账本或残留，禁止再次规划".into()),
    }
}

pub(super) fn sql_evidence(backend: &Path, work: &Path, writes: &Value) -> Result<Value> {
    let mut results = BTreeMap::new();
    for entry in fs::read_dir(work)? {
        let path = entry?.path();
        let name = path
            .file_name()
            .and_then(|v| v.to_str())
            .ok_or("原工作目录成员名无效")?;
        if name.starts_with("restore-mysql-") && name.ends_with(".diagnostic.json") {
            let file = document::read(&path, backend, "原四库诊断")?;
            if file.value["status"] != "exited_zero"
                || file.value["returncode"] != 0
                || results.insert(file.sha256(), file).is_some()
            {
                return Err("原库结果不完整或重复".into());
            }
        }
    }
    let mut rows = Vec::new();
    for item in document::array(&writes["bindings"], "原写入配对")?
        .iter()
        .take(4)
    {
        let sha = document::text(&item["diagnostic_sha256"], "原库诊断摘要")?;
        let file = results.remove(sha).ok_or("缺少同一原写入意图的 SQL 诊断")?;
        if file.value["intent"]["sha256"] != item["intent_sha256"] {
            return Err("原库意图与成功诊断不同".into());
        }
        rows.push(binding(&file));
    }
    if !results.is_empty() || rows.len() != 4 {
        return Err("原四库证据数量不同".into());
    }
    Ok(Value::Array(rows))
}

fn pending(index: &Value, tasks: &[Value]) -> Result<Vec<Value>> {
    let all = document::array(&index["entries"], "原上传索引")?;
    if all.len() != 256 || tasks.len() != 217 {
        return Err("只允许保留前 39 项、审阅其余 217 项".into());
    }
    let mut rows = Vec::with_capacity(217);
    for (i, (entry, task)) in all[39..].iter().zip(tasks).enumerate() {
        document::digest(&entry["sha256"], "原对象摘要")?;
        if task["bucket"] != "uploads"
            || task["relative"] != entry["file"]
            || entry["bytes"].as_u64().is_none()
            || entry["content_type"] != task["metadata"]["ContentType"]
        {
            return Err("原上传索引与续传目标、字节或元数据不同".into());
        }
        rows.push(
            json!({"ordinal":i+40,"bucket":task["bucket"],"target_key":task["key"],
            "source_key":entry["key"],"backup_file":entry["file"],"bytes":entry["bytes"],
            "sha256":entry["sha256"],"content_type":entry["content_type"]}),
        );
    }
    Ok(rows)
}

#[cfg(test)]
#[path = "../../../../../../../tests/unit/recovery/source/evidence/reference_workflow/restore/interrupted/continuation_review.rs"]
mod tests;
