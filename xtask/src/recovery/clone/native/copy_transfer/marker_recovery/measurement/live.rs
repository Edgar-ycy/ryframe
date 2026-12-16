//! 仅在受管控制器的同一锁期内核查测量副本。新目录只保存本次读取证据。
use super::super::combine;
use super::{
    Document, Evidence, Path, Result, Value, binding, common, document, empty_image, hash, json,
    text,
};
use crate::recovery::{
    clone::native::{
        export::transport::{CommandOutput, CommandSpec, SystemTransport, Transport},
        metadata,
        s3::{Operation, Request, protocol::validate_key},
        target_verify::{
            guard::Inputs,
            redis,
            storage::{StorageInputs, StorageObserver, SystemObserver},
            tree,
        },
    },
    inputs::domain::BUCKETS,
    source::evidence::reference_workflow::{ObjectPhase, object_images, restore_resources},
};
use std::collections::{BTreeMap, BTreeSet};

const TOTAL: usize = 256;
const PRESENT: usize = 39;
type Guard<'a> = dyn Fn() -> Result<()> + Sync + 'a;

pub(in crate::recovery) struct Observation {
    pub(in crate::recovery) image: Value,
    pub(in crate::recovery) summary: Value,
}

pub(in crate::recovery) fn observe(
    backend: &Path,
    directory: &Path,
    evidence: &Evidence<'_>,
    guard: &Guard<'_>,
) -> Result<Observation> {
    guarded(guard, || {
        let model = evidence.verify()?;
        let original = Original::read(backend, evidence)?;
        let plan = original.plan();
        let target = &plan["target"];
        let scope = text(&target["scope_id"], "目标范围")?;
        let objects = &target["s3"];
        let work = Path::new(text(&plan["work_dir"], "中断工作目录")?);
        if directory.parent() != evidence.report.path.parent() || directory == work {
            return Err("测量现场观察必须使用独立于原工作目录的新同级目录".into());
        }
        let environment =
            common::environment(backend, &evidence.registration.value["environment"])?;
        if environment.get("APP_ENV").map(String::as_str) != Some("test") {
            return Err("测量现场缺少原 test 环境绑定".into());
        }
        let inputs = StorageInputs {
            backend,
            request: &evidence.request.value,
            environment: &environment,
            observation_dir: directory,
        };
        let expected = &evidence.first.value["image"]["objects"];
        let tasks = original.objects()?;
        let prefix = project(
            &original.manifest.value,
            scope,
            tasks,
            expected,
            &evidence.initialized.value["objects"],
        )?;
        let plan_sha256 = hash(plan)?;
        let generation_sha256 = hash(&evidence.generation.value)?;
        let binding_data = json!({"plan_sha256":plan_sha256,
            "configuration_sha256":hash(&json!({"configuration":objects["configuration"]}))?,
            "transport":"rust-s3-sigv4"});
        let checks = Receipts {
            backend,
            scope,
            objects,
            tasks,
            prefix: &prefix,
            expected,
            binding: &binding_data,
        };
        let mut baseline = None;
        for (name, file) in [("first", evidence.first), ("last", evidence.last)] {
            let root = file.path.parent().ok_or("原对象观察没有父目录")?;
            let saved = &evidence.report.value["observation"]["observed"][name];
            if saved["files_sha256"] != hash(&tree::snapshot(backend, root, false)?)? {
                return Err("原 R2 观察目录记录或正文发生变化".into());
            }
            let captured = checks.check(
                root,
                document::array(&file.value["object_observations"], "原对象证明")?,
            )?;
            if baseline
                .as_ref()
                .is_some_and(|previous| previous != &captured)
            {
                return Err("R2 首末对象观察的完整内容、身份或元数据不一致".into());
            }
            baseline = Some(captured);
        }
        guard()?;
        common::ensure_new_directory(backend, directory, "测量现场只读观察")?;
        let held = Inputs::directory(directory)?;
        let check = || {
            held.check()?;
            guard()
        };
        let selected = &evidence.generation.value["redis"]["runtime"]["redis"];
        let before = read_redis(&inputs, selected, model.after(), &check)?;
        let (observed, proofs) = object_images::capture(
            &object_images::Observe {
                storage: &inputs,
                configuration_root: &inputs.execution_backend()?,
                configuration: &objects["configuration"],
                directory,
                scope,
                endpoint: text(&objects["endpoint"], "对象端点")?,
                region: text(&objects["region"], "区域")?,
                manifest: &prefix,
                expected,
                plan_sha256: &plan_sha256,
                generation_sha256: &generation_sha256,
            },
            ObjectPhase::After,
            &ReadOnly,
            &check,
        )?;
        let captured = checks.check(directory, &proofs)?;
        if observed != *expected || baseline.as_ref() != Some(&captured) {
            return Err("测量副本当前五桶或 39 项实物与原始签收不符".into());
        }
        let after = read_redis(&inputs, selected, model.after(), &check)?;
        if before != after {
            return Err("测量副本 Redis 在对象观察期间变化".into());
        }
        let image = json!({"format_version":1,"kind":"measurement-storage-observation",
            "binding":model.binding(),"generation_sha256":generation_sha256,"tasks_sha256":hash(&original.tasks)?,
            "objects":observed,"object_observations":proofs,"contents":captured,"redis":after,
            "files_sha256":hash(&tree::snapshot(backend,directory,false)?)?,"remote_writes":0});
        let summary = json!({"image_sha256":hash(&image)?,"generation_sha256":generation_sha256,
            "files_sha256":image["files_sha256"],"objects_sha256":hash(&observed)?,
            "contents_sha256":hash(&captured)?,"redis_sha256":hash(&after)?,
            "buckets":BUCKETS.len(),"present":PRESENT,"absent":TOTAL-PRESENT,"remote_writes":0,
            "restore_qualified":false,"measurement_qualified":false});
        check()?;
        original.check()?;
        Ok(Observation { image, summary })
    })
}

fn guarded<T>(guard: &Guard<'_>, operation: impl FnOnce() -> Result<T>) -> Result<T> {
    guard()?;
    combine(operation(), guard())
}

// 对象采集器已逐次在 S3 传输前后核验同一 guard。即使调用方变化也拒绝非读取操作。
struct ReadOnly;
impl Transport for ReadOnly {
    fn run(&self, _: CommandSpec) -> Result<CommandOutput> {
        Err("测量对象只读观察不允许外部命令".into())
    }
    fn s3(&self, request: Request) -> Result<Value> {
        if !matches!(
            &request.operation,
            Operation::Get { .. } | Operation::Head { .. } | Operation::List { .. }
        ) {
            return Err("测量对象观察仅允许 GET、HEAD 与 LIST".into());
        }
        SystemTransport.s3(request)
    }
}

fn read_redis(
    inputs: &StorageInputs<'_>,
    selected: &Value,
    expected: &Value,
    guard: &Guard<'_>,
) -> Result<Value> {
    guarded(guard, || {
        SystemObserver.redis_window(inputs, selected, |command| {
            read_markers(inputs, selected, expected, guard, command)
        })
    })
}

pub(super) fn read_markers(
    inputs: &StorageInputs<'_>,
    selected: &Value,
    expected: &Value,
    guard: &Guard<'_>,
    command: &mut dyn FnMut(&[&str]) -> Result<Value>,
) -> Result<Value> {
    let mut read = |args: &[&str]| {
        if !matches!(
            args,
            ["INFO", "server"] | ["GET", _] | ["SCAN", _, "MATCH", _, "COUNT", "1000"]
        ) {
            return Err("测量缓存仅允许受管观察命令".into());
        }
        guarded(guard, || command(args))
    };
    let image = redis::marker_image(inputs, &mut read)?;
    if !redis::info_matches(selected, &read(&["INFO", "server"])?)?
        || (image != empty_image() && image != *expected)
    {
        return Err("测量缓存身份或完整归属像变化，禁止采用".into());
    }
    Ok(image)
}

struct Original {
    reference: Document,
    manifest: Document,
    tasks: Value,
}

impl Original {
    fn read(backend: &Path, evidence: &Evidence<'_>) -> Result<Self> {
        let (_, request) =
            document::bound_file(backend, &evidence.report.value["request"], "原观察请求")?;
        let (_, reference) =
            document::bound_file(backend, &request.value["reference_plan"], "原独立计划")?;
        let (_, backup) =
            document::bound_file(backend, &evidence.plan.value["backup_receipt"], "原备份")?;
        let result = &backup.value["result"];
        let (_, manifest) = document::bound_file(backend, &result["manifest"], "原清单")?;
        let report = &evidence.report.value["observation"];
        let plan = &reference.value["reference_plan"];
        if request.value["target_plan"] != binding(evidence.plan)
            || evidence.plan.value["reference_plan_sha256"] != hash(&reference.value)?
            || plan["target_side"] != "candidate"
            || plan["target"]["scope_id"] != evidence.request.value["target"]["scope_id"]
            || report["manifest"] != binding(&manifest)
            || report["observed"]["state"]["generation_sha256"]
                != hash(&evidence.initialized.value["generation"])?
        {
            return Err("测量原目标、原观察代次或原备份清单不匹配".into());
        }
        let root = Path::new(text(&result["backup_root"], "原备份根")?);
        common::local_directory(backend, root, "原备份目录")?;
        let tasks = restore_resources(&json!({"plan":plan,"root":root,"manifest":manifest.value}))?;
        Ok(Self {
            reference,
            manifest,
            tasks,
        })
    }

    fn plan(&self) -> &Value {
        &self.reference.value["reference_plan"]
    }

    fn objects(&self) -> Result<&[Value]> {
        let tasks = document::array(&self.tasks, "原恢复任务")?;
        if tasks.len() != 4 + TOTAL || tasks[..4].iter().any(|item| item["kind"] != "database") {
            return Err("原恢复计划不是四库和 256 个对象".into());
        }
        Ok(&tasks[4..])
    }

    fn check(&self) -> Result<()> {
        self.reference.assert_unchanged()?;
        self.manifest.assert_unchanged()
    }
}

fn project(
    manifest: &Value,
    scope: &str,
    tasks: &[Value],
    expected: &Value,
    initialized: &Value,
) -> Result<Value> {
    let source = text(&manifest["scope_id"], "原备份范围")?;
    common::scope_id(source)?;
    common::scope_id(scope)?;
    if source == scope || tasks.len() != TOTAL {
        return Err("测量对象来源与目标范围或总量不符".into());
    }
    document::exact(expected, &BUCKETS, "原观察五桶")?;
    document::exact(initialized, &BUCKETS, "初始化五桶")?;
    let mut rows = manifest["objects"].clone();
    let mut available = BTreeSet::new();
    let mut buckets = BTreeSet::new();
    let mut index = 0;
    let source_prefix = format!("{source}/");
    let owner = format!("{scope}/.ryframe-owner");
    for row in rows.as_array_mut().ok_or("备份对象清单不是数组")? {
        let name = text(&row["bucket"], "备份桶")?.to_owned();
        if !BUCKETS.contains(&name.as_str())
            || !buckets.insert(name.clone())
            || row["prefix"] != source_prefix
        {
            return Err("测量备份对象前缀、桶名或顺序不符".into());
        }
        let mut keys = BTreeSet::from([owner.clone()]);
        let entries = row["entries"].as_array_mut().ok_or("缺少备份对象条目")?;
        let keep = entries.len().min(PRESENT - index);
        for (position, item) in entries.iter().enumerate() {
            let key = text(&item["key"], "原备份键")?;
            validate_key(source, key, false)?;
            let suffix = key.strip_prefix(&source_prefix).ok_or("原备份键越界")?;
            let target = format!("{scope}/{suffix}");
            validate_key(scope, &target, false)?;
            if !available.insert((name.clone(), target.clone())) {
                return Err("原测量对象键重复".into());
            }
            if position < keep {
                if tasks[index]["key"] != target || tasks[index]["bucket"] != name {
                    return Err("测量原 39 项与原观察前缀顺序不同".into());
                }
                keys.insert(target);
                index += 1;
            }
        }
        entries.truncate(keep);
        if initialized[&name]["keys"] != json!([owner])
            || !initialized[&name]["owner"].is_object()
            || expected[&name] != json!({"keys":keys,"owner":initialized[&name]["owner"]})
        {
            return Err("原测量前缀与初始化归属或五桶实际登记不一致".into());
        }
    }
    if index != PRESENT || buckets.len() != BUCKETS.len() || available.len() != TOTAL {
        return Err("测量副本必须有五桶、256 个任务和 39 个已采对象".into());
    }
    for item in tasks {
        let bucket = text(&item["bucket"], "任务桶")?;
        let key = text(&item["key"], "任务键")?;
        if item["kind"] != "object" || !available.remove(&(bucket.to_owned(), key.to_owned())) {
            return Err("原测量任务越界、重复或不在备份内".into());
        }
    }
    Ok(json!({"scope_id":source,"objects":rows}))
}

struct Receipts<'a> {
    backend: &'a Path,
    scope: &'a str,
    objects: &'a Value,
    tasks: &'a [Value],
    prefix: &'a Value,
    expected: &'a Value,
    binding: &'a Value,
}

impl Receipts<'_> {
    fn check(&self, root: &Path, proofs: &[Value]) -> Result<Value> {
        if proofs.len() != PRESENT + 1 {
            return Err("对象观察必须逐项签收原 39 项和唯一最终 HEAD".into());
        }
        let mut contents = Vec::new();
        let mut heads = Vec::new();
        for row in document::array(&self.prefix["objects"], "原前缀五桶")? {
            let bucket = text(&row["bucket"], "原桶")?;
            for (index, item) in document::array(&row["entries"], "原前缀条目")?
                .iter()
                .enumerate()
            {
                let n = contents.len();
                let folder = root.join(format!("object-{bucket}-{index}"));
                let proof = &proofs[n];
                let task = &self.tasks[n];
                let resource = json!({"kind":"object","scope_id":self.scope,
                    "endpoint":self.objects["endpoint"],"bucket":bucket,"key":task["key"]});
                let (_, record) = document::bound_file(self.backend, proof, "对象观察签收")?;
                let receipt = &record.value;
                if record.path != folder.join("observation.json")
                    || receipt["format_version"] != 1
                    || receipt["binding"] != *self.binding
                    || receipt["resource"] != resource
                    || receipt["status"] != "object_present"
                    || receipt["remote_writes"] != 0
                    || receipt["clone_verified"] != false
                    || receipt["restore_qualified"] != false
                {
                    return Err("对象观察签收未绑定同一目标、计划、配置或对象".into());
                }
                let (_, capture) =
                    document::bound_file(self.backend, &receipt["capture"], "对象实物签收")?;
                let captured = &capture.value;
                if capture.path != folder.join("capture.json") {
                    return Err("对象签收文件与原登记目录不一致".into());
                }
                let body = common::binding(&common::common_file(
                    self.backend,
                    &folder.join("object.bin"),
                    "对象读取正文",
                )?)?;
                let value = check_capture(item, task, captured, &body)?;
                let head = &captured["response_sha256"]["head_before"];
                document::digest(head, "对象 HEAD 摘要")?;
                heads.push(json!({"resource":resource,"head_sha256":head}));
                contents.push(value);
            }
        }
        let (_, final_heads) = document::bound_file(self.backend, &proofs[PRESENT], "最终 HEAD")?;
        let heads_record = &final_heads.value;
        let keys = BUCKETS
            .iter()
            .map(|name| (*name, &self.expected[*name]["keys"]))
            .collect::<BTreeMap<_, _>>();
        if contents.len() != PRESENT
            || final_heads.path != root.join("object-heads/verified.json")
            || heads_record["status"] != "target_object_heads_verified"
            || heads_record["objects"] != json!(heads)
            || heads_record["binding"] != *self.binding
            || heads_record["keys"] != json!(keys)
            || heads_record["business_downloads"] != 0
            || heads_record["remote_writes"] != 0
            || heads_record["restore_qualified"] != false
        {
            return Err("最终 HEAD 与完整对象观察、任务顺序或五桶范围不符".into());
        }
        Ok(Value::Array(contents))
    }
}

fn check_capture(item: &Value, task: &Value, captured: &Value, body: &Value) -> Result<Value> {
    let bytes = item["bytes"]
        .as_u64()
        .filter(|n| *n > 0)
        .ok_or("原备份字节数无效")?;
    let digest = document::digest(&item["sha256"], "原备份对象摘要")?;
    let metadata = metadata::copy(&task["metadata"])?;
    if captured["status"] != "captured"
        || captured["kind"] != "devex-clone-object-capture"
        || captured["side"] != "target"
        || captured["bytes_verified"] != true
        || captured["stored_metadata_verified"] != true
        || captured["get_header_consistent"] != true
        || captured["get_header_differences"] != json!([])
        || captured["bucket"] != task["bucket"]
        || captured["key"] != task["key"]
        || captured["metadata"] != metadata
        || captured["identity"]["ContentLength"] != bytes
        || captured["expected"] != json!({"bytes":bytes,"sha256":digest})
        || captured["artifact"] != json!({"file":"object.bin","bytes":bytes,"sha256":digest})
        || body["bytes"] != bytes
        || body["sha256"] != digest
    {
        return Err("测量对象正文、长度、摘要、键或元数据与原任务不一致".into());
    }
    Ok(
        json!({"bucket":task["bucket"],"key":task["key"],"bytes":bytes,"sha256":digest,
        "metadata":metadata,"identity":captured["identity"]}),
    )
}

#[cfg(test)]
#[path = "../../../../../../../tests/unit/recovery/clone/native/copy_transfer/marker_recovery/measurement/live.rs"]
mod tests;
