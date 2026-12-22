//! 独立测量 R2 二次中断的离线观察。只证明账本前缀，不能代替服务现场对账。
use crate::{
    Result,
    recovery::{
        clone::native::{
            resources::common,
            target_verify::{
                guard::{HeldSourceTree, Inputs},
                tree,
            },
        },
        inputs::{
            document::{self, Document, binding},
            inventory::{self, HeldArtifacts},
            measurement::{
                intents,
                resumed::{
                    archive,
                    fifth::approved::{PINS, check_originals},
                    finish,
                },
            },
        },
        source::evidence::reference_workflow::restore_resources,
    },
};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
    time::SystemTime,
};

const LEDGER: &str = "94a4481f97e3e803d49ad0f97e5a6496eb2aaf63e3f441ad56076e4855fbda41";
const EVIDENCE: &str = "ff91102585799e529f8d08a32a20e01f88fc43da1906f64bc85b0981d67a614d";
const REGISTRATION: &str = "bea56d2bd27d8c02995462bd02f466ccf651f4a5706e4a0677738750c8e98165";
const CLAIM: &str = "ed9f21e7b919e767db84ee8c48f973e16b3e71ab46c0788ab3d2eac8e5d0b7dc";
const MANIFEST: &str = "3df9d46ebd075655663f5844b4b98edcc063e1dd985a1d1fa0178650bd5a78b0";
const TASKS: &str = "90c03caf9241cf1e0c0369f79b6b4e2475870a47aafca63c1ec7937038363959";
const IMAGE: &str = "a0fe6df335f4ba12c8f89a28d7378ab22bc35c630a5f78a921a2dd8c6e19e2a8";
const OUTPUT: &str = "r2-resume-v2-r4.json";
const MEMBERS: usize = 1 + 38 * 4 + 1;

pub(in crate::recovery) fn inspect(backend: &Path, directory: &Path) -> Result<Value> {
    let directory = common::local_directory(backend, directory, "原续传账本")?;
    let root = backend.join(".local-tests").join("p16r4");
    if directory != root.join("restore-work-r2-a.continuation") {
        return Err("中断账本不属于原独立测量副本".into());
    }
    let mut originals = Originals {
        backend,
        guards: vec![Inputs::directory(&root)?],
    };
    let evidence = root
        .join(OUTPUT)
        .with_added_extension("continuation-evidence");
    unpublished(&root)?;
    let result = with_tree(backend, &directory, LEDGER, MEMBERS, || {
        with_tree(backend, &evidence, EVIDENCE, 991, || {
            originals.verify(&root, &directory, &evidence)
        })
    });
    finish(
        finish(result, originals.guards.iter().try_for_each(Inputs::check)),
        unpublished(&root),
    )?;
    Ok(observed())
}

fn unpublished(root: &Path) -> Result<()> {
    for entry in fs::read_dir(root)? {
        let name = entry?.file_name();
        let name = name
            .to_str()
            .ok_or("测量目录成员名称无效")?
            .to_ascii_lowercase();
        if name.contains(OUTPUT) && name != "r2-resume-v2-r4.json.continuation-evidence" {
            return Err("原续传出现额外输出，不能按同一中断点判读".into());
        }
    }
    Ok(())
}

fn with_tree(
    backend: &Path,
    root: &Path,
    pin: &str,
    count: usize,
    run: impl FnOnce() -> Result<()>,
) -> Result<()> {
    let inventory = tree::snapshot(backend, root, false)?;
    if document::array(&inventory, "中断原件目录")?.len() != count
        || document::hash(&inventory)? != pin
    {
        return Err("中断原件的成员、类型、长度或摘要与封存前缀不符".into());
    }
    let held = HeldSourceTree::open(root, tree::files(root, &inventory)?, &[])?;
    held.check_archive_paths()?;
    tree::check_members(root, &inventory)?;
    held.checkpoint()?;
    let end = || -> Result<()> {
        held.check_archive_paths()?;
        if tree::snapshot(backend, root, false)? != inventory {
            return Err("中断原件在读窗内改变".into());
        }
        held.checkpoint()
    };
    finish(run(), end())
}

struct Originals<'a> {
    backend: &'a Path,
    guards: Vec<Inputs>,
}

impl Originals<'_> {
    fn read(&mut self, path: &Path) -> Result<Document> {
        common::common_file(self.backend, path, "原件")?;
        self.guards.push(Inputs::open([path.to_owned()])?);
        if common::link_count_for(path, &fs::symlink_metadata(path)?)? != 1 {
            return Err("中断凭据存在额外链接".into());
        }
        document::read(path, self.backend, "原中断凭据")
    }

    fn bound(&mut self, descriptor: &Value) -> Result<Document> {
        let file = document::binding_shape(descriptor, "原绑定")?;
        let doc = self.read(&file.path)?;
        if binding(&doc) != *descriptor {
            return Err("原件路径、字节数或摘要不符".into());
        }
        Ok(doc)
    }

    fn verify(&mut self, root: &Path, directory: &Path, evidence: &Path) -> Result<()> {
        let approval = self.read(&root.join("r2-approval-v2-r1.json"))?;
        let review = self.read(&root.join("r2-review-v2-r1.json"))?;
        let report = self.read(&root.join("r2-observe-result-r2.json"))?;
        check_originals(&approval, &review, &report, &PINS)?;
        let review = &review.value;
        let request = self.bound(&report.value["request"])?;
        let request = &request.value;
        let reference = self.bound(&request["reference_plan"])?;
        let target = self.bound(&request["target_plan"])?;
        let backup = self.bound(&target.value["backup_receipt"])?;
        let manifest = self.bound(&backup.value["result"]["manifest"])?;
        let execution = Path::new(document::text(&request["execution_root"], "原执行目录")?);
        let backup_root = Path::new(document::text(
            &backup.value["result"]["backup_root"],
            "原备份目录",
        )?);
        let plan = &reference.value["reference_plan"];
        let work = Path::new(document::text(&plan["work_dir"], "原工作目录")?);
        let ledger = self.read(&directory.join("registration.json"))?;
        let registered = &ledger.value;
        if ledger.sha256() != REGISTRATION
            || manifest.sha256() != MANIFEST
            || work.with_added_extension("continuation") != directory
            || registered["directory"] != json!(directory)
            || registered["scope_id"] != "fixture-candidate-v1p16r4"
            || registered["scope_id"] != plan["target"]["scope_id"]
            || registered["plan_sha256"] != document::hash(plan)?
            || registered["ordered_tasks_sha256"] != TASKS
            || *registered != review["registration"]
            || registered["bindings"] != review["original_bindings"]
            || registered["report"] != binding(&report)
            || registered["manifest"] != binding(&manifest)
            || registered["failed"] != request["failed"]
            || request["failed"] != review["old_failed"]
            || request["runtime_registration"] != registered["bindings"]["runtime_registration"]
            || binding(&target) != registered["bindings"]["target_plan"]
            || binding(&backup) != registered["bindings"]["backup_receipt"]
            || binding(&reference) != review["reference_plan"]
            || target.value["reference_plan_sha256"] != document::hash(&reference.value)?
            || manifest.path != backup_root.join("manifest.json")
            || !execution.is_absolute()
        {
            return Err("原审阅、登记、任务、失败件、目标或备份身份不一致".into());
        }
        self.failure(registered, work)?;
        check_before(self.backend, evidence, review)?;
        inventory::validate(plan, &manifest.value)?;
        let held = HeldArtifacts::open(backup_root, &manifest.value)?;
        let mut verify = || -> Result<()> {
            let ordered = restore_resources(
                &json!({"plan":plan,"root":backup_root,"manifest":manifest.value}),
            )?;
            let tasks = archive::tasks(registered, &ordered)?;
            let (expected, order) =
                intents::expected(self.backend, plan, &manifest.value, backup_root, execution)?;
            if expected.len() != 260 || order.len() != 260 {
                return Err("原任务未覆盖四库和 256 个对象".into());
            }
            self.databases(work, review, &expected)?;
            check_objects(
                self.backend,
                directory,
                &ledger,
                review,
                tasks,
                &expected,
                &order,
            )
        };
        finish(verify(), held.check_end())
    }

    fn failure(&mut self, registered: &Value, work: &Path) -> Result<()> {
        let failed = self.bound(&registered["failed"])?;
        if failed.path != work.join("restore-candidate.json")
            || failed.value["command"] != "restore"
            || failed.value["status"] != "failed"
            || failed.value["target_side"] != "candidate"
            || failed.value["plan_sha256"] != registered["plan_sha256"]
        {
            return Err("原恢复失败件不符".into());
        }
        for key in [
            "runtime_registration",
            "record",
            "begin_receipt",
            "target_plan",
            "backup_receipt",
        ] {
            if failed.value[key] != registered["bindings"][key] {
                return Err("失败件与原登记的绑定不符".into());
            }
            if !matches!(key, "target_plan" | "backup_receipt") {
                self.bound(&failed.value[key])?;
            }
        }
        Ok(())
    }

    fn databases(
        &mut self,
        work: &Path,
        review: &Value,
        expected: &BTreeMap<Key, Value>,
    ) -> Result<()> {
        let mut keys = BTreeSet::new();
        for entry in document::array(&review["four_sql_evidence"], "原四库命令")? {
            let diagnostic = self.bound(entry)?;
            let intent = self.bound(&diagnostic.value["intent"])?;
            let key = (
                String::new(),
                document::text(&intent.value["target_key"], "原目标库")?.to_owned(),
            );
            if intent.path.parent() != Some(work)
                || diagnostic.path.parent() != Some(work)
                || expected.get(&key) != Some(&intent.value)
                || !keys.insert(key)
                || diagnostic.value
                    != json!({"format_version":1,"kind":"restore-reference-mysql-diagnostic",
                "intent":binding(&intent),"output_policy":"status_only","remote_write_may_have_occurred":true,
                "automatic_retry_permitted":false,"error_type":null,"returncode":0,"status":"exited_zero"})
            {
                return Err("原四库意图、诊断或目标身份不符".into());
            }
        }
        if keys.len() != 4 {
            return Err("原独立副本未覆盖四个目标库".into());
        }
        Ok(())
    }
}

type Key = (String, String);

fn check_before(backend: &Path, evidence: &Path, review: &Value) -> Result<()> {
    let root = evidence.join("before");
    let before = document::read(&root.join("image.json"), backend, "续传前像")?;
    let image = &before.value;
    let current = &review["current"]["image"];
    let original = json!({"databases":current["inventory"]["observations"],"objects":current["objects"],"redis":current["redis"]});
    let observations = document::array(&image["object_observations"], "前像对象")?;
    if before.sha256() != IMAGE
        || image["image"] != original
        || review["image_sha256"] != document::hash(&original)?
        || document::object(&original["databases"], "原四库")?.len() != 4
        || document::object(&original["objects"], "原五桶")?.len() != 5
        || image["kind"] != "restore-reference-resource-image"
        || image["format_version"] != 1
        || image["phase"] != "failure-after"
        || image["matches_expected"] != false
        || image["target_plan"] != review["original_bindings"]["target_plan"]
        || observations.len() != 40
    {
        return Err("中断前像不属于原四库、五桶、39 个对象与标记".into());
    }
    let check = |path: PathBuf, descriptor: &Value| -> Result<()> {
        let (recorded, _) = document::bound_file(backend, descriptor, "前像实物")?;
        if recorded.path != path {
            return Err("中断前像实物的路径或次序不符".into());
        }
        Ok(())
    };
    check(root.join("inventory/inventory.json"), &image["inventory"])?;
    for (index, record) in observations[..39].iter().enumerate() {
        check(
            root.join(format!("object-uploads-{index}/observation.json")),
            record,
        )?;
    }
    check(root.join("object-heads/verified.json"), &observations[39])
}

fn check_objects(
    backend: &Path,
    directory: &Path,
    ledger: &Document,
    review: &Value,
    tasks: &[Value],
    expected: &BTreeMap<Key, Value>,
    order: &[Key],
) -> Result<()> {
    let pending = document::array(&review["pending"], "原批准范围")?;
    if tasks.len() != 217
        || pending.len() != 217
        || review["pending_count"] != 217
        || review["if_none_match"] != "*"
        || review["pending_sha256"] != document::hash(&review["pending"])?
    {
        return Err("原条件创建清单不符".into());
    }
    let mut sequence = Sequence::default();
    sequence.note(directory, &ledger.path)?;
    for (index, (task, row)) in tasks.iter().zip(pending).enumerate() {
        let ordinal = index + 40;
        let intent = order
            .get(index + 43)
            .and_then(|key| expected.get(key))
            .ok_or("缺少已登记任务")?;
        if row["ordinal"] != ordinal
            || row["target_key"] != task["key"]
            || row["bucket"] != task["bucket"]
            || row["backup_file"] != task["relative"]
            || row["content_type"] != task["metadata"]["ContentType"]
            || row["bytes"] != intent["expected"]["bytes"]
            || row["sha256"] != intent["expected"]["sha256"]
            || task["key"] != intent["key"]
            || task["bucket"] != intent["bucket"]
        {
            return Err("原批准对象的顺序、目标、备份或内容不符".into());
        }
        if ordinal <= 77 {
            let doc = document::read(
                &directory.join(format!("provisional-{ordinal:03}.json")),
                backend,
                "临时签收",
            )?;
            let write = archive::Write::read(backend, directory, ordinal, &binding(&doc))?;
            write.check(ordinal, ledger, task, intent)?;
            for field in ["claim", "intent", "diagnostic"] {
                sequence.note(
                    directory,
                    &document::binding_shape(&doc.value[field], "中断写入记录")?.path,
                )?;
            }
            sequence.note(directory, &doc.path)?;
        } else if ordinal == 78 {
            let claim = document::read(&directory.join("claim-078.json"), backend, "末项声明")?;
            check_claim(&claim, ledger, task, CLAIM)?;
            sequence.note(directory, &claim.path)?;
        }
    }
    if sequence.paths.len() != MEMBERS {
        return Err("写入原件未逐一覆盖全部账本成员".into());
    }
    Ok(())
}

fn check_claim(claim: &Document, ledger: &Document, task: &Value, pin: &str) -> Result<()> {
    if claim.sha256() != pin
        || claim.value
            != json!({"format_version":1,"kind":"continuation-object-claim",
        "ordinal":78,"registration":binding(ledger),"task_sha256":document::hash(task)?,
        "operation":"put-if-absent","automatic_retry_permitted":false})
    {
        return Err("第 78 项未绑定原登记和唯一任务".into());
    }
    Ok(())
}

#[derive(Default)]
struct Sequence {
    paths: BTreeSet<PathBuf>,
    last: Option<SystemTime>,
}

impl Sequence {
    fn note(&mut self, directory: &Path, path: &Path) -> Result<()> {
        if path.parent() != Some(directory) || !self.paths.insert(path.to_owned()) {
            return Err("续传写入记录越界或重复".into());
        }
        let time = fs::symlink_metadata(path)?.modified()?;
        if self.last.is_some_and(|last| time < last) {
            return Err("声明、请求、诊断与临时签收时间逆序".into());
        }
        self.last = Some(time);
        Ok(())
    }
}

fn observed() -> Value {
    json!({"format_version":1,"kind":"p16-interrupted-continuation-prefix","status":"observed",
        "ledger_sha256":LEDGER,"evidence_sha256":EVIDENCE,"registration_sha256":REGISTRATION,
        "manifest_sha256":MANIFEST,"ordered_tasks_sha256":TASKS,"first_object":40,
        "last_provisional":77,"created_unverified":38,"claim_only_object":78,
        "claim_sha256":CLAIM,"known_request_for_claim":false,"reconciliation_required":true,
        "copy_complete":false,"automatic_retry_permitted":false,"successor_authorized":false,
        "remote_writes":0,"restore_qualified":false,"measurement_qualified":false})
}

#[cfg(test)]
#[path = "../../../../tests/unit/recovery/inputs/interrupted/prefix.rs"]
mod tests;
