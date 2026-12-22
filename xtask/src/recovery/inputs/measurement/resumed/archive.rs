//! 只读归档。独立结果摘要与已批准的第五代限定同一轮续传，不重领批准或重放写入。
//! 完整原备份、实像内容和产品失败仍由外层原控制器在其核验窗口内交叉检查。
use super::{
    AfterImage, Document, Path, Result, Sealed, Value, binding, document,
    fifth::approved::{PINS, check_originals},
    json,
};
use crate::recovery::{
    clone::native::{
        resources::common,
        target_verify::{
            guard::{HeldSourceTree, Inputs},
            tree,
        },
    },
    inputs::measurement::intents,
    source::evidence::reference_workflow::{response_identity, restore_resources},
};
use std::{collections::BTreeSet, fs, path::PathBuf};

pub(in crate::recovery) struct Archive {
    pub(in crate::recovery) result: Document,
    pub(in crate::recovery) seal: Document,
    pub(in crate::recovery) approval: Document,
    pub(in crate::recovery) report: Document,
    pub(in crate::recovery) request: Document,
    pub(in crate::recovery) review: Document,
    pub(in crate::recovery) ledger: Document,
    pub(in crate::recovery) before: Document,
    pub(in crate::recovery) after: Document,
    pub(in crate::recovery) ordered: Value,
    backend: PathBuf,
    files: Inputs,
    parent: Inputs,
    evidence: Tree,
    writes: Tree,
}

impl Archive {
    pub(in crate::recovery) fn open(
        backend: &Path,
        result_path: &Path,
        sha256: &str,
    ) -> Result<Self> {
        document::digest(&json!(sha256), "独立续传结果原始摘要")?;
        let path = common::common_file(backend, result_path, "续传结果")?;
        let root = path.parent().ok_or("续传文件没有父目录")?;
        let parent = Inputs::directory(root)?;
        let result = read(backend, &path)?;
        if result.sha256() != sha256 {
            return Err("续传结果与独立原始字节摘要不符".into());
        }
        let seal = read(backend, &path.with_added_extension("published.json"))?;
        let sibling = |descriptor: &Value, label: &str| -> Result<Document> {
            let spec = document::binding_shape(descriptor, label)?;
            if spec.path.parent() != Some(root) {
                return Err(format!("{label}不在原续传结果同级").into());
            }
            Ok(document::bound_file(backend, descriptor, label)?.1)
        };
        let approval = sibling(&result.value["authority"], "原精确批准")?;
        let report = sibling(&result.value["observation"], "中断观察")?;
        let review = sibling(&result.value["review"], "第五代审阅")?;
        check_originals(&approval, &review, &report, &PINS)?;
        canonical(&review)?;
        canonical(&report)?;
        let bound = |descriptor: &Value, label: &str| {
            document::bound_file(backend, descriptor, label).map(|(_, d)| d)
        };
        let request = bound(&report.value["request"], "原观察请求")?;
        check_publication(&result, &seal, &approval, &report, &review, &request)?;
        let reference = bound(&request.value["reference_plan"], "原参考计划")?;
        let target = bound(&request.value["target_plan"], "原独立目标")?;
        let backup = bound(&target.value["backup_receipt"], "原备份签收")?;
        let manifest = bound(&backup.value["result"]["manifest"], "原备份清单")?;
        let plan = &reference.value["reference_plan"];
        let work = Path::new(document::text(&plan["work_dir"], "原工作目录")?);
        let backup_root = Path::new(document::text(
            &backup.value["result"]["backup_root"],
            "原备份根目录",
        )?);
        if !work.is_absolute()
            || work.parent() != Some(root)
            || binding(&reference) != review.value["reference_plan"]
            || target.value["reference_plan_sha256"] != document::hash(&reference.value)?
            || binding(&manifest) != review.value["manifest"]
            || manifest.path != backup_root.join("manifest.json")
            || target.value["backup_receipt"] != review.value["original_bindings"]["backup_receipt"]
            || request.value["target_plan"] != review.value["original_bindings"]["target_plan"]
            || request.value["failed"] != review.value["old_failed"]
            || request.value["runtime_registration"]
                != review.value["original_bindings"]["runtime_registration"]
        {
            return Err("续传观察、原计划、备份、运行登记或工作目录不同".into());
        }
        let originals = [
            &result, &seal, &approval, &report, &request, &review, &reference, &target, &backup,
            &manifest,
        ];
        let files = Inputs::open(originals.map(|d| d.path.clone()))?;
        for file in originals {
            file.assert_unchanged()?;
        }
        let data = &result.value["copy"]["copy"]["observed"];
        let writes = Tree::open(backend, work.with_added_extension("continuation"))?;
        let ledger = read(backend, &writes.root.join("registration.json"))?;
        let ordered =
            restore_resources(&json!({"plan":plan,"root":backup_root,"manifest":manifest.value}))?;
        let (expected, order) = intents::expected(
            backend,
            plan,
            &manifest.value,
            backup_root,
            Path::new(document::text(
                &request.value["execution_root"],
                "原执行目录",
            )?),
        )?;
        let evidence = Tree::open(backend, path.with_added_extension("continuation-evidence"))?;
        let (before, after) = evidence.images(backend, data, &review.value)?;
        let registered = &ledger.value;
        if *registered != review.value["registration"]
            || registered["plan_sha256"] != document::hash(plan)?
            || registered["directory"] != json!(writes.root)
            || registered["scope_id"] != plan["target"]["scope_id"]
            || registered["report"] != binding(&report)
            || registered["manifest"] != binding(&manifest)
            || registered["bindings"] != review.value["original_bindings"]
            || registered["failed"] != request.value["failed"]
            || data["ledger_sha256"] != document::hash(&writes.inventory)?
            || expected.len() != 260
            || order.len() != 260
        {
            return Err("原审阅、工作账本、独立备份或原任务登记不同".into());
        }
        let remaining = tasks(registered, &ordered)?;
        let rows = provisionals(data, &ledger, &writes.inventory)?;
        let pending = document::array(&review.value["pending"], "签收的对象清单")?;
        let mut used = BTreeSet::new();
        for (index, (task, record)) in remaining.iter().zip(rows).enumerate() {
            let key = &order[index + 43];
            let intent = expected.get(key).ok_or("原对象写入意图不存在")?;
            let row = pending.get(index).ok_or("批准清单缺少原对象")?;
            if row["ordinal"] != index + 40
                || row["target_key"] != task["key"]
                || row["bucket"] != task["bucket"]
                || row["backup_file"] != task["relative"]
                || row["content_type"] != task["metadata"]["ContentType"]
                || row["bytes"] != intent["expected"]["bytes"]
                || row["sha256"] != intent["expected"]["sha256"]
            {
                return Err("批准对象与原备份、目标或载荷不同".into());
            }
            let files = Write::read(backend, &writes.root, index + 40, record)?;
            files.check(index + 40, &ledger, task, intent)?;
            if !used.insert(files.intent.path) {
                return Err("续传账本重复使用对象写入凭据".into());
            }
        }
        let archive = Self {
            result,
            seal,
            approval,
            report,
            request,
            review,
            ledger,
            before,
            after,
            ordered,
            backend: backend.to_path_buf(),
            files,
            parent,
            evidence,
            writes,
        };
        archive.finish()?;
        Ok(archive)
    }

    /// registration 和 expected 必须分别来自原 Plan::derive 与完整后像独立投影。
    pub(in crate::recovery) fn sealed<'a>(
        &'a self,
        registration: &'a Value,
        expected: &'a Value,
    ) -> Sealed<'a> {
        Sealed {
            result: &self.result,
            seal: &self.seal,
            approval: &self.approval,
            report: &self.report,
            review: &self.review,
            ledger: &self.ledger,
            registration,
            inventory: &self.writes.inventory,
            after: AfterImage {
                file: &self.after,
                expected,
            },
        }
    }

    pub(in crate::recovery) fn checkpoint(&self) -> Result<()> {
        self.parent.check_identities()?;
        self.files.check_identities()?;
        self.writes.checkpoint()?;
        self.evidence.checkpoint()?;
        self.parent.check_identities()
    }

    pub(in crate::recovery) fn finish(&self) -> Result<()> {
        self.parent.check()?;
        self.files.check()?;
        self.writes.finish(&self.backend)?;
        self.evidence.finish(&self.backend)?;
        self.files.check_identities()?;
        self.parent.check()
    }
}

fn read(backend: &Path, path: &Path) -> Result<Document> {
    let doc = document::read(path, backend, "续传归档原件")?;
    canonical(&doc)?;
    Ok(doc)
}

pub(super) fn canonical(doc: &Document) -> Result<()> {
    if doc.raw != document::canonical_bytes(&doc.value)?
        || common::link_count_for(&doc.path, &fs::symlink_metadata(&doc.path)?)? != 1
    {
        return Err("续传归档生成件不是唯一的原规范文件".into());
    }
    Ok(())
}

pub(super) fn check_publication(
    result: &Document,
    seal: &Document,
    approval: &Document,
    report: &Document,
    review: &Document,
    request: &Document,
) -> Result<()> {
    let data = &result.value["copy"]["copy"]["observed"];
    let mut copy = report.value["observation"].clone();
    document::object(&copy, "原观察结果")?;
    copy["observed"] = data.clone();
    if seal.path != result.path.with_added_extension("published.json")
        || result.path.parent()
            != Path::new(document::text(
                &request.value["controller"]["log"]["path"],
                "原终止日志",
            )?)
            .parent()
        || seal.value
            != json!({"format_version":1,"kind":"interrupted-copy-object-continuation-published",
            "result":binding(result),"authority":binding(approval)})
        || result.value
            != json!({"format_version":1,"kind":"interrupted-copy-object-continuation-result",
            "authority":binding(approval),"observation":binding(report),"review":binding(review),
            "restore_qualified":false,"measurement_qualified":false,"automatic_retry_permitted":false,
            "copy":{"format_version":1,"kind":"interrupted-measurement-object-continuation",
                    "observation":binding(report),"review":binding(review),"copy":copy,"product_updated":false,
                    "restore_qualified":false,"measurement_qualified":false,"automatic_retry_permitted":false}})
        || report.value["request"] != binding(request)
        || report.value["controller"] != request.value["controller"]
        || request.value["format_version"] != 1
        || request.value["kind"] != "observe-interrupted-copy"
        || review.value["observation_request"] != binding(request)
        || review.value["if_none_match"] != "*"
        || review.value["pending_count"] != 217
        || document::array(&review.value["pending"], "原续传清单")?.len() != 217
        || review.value["pending_sha256"] != document::hash(&review.value["pending"])?
        || data["preserved_objects"] != 39
        || data["conditional_creates"] != 217
    {
        return Err("续传结果未保留原失败、批准、观察、签收或 39+217 范围".into());
    }
    document::exact(
        data,
        &[
            "before",
            "after",
            "provisional",
            "ledger_sha256",
            "evidence_sha256",
            "preserved_objects",
            "conditional_creates",
        ],
        "续传观察",
    )?;
    Ok(())
}

struct Tree {
    root: PathBuf,
    inventory: Value,
    held: HeldSourceTree,
}

impl Tree {
    fn open(backend: &Path, root: PathBuf) -> Result<Self> {
        let inventory = tree::snapshot(backend, &root, false)?;
        let held = HeldSourceTree::open(&root, tree::files(&root, &inventory)?, &[])?;
        held.check_archive_paths()?;
        tree::check_members(&root, &inventory)?;
        let tree = Self {
            root,
            inventory,
            held,
        };
        tree.checkpoint()?;
        Ok(tree)
    }

    fn checkpoint(&self) -> Result<()> {
        // 目录原路径、每个名字、类型和大小逐次枚举，文件身份及链接数通过禁止写删的同一句柄核对。
        self.held.checkpoint()
    }

    fn finish(&self, backend: &Path) -> Result<()> {
        self.held.check_archive_paths()?;
        if tree::snapshot(backend, &self.root, false)? != self.inventory {
            return Err("续传归档成员、文件类型、字节数或摘要变化".into());
        }
        self.held.check_archive_paths()
    }

    fn images(&self, backend: &Path, data: &Value, review: &Value) -> Result<(Document, Document)> {
        let before_dir = self.root.join("before");
        let after_dir = self.root.join("restore-candidate-after");
        let before = read(backend, &before_dir.join("image.json"))?;
        let after = read(backend, &after_dir.join("image.json"))?;
        if data["evidence_sha256"] != document::hash(&self.inventory)?
            || document::array(&self.inventory, "续传像目录")?
                .iter()
                .any(|entry| {
                    let Some(path) = entry["path"].as_str() else {
                        return true;
                    };
                    !matches!(
                        path.split('/').next(),
                        Some("before" | "restore-candidate-after")
                    ) || path.ends_with(".pending")
                        || path.ends_with("/failure.json")
                        || path.ends_with("/initialize.lock")
                })
            || data["before"]
                != json!({"resource_image":binding(&before),"absent":null,
            "files_sha256":document::hash(&tree::snapshot(backend,&before_dir,false)?)?})
            || data["after"] != binding(&after)
        {
            return Err("原续传前后像目录、签收或阶段状态不符".into());
        }
        let current = &review["current"]["image"];
        let original = json!({"databases":current["inventory"]["observations"],"objects":current["objects"],"redis":current["redis"]});
        let expected = document::hash(&after.value["image"])?;
        if before.value["image"] != original || review["image_sha256"] != document::hash(&original)?
        {
            return Err("续传前像未绑定原四库、五桶、前 39 项和已确认标记".into());
        }
        for (doc, phase, count, complete) in [
            (&before, "failure-after", 39, false),
            (&after, "after", 256, true),
        ] {
            let image = &doc.value;
            let folder = doc.path.parent().ok_or("续传像无父目录")?;
            let check = |path: PathBuf, descriptor: &Value| -> Result<()> {
                let recorded = document::binding_shape(descriptor, "续传像原件")?;
                if recorded.path != path || binding(&read(backend, &recorded.path)?) != *descriptor
                {
                    return Err("续传像的库存、对象或最终 HEAD 签收不同".into());
                }
                Ok(())
            };
            let receipts = document::array(&image["object_observations"], "有序对象实物")?;
            if image["format_version"] != 1
                || image["kind"] != "restore-reference-resource-image"
                || image["phase"] != phase
                || image["matches_expected"] != complete
                || image["expected_sha256"] != expected
                || image["target_plan"] != review["original_bindings"]["target_plan"]
                || receipts.len() != count + 1
            {
                return Err("续传阶段、目标绑定或实物数量不符".into());
            }
            check(folder.join("inventory/inventory.json"), &image["inventory"])?;
            for (index, receipt) in receipts[..count].iter().enumerate() {
                check(
                    folder.join(format!("object-uploads-{index}/observation.json")),
                    receipt,
                )?;
            }
            check(folder.join("object-heads/verified.json"), &receipts[count])?;
        }
        Ok((before, after))
    }
}

pub(in crate::recovery::inputs) fn tasks<'a>(
    registration: &Value,
    ordered: &'a Value,
) -> Result<&'a [Value]> {
    let all = document::array(ordered, "原任务")?;
    if all.len() != 260
        || registration["format_version"] != 1
        || registration["kind"] != "interrupted-copy-object-continuation"
        || registration["ordered_tasks_sha256"] != document::hash(ordered)?
        || registration["remaining_sha256"] != document::hash(&json!(&all[43..]))?
        || registration["reconciled_object"] != 39
        || registration["first_object"] != 40
        || registration["last_object"] != 256
        || registration["operation"] != "put-if-absent"
        || registration["automatic_retry_permitted"] != false
    {
        return Err("归档必须唯一对应原备份中第 40 至 256 项条件创建".into());
    }
    Ok(&all[43..])
}

fn provisionals<'a>(data: &'a Value, ledger: &Document, inventory: &Value) -> Result<&'a [Value]> {
    let provisional = &data["provisional"];
    let rows = document::array(&provisional["objects"], "续传临时签收")?;
    let entries = document::array(inventory, "续传账本完整成员")?;
    if rows.len() != 217
        || entries.len() != 1 + 4 * 217
        || entries.iter().any(|entry| entry["type"] != "file")
        || *provisional
            != json!({"kind":"continuation-objects-provisional","format_version":1,
            "registration":binding(ledger),"objects":rows,"copy_complete":false,
            "restore_qualified":false,"measurement_qualified":false,"automatic_retry_permitted":false})
    {
        return Err("续传登记或 217 组声明、意图、诊断与临时签收不完整".into());
    }
    Ok(rows)
}

pub(in crate::recovery::inputs) struct Write {
    claim: Document,
    intent: Document,
    diagnostic: Document,
    provisional: Document,
}

impl Write {
    pub(in crate::recovery::inputs) fn read(
        backend: &Path,
        root: &Path,
        ordinal: usize,
        record: &Value,
    ) -> Result<Self> {
        let provisional = read(
            backend,
            &root.join(format!("provisional-{ordinal:03}.json")),
        )?;
        if *record != binding(&provisional) {
            return Err("原续传结果对象顺序或临时签收发生变化".into());
        }
        let descriptor = document::binding_shape(&provisional.value["intent"], "条件写入意图")?;
        let name = descriptor
            .path
            .file_name()
            .and_then(|name| name.to_str())
            .ok_or("条件写入名称无效")?;
        if intents::parse_name(name)?.1.is_some() || descriptor.path != root.join(name) {
            return Err("条件写入文件名或位置非法".into());
        }
        let claim = read(backend, &root.join(format!("claim-{ordinal:03}.json")))?;
        let intent = read(backend, &descriptor.path)?;
        let diagnostic = read(backend, &descriptor.path.with_extension("diagnostic.json"))?;
        Ok(Self {
            claim,
            intent,
            diagnostic,
            provisional,
        })
    }

    pub(in crate::recovery::inputs) fn check(
        &self,
        ordinal: usize,
        ledger: &Document,
        task: &Value,
        expected: &Value,
    ) -> Result<()> {
        let response = response_identity(&self.provisional.value["response"])
            .ok_or("续传创建响应缺少原对象身份")?;
        if !(40..=256).contains(&ordinal)
            || task["kind"] != "object"
            || task["bucket"] != "uploads"
            || self.claim.value
                != json!({"format_version":1,"kind":"continuation-object-claim",
                "ordinal":ordinal,"registration":binding(ledger),"task_sha256":document::hash(task)?,
                "operation":"put-if-absent","automatic_retry_permitted":false})
            || self.intent.value != *expected
            || expected["kind"] != "ryframe-native-s3-put-if-absent-intent"
            || expected["scope_id"] != ledger.value["scope_id"]
            || ["bucket", "key", "metadata"]
                .iter()
                .any(|&field| task[field] != expected[field])
            || self.diagnostic.value
                != json!({"format_version":1,"request_file":self.intent.path,
                "outcome":"created_unverified","returncode":null,"error_type":null,
                "remote_write_may_have_occurred":true,"automatic_retry_permitted":false})
            || self.provisional.value
                != json!({"format_version":1,"kind":"continuation-object-provisional",
                "ordinal":ordinal,"claim":binding(&self.claim),"intent":binding(&self.intent),
                "diagnostic":binding(&self.diagnostic),"response":response,
                "status":"created_unverified","automatic_retry_permitted":false})
        {
            return Err(format!("第 {ordinal} 项与原任务、意图、诊断或临时签收不同").into());
        }
        Ok(())
    }
}

#[cfg(test)]
#[path = "../../../../../tests/unit/recovery/inputs/measurement/resumed/archive.rs"]
mod tests;
