use std::{
    fs,
    sync::{
        Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    thread,
};

use sha2::{Digest, Sha256};

use super::*;
use crate::recovery::{
    clone::native::{
        export::transport::{CommandOutput, CommandSpec},
        lifecycle::manifest,
        s3::{Configuration, Operation, Request, app_configuration},
    },
    source::evidence::inspect_object,
};

const SOURCE: &str = "fixture-source";
const TARGET: &str = "fixture-target";
const SOURCE_ENDPOINT: &str = "http://127.0.0.1:29601";
const TARGET_ENDPOINT: &str = "http://127.0.0.1:29602";
const REGION: &str = "us-east-1";
const BUCKET: &str = "uploads";
const TARGET_OWNER_BUCKETS: [&str; 5] =
    ["avatar", "config-packages", "exports", "imports", "uploads"];

struct Fixture {
    root: tempfile::TempDir,
    target_root: PathBuf,
    export_root: PathBuf,
    work: PathBuf,
    source_configuration: Value,
    target_configuration: Value,
    export: Value,
    proof_files: Value,
    captures: BTreeMap<String, BTreeMap<String, Value>>,
    items: Vec<Value>,
    plan: String,
    generation: String,
}

impl Fixture {
    fn new(count: usize) -> Self {
        let root = tempfile::tempdir_in(crate::workspace::root_dir()).unwrap();
        let export_root = root.path().join(".local-tests/export");
        let work = root.path().join(".local-tests/work");
        fs::create_dir_all(&work).unwrap();
        let source_configuration = config(root.path(), "source", SOURCE_ENDPOINT);
        let target_root = root.path().join("target-execution");
        let target_configuration = config(&target_root, "target", TARGET_ENDPOINT);
        assert!(
            app_configuration::public_configuration(root.path(), &target_configuration).is_err()
        );
        let mut captures = BUCKETS
            .iter()
            .map(|&bucket| (bucket.to_owned(), BTreeMap::new()))
            .collect::<BTreeMap<_, _>>();
        let mut proof_files = Map::new();
        let mut originals = Vec::new();
        let mut items = Vec::new();
        for index in 0..count {
            let (item, original, capture) = object(&export_root, index, &mut proof_files);
            captures
                .get_mut(BUCKET)
                .unwrap()
                .insert(item["source_key"].as_str().unwrap().to_owned(), capture);
            originals.push(original);
            items.push(item);
        }
        let buckets = BUCKETS
            .iter()
            .map(|&bucket| {
                json!({"bucket":bucket,
            "entries":if bucket == BUCKET {originals.as_slice()} else {&[]}})
            })
            .collect::<Vec<_>>();
        let export_path = export_root.join("export.json");
        document::write_new(
            &export_path,
            &json!({"scope_id":SOURCE,
            "source":{"s3":{"endpoint":SOURCE_ENDPOINT,"region":REGION}},"objects":buckets}),
        )
        .unwrap();
        let export = common::binding(&export_path).unwrap();
        Self {
            root,
            target_root,
            export_root,
            work,
            source_configuration,
            target_configuration,
            export,
            proof_files: Value::Object(proof_files),
            captures,
            items,
            plan: "a".repeat(64),
            generation: "b".repeat(64),
        }
    }

    fn inputs(&self) -> ObjectInputs<'_> {
        ObjectInputs {
            backend: self.root.path(),
            target_configuration_root: &self.target_root,
            work: &self.work,
            export_root: &self.export_root,
            source: Side {
                scope: SOURCE,
                endpoint: SOURCE_ENDPOINT,
                region: REGION,
                configuration: &self.source_configuration,
            },
            target: Side {
                scope: TARGET,
                endpoint: TARGET_ENDPOINT,
                region: REGION,
                configuration: &self.target_configuration,
            },
            export: &self.export,
            captures: &self.captures,
            proof_files: &self.proof_files,
            plan_sha256: &self.plan,
            generation_sha256: &self.generation,
        }
    }

    fn step(&self, index: usize) -> Step<'_> {
        let item = &self.items[index];
        let ids = copy_step_ids(
            &json!({"databases":[],"objects":[{"bucket":BUCKET,"target_key":item["target_key"]}]}),
        )
        .unwrap();
        Step {
            id: ids["objects"][0].as_str().unwrap().to_owned(),
            item,
            kind: Kind::Object,
            artifact: item["artifact"]["sha256"].as_str().unwrap(),
        }
    }
}

fn config(root: &Path, side: &str, endpoint: &str) -> Value {
    let path = root.join(".local-tests").join(side);
    fs::create_dir_all(&path).unwrap();
    fs::write(path.join("app.test.toml"), format!(
        "[object_storage]\nendpoint={endpoint:?}\nregion={REGION:?}\naccess_key=\"private-{side}-example\"\nsecret_key=\"secret-{side}-example\"\n"
    )).unwrap();
    app_configuration::configuration_value(root, &path, "test").unwrap()
}

fn object(root: &Path, index: usize, proofs: &mut Map<String, Value>) -> (Value, Value, Value) {
    let source = format!("{SOURCE}/object-{index}.bin");
    let target = format!("{TARGET}/object-{index}.bin");
    let directory = root.join(format!("objects/item-{index}"));
    fs::create_dir_all(&directory).unwrap();
    let raw = headers();
    let inspected = inspect_object(&raw).unwrap();
    let capture = json!({"identity":inspected["identity"],"metadata":inspected["metadata"],
        "response_sha256":{"head_before":digest::plan_hash(&raw).unwrap()}});
    document::write_new(&directory.join("capture.json"), &capture).unwrap();
    document::write_new(&directory.join("head-before.json"), &raw).unwrap();
    fs::write(directory.join("head-before.diagnostic.json"), b"saved\n").unwrap();
    fs::write(directory.join("object.bin"), b"data").unwrap();
    for name in [
        "capture.json",
        "head-before.json",
        "head-before.diagnostic.json",
    ] {
        let path = directory.join(name);
        let value = digest::file(&path).unwrap();
        proofs.insert(
            manifest::path_text(&path, "测试路径").unwrap(),
            json!({"bytes":value.bytes,"sha256":value.sha256}),
        );
    }
    let receipt = digest::file(&directory.join("capture.json")).unwrap();
    let artifact = json!({"file":format!("objects/item-{index}/object.bin"),"bytes":4,
        "sha256":hex::encode(Sha256::digest(b"data"))});
    let original = json!({"key":source,"artifact":artifact,"metadata":inspected["metadata"],
        "capture":{"file":format!("objects/item-{index}/capture.json"),"bytes":receipt.bytes,"sha256":receipt.sha256}});
    let item = json!({"bucket":BUCKET,"source_key":source,"target_key":target,
        "artifact":artifact,"metadata":inspected["metadata"]});
    (item, original, capture)
}

fn headers() -> Value {
    json!({"ContentType":"text/plain","ContentLength":4,"Metadata":{},"ETag":"\"fixture-etag\"",
        "VersionId":"fixture-version","LastModified":"2026-11-09T00:00:00+00:00"})
}

#[derive(Default)]
struct Mock {
    present: bool,
    source_error: bool,
    calls: Mutex<Vec<String>>,
    requests: AtomicUsize,
    business_gets: AtomicUsize,
    target_owner_buckets: Mutex<Vec<String>>,
    owner_checkpoints: Mutex<Vec<usize>>,
    owner_fault: Option<OwnerReadFault>,
    change_during_source_head: Option<PathBuf>,
}

enum OwnerReadFault {
    WrongImportsScope,
    ChangeConfiguration { path: PathBuf, bytes: Vec<u8> },
}

impl Mock {
    fn owner_checkpoint(&self) -> Result<()> {
        self.owner_checkpoints
            .lock()
            .unwrap()
            .push(self.requests.load(Ordering::SeqCst));
        Ok(())
    }

    fn assert_target_owner_requests(&self, buckets: &[&str]) {
        assert_eq!(
            self.target_owner_buckets.lock().unwrap().as_slice(),
            buckets
        );
        assert_eq!(
            self.calls.lock().unwrap().as_slice(),
            vec![format!("{TARGET}/.ryframe-owner"); buckets.len()]
        );
        assert_eq!(self.requests.load(Ordering::SeqCst), buckets.len());
        assert_eq!(self.business_gets.load(Ordering::SeqCst), 0);
    }
}

fn owner_body(scope: &str, bucket: &str) -> String {
    format!("ryframe-owner:v1:{scope}:object-storage:{bucket}")
}

impl Transport for Mock {
    fn run(&self, _: CommandSpec) -> Result<CommandOutput> {
        panic!("对象观察不得启动外部命令");
    }

    fn s3(&self, request: Request) -> Result<Value> {
        self.requests.fetch_add(1, Ordering::SeqCst);
        let key = match &request.operation {
            Operation::Head { key, .. } | Operation::Get { key, .. } => key,
            Operation::List { prefix, .. } => prefix,
            _ => panic!("只读观察不得请求对象写入"),
        };
        let (side, endpoint) = match key.split_once('/') {
            Some((SOURCE, _)) => ("source", SOURCE_ENDPOINT),
            Some((TARGET, _)) => ("target", TARGET_ENDPOINT),
            _ => panic!("对象请求缺少已登记的侧前缀"),
        };
        let expected = Configuration::read(&json!({
            "endpoint":endpoint, "region":REGION,
            "access_key":format!("private-{side}-example"),
            "secret_key":format!("secret-{side}-example"),
        }))?;
        assert!(
            request.configuration == expected,
            "对象请求使用了错误侧的配置"
        );
        match request.operation {
            Operation::Head {
                key,
                if_match,
                version,
            } => {
                self.calls.lock().unwrap().push(key.clone());
                if key.starts_with(SOURCE)
                    && let Some(path) = &self.change_during_source_head
                {
                    fs::write(path, b"changed during HEAD").expect("模拟来源 HEAD 返回前改写证明");
                }
                if key.starts_with(SOURCE) && self.source_error {
                    return Err("测试来源 HEAD 失败".into());
                }
                if key.starts_with(SOURCE) || if_match.is_some() {
                    assert_eq!(if_match.as_deref(), Some("\"fixture-etag\""));
                    assert_eq!(version.as_deref(), Some("fixture-version"));
                }
                if key.starts_with(TARGET) && !self.present {
                    return Ok(
                        json!({"status":"not_found","http_status":404,"remote_write_may_have_occurred":false}),
                    );
                }
                Ok(headers())
            }
            Operation::Get {
                key, destination, ..
            } => {
                self.calls.lock().unwrap().push(key.clone());
                if let Some(scope) = key.strip_suffix("/.ryframe-owner") {
                    let mut owner_scope = scope;
                    if scope == TARGET {
                        self.target_owner_buckets
                            .lock()
                            .unwrap()
                            .push(request.bucket.clone());
                        if request.bucket == "imports"
                            && matches!(&self.owner_fault, Some(OwnerReadFault::WrongImportsScope))
                        {
                            owner_scope = SOURCE;
                        }
                    }
                    let owner = owner_body(owner_scope, &request.bucket);
                    fs::write(destination, &owner)?;
                    if scope == TARGET
                        && request.bucket == "avatar"
                        && let Some(OwnerReadFault::ChangeConfiguration { path, bytes }) =
                            &self.owner_fault
                    {
                        fs::write(path, bytes).expect("模拟归属 GET 返回前必须能改写目标测试配置");
                    }
                    return Ok(json!({"ContentLength":owner.len()}));
                }
                assert!(key.starts_with(TARGET) && self.present);
                self.business_gets.fetch_add(1, Ordering::SeqCst);
                fs::write(destination, b"data")?;
                Ok(headers())
            }
            Operation::List {
                prefix,
                continuation,
            } => {
                assert!(continuation.is_none());
                let mut keys = vec![json!({"Key":format!("{prefix}.ryframe-owner")})];
                if request.bucket == BUCKET {
                    keys.push(json!({"Key":format!("{prefix}object-0.bin")}));
                }
                Ok(json!({"IsTruncated":false,"Contents":keys}))
            }
            _ => panic!("只读观察不得请求对象写入"),
        }
    }
}

#[test]
fn basis_checks_original_small_proofs_and_selected_artifact() {
    let fixture = Fixture::new(1);
    let mock = Mock::default();
    let port = ObjectPort::new(fixture.inputs(), &mock).unwrap();
    let step = fixture.step(0);
    let basis = port.basis(&step).unwrap();
    assert_eq!(basis.before["exists"], false);
    assert_eq!(basis.after["sha256"], step.artifact);
    let directory = fixture.export_root.join("objects/item-0");
    let diagnostic = directory.join("head-before.diagnostic.json");
    fs::write(&diagnostic, b"other\n").unwrap();
    assert!(port.basis(&step).is_err());
    fs::write(diagnostic, b"saved\n").unwrap();
    fs::write(directory.join("object.bin"), b"evil").unwrap();
    assert!(port.basis(&step).is_err());
    assert!(mock.calls.lock().unwrap().is_empty());
}

#[test]
fn source_proof_drift_after_ledger_intent_blocks_put_and_keeps_unknown() -> Result<()> {
    use crate::recovery::clone::native::copy_ledger::{
        self,
        session::{Mode, tests::Fixture as LedgerFixture},
    };
    let fixture = Fixture::new(1);
    let copy = LedgerFixture::in_root(fixture.root.path(), &json!({"target":true}));
    let mock = Mock::default();
    let port = ObjectPort::new(fixture.inputs(), &mock)?;
    let step = fixture.step(0);
    let basis = port.basis(&step)?;
    let error = copy
        .run(Mode::New, |session, _| {
            session.intent(&step.id, &basis.before, &basis.after, step.artifact)?;
            fs::write(
                fixture
                    .export_root
                    .join("objects/item-0/head-before.diagnostic.json"),
                b"other\n",
            )?;
            port.write(&step, session, &basis, &|| {
                panic!("源证明已失效，不得进入条件 PUT")
            })
        })
        .unwrap_err();
    assert_eq!(error.to_string(), "本对象原始小型证据发生变化");
    assert!(fs::read_dir(&fixture.work)?.next().is_none());
    assert!(mock.calls.lock().unwrap().is_empty());
    let saved = copy_ledger::inspect(
        &copy.backend,
        &copy.copy.join("ledger"),
        &fixture.plan,
        &fixture.generation,
    )?;
    assert_eq!(saved["status"], "needs_reconciliation");
    let pending = &saved["steps"][&step.id];
    assert_eq!(pending["phase"], "unknown");
    assert_eq!(pending["attempt"], 1);
    assert_eq!(pending["artifact_sha256"], step.artifact);
    assert_eq!(pending["before"], basis.before);
    assert_eq!(pending["after"], basis.after);
    assert!(!copy.copy.join("result.json").exists());
    Ok(())
}

#[test]
fn selected_object_reads_all_its_proofs_and_no_other_object_files() -> Result<()> {
    use crate::recovery::runtime::dataset_authority::reads::Window;

    let mut fixture = Fixture::new(2);
    let mut names = BTreeSet::from(["intent.json".to_owned(), "capture.json".to_owned()]);
    for phase in ["head-before", "get", "head-after"] {
        names.insert(format!("{phase}.json"));
        names.insert(format!("{phase}.diagnostic.json"));
    }
    for phase in ["owner-before", "owner-after"] {
        for bucket in TARGET_OWNER_BUCKETS {
            for suffix in ["bin", "json", "diagnostic.json"] {
                names.insert(format!("{phase}-{bucket}.{suffix}"));
            }
        }
    }
    assert_eq!(names.len(), 38);
    let objects = fixture.export_root.join("objects");
    for index in 0..2 {
        let directory = objects.join(format!("item-{index}"));
        for name in &names {
            let path = directory.join(name);
            if !path.exists() {
                fs::write(&path, name.as_bytes())?;
                let actual = digest::file(&path)?;
                fixture.proof_files[manifest::path_text(&path, "测试证明")?] =
                    json!({"bytes":actual.bytes,"sha256":actual.sha256});
            }
        }
    }

    let mock = Mock::default();
    for index in 0..2 {
        let window = Window::direct()?;
        let port = ObjectPort::new(fixture.inputs(), &mock)?;
        port.basis(&fixture.step(index))?;
        let directory = objects.join(format!("item-{index}"));
        let mut expected: BTreeSet<_> = names.iter().map(|name| directory.join(name)).collect();
        expected.insert(directory.join("object.bin"));
        let observed: BTreeSet<_> = window
            .recorded_files()
            .into_iter()
            .filter(|path| path.starts_with(&objects))
            .collect();
        assert_eq!(observed, expected);
        window.finish(Ok(()))?;
    }
    assert_eq!(mock.requests.load(Ordering::SeqCst), 0);
    Ok(())
}

#[test]
fn selected_object_defers_unrelated_proof_drift_until_selection_or_final_verification() {
    let mut fixture = Fixture::new(2);
    let diagnostic = fixture
        .export_root
        .join("objects/item-1/head-before.diagnostic.json");
    let original = fs::read(&diagnostic).unwrap();
    fs::write(&diagnostic, b"other\n").unwrap();
    assert_only_first_object_is_usable(&fixture);
    fs::remove_file(&diagnostic).unwrap();
    assert_only_first_object_is_usable(&fixture);

    // 还原原件后只修改第二项已载入的采集快照。
    fs::write(&diagnostic, original).unwrap();
    let key = fixture.items[1]["source_key"].as_str().unwrap();
    let capture = fixture
        .captures
        .get_mut(BUCKET)
        .unwrap()
        .get_mut(key)
        .unwrap();
    capture["metadata"]["ContentType"] = json!("application/json");
    assert_only_first_object_is_usable(&fixture);
}

fn assert_only_first_object_is_usable(fixture: &Fixture) {
    let mock = Mock::default();
    let mut port = ObjectPort::new(fixture.inputs(), &mock).unwrap();
    let first = fixture.step(0);
    let second = fixture.step(1);
    port.basis(&first).unwrap();
    let observed = port.observe(&[&first], &|| Ok(())).unwrap();
    port.check_observation(&observed.images, &observed.evidence)
        .unwrap();
    require_complete_batch_requests(&mock.calls.lock().unwrap(), &[first]);
    let requests = mock.requests.load(Ordering::SeqCst);
    assert_eq!(requests, 7);
    assert!(port.basis(&second).is_err());
    assert!(port.observe(&[&second], &|| Ok(())).is_err());
    assert!(port.verify_source(&|| Ok(()), &|| Ok(())).is_err());
    assert_eq!(mock.requests.load(Ordering::SeqCst), requests);
}

#[test]
fn changed_shared_schema_blocks_both_selections_and_full_observation_before_transport() -> Result<()>
{
    use crate::recovery::clone::native::export::frozen::GlobalProofs;

    let mut fixture = Fixture::new(2);
    let schema = fixture.export_root.join("schema-before.json");
    fs::write(&schema, b"original")?;
    let hash = digest::file(&schema)?;
    fixture.proof_files[manifest::path_text(&schema, "共享证明")?] =
        json!({"bytes":hash.bytes,"sha256":hash.sha256});
    let mock = Mock::default();
    let mut port = ObjectPort::new(fixture.inputs(), &mock)?;
    let rejected = std::sync::atomic::AtomicBool::new(false);
    let check = || {
        GlobalProofs::for_object_test(&fixture.export_root, &schema, &fixture.proof_files)
            .and_then(|global| global.checkpoint())
            .inspect_err(|_| {
                rejected.store(true, Ordering::SeqCst);
            })
    };
    check()?;
    fs::write(&schema, b"modified")?;
    assert!(check().is_err());
    assert!(rejected.swap(false, Ordering::SeqCst));
    for index in 0..2 {
        assert!(port.observe(&[&fixture.step(index)], &check).is_err());
        assert!(rejected.swap(false, Ordering::SeqCst));
    }
    assert!(port.verify_source(&check, &|| Ok(())).is_err());
    assert!(rejected.load(Ordering::SeqCst));
    assert_eq!(mock.requests.load(Ordering::SeqCst), 0);
    assert!(port.latest.is_empty());
    Ok(())
}

#[test]
fn source_head_rechecks_selected_proofs_before_target_and_all_proofs_at_completion() {
    for changed in [0, 1] {
        let fixture = Fixture::new(2);
        let diagnostic = fixture.export_root.join(format!(
            "objects/item-{changed}/head-before.diagnostic.json"
        ));
        let mock = Mock {
            change_during_source_head: Some(diagnostic.clone()),
            ..Mock::default()
        };
        let mut port = ObjectPort::new(fixture.inputs(), &mock).unwrap();
        let first = fixture.step(0);
        let observed = port.observe(&[&first], &|| Ok(()));
        assert_eq!(fs::read(diagnostic).unwrap(), b"changed during HEAD");
        if changed == 0 {
            assert!(observed.is_err());
            assert!(port.latest.is_empty());
            let calls = mock.calls.lock().unwrap();
            assert!(calls.iter().all(|key| key.starts_with(SOURCE)));
            assert_eq!(
                calls
                    .iter()
                    .filter(|key| key.as_str() == first.item["source_key"].as_str().unwrap())
                    .count(),
                1
            );
        } else {
            let observed = observed.unwrap();
            assert_eq!(observed.evidence.0[0].source_receipt["remote_writes"], 0);
            port.check_observation(&observed.images, &observed.evidence)
                .unwrap();
            require_complete_batch_requests(&mock.calls.lock().unwrap(), &[first]);
        }
        let requests = mock.requests.load(Ordering::SeqCst);
        assert_eq!(requests, mock.calls.lock().unwrap().len());
        assert!(port.verify_source(&|| Ok(()), &|| Ok(())).is_err());
        assert_eq!(mock.requests.load(Ordering::SeqCst), requests);
    }
}

#[test]
fn batch_completes_source_before_target_and_rechecks_unchanged_local_proofs() {
    let fixture = Fixture::new(2);
    let mock = Mock::default();
    let mut port = ObjectPort::new(fixture.inputs(), &mock).unwrap();
    let steps = [fixture.step(0), fixture.step(1)];
    let observation = port.observe(&[&steps[0], &steps[1]], &|| Ok(())).unwrap();
    {
        let calls = mock.calls.lock().unwrap();
        assert_eq!(calls.len(), 14);
        assert!(calls[..6].iter().all(|key| key.starts_with(SOURCE)));
        assert!(calls[6..].iter().all(|key| key.starts_with(TARGET)));
    }
    assert_eq!(observation.images[&steps[0].id]["exists"], false);
    assert_eq!(observation.images[&steps[1].id]["exists"], false);
    port.check_observation(&observation.images, &observation.evidence)
        .unwrap();
    let sample = &observation.evidence.0[0];
    let path = Path::new(sample.target_descriptor["path"].as_str().unwrap())
        .with_file_name("head-after.json");
    fs::write(path, b"{}\n").unwrap();
    assert!(
        port.check_observation(&observation.images, &observation.evidence)
            .is_err()
    );
    assert_eq!(mock.calls.lock().unwrap().len(), 14);
}

#[test]
fn registered_source_key_cannot_be_used_as_the_target_of_a_write() -> Result<()> {
    use crate::recovery::clone::native::copy_ledger::session::{
        Mode, tests::Fixture as LedgerFixture,
    };

    let mut fixture = Fixture::new(1);
    let copy = LedgerFixture::in_root(fixture.root.path(), &json!({"target":true}));
    let mock = Mock::default();
    let basis = ObjectPort::new(fixture.inputs(), &mock)?.basis(&fixture.step(0))?;
    // 保留原导出和载荷，按错误的目标键重新计算步骤编号，排除编号失配的干扰。
    fixture.items[0]["target_key"] = fixture.items[0]["source_key"].clone();
    let step = fixture.step(0);
    let port = ObjectPort::new(fixture.inputs(), &mock)?;
    let error = copy
        .run(Mode::New, |session, _| {
            let result = port.write(&step, session, &basis, &|| {
                panic!("源 key 不得进入条件 PUT")
            });
            assert!(session.steps()?.is_empty());
            result
        })
        .unwrap_err();
    assert!(error.to_string().contains("对象 key 越过目标 scope"));
    assert_eq!(mock.requests.load(Ordering::SeqCst), 0);
    assert!(fs::read_dir(&fixture.work)?.next().is_none());
    Ok(())
}

#[test]
fn invalid_object_batches_fail_before_requests_or_observation_files() {
    let fixture = Fixture::new(5);
    let mock = Mock::default();
    let mut port = ObjectPort::new(fixture.inputs(), &mock).unwrap();
    let steps = [0, 1, 2, 3, 4].map(|index| fixture.step(index));
    let oversized = steps.each_ref();
    let mut foreign = steps[0].item.clone();
    foreign["source_key"] = json!(format!("{SOURCE}/unregistered.bin"));
    foreign["target_key"] = json!(format!("{TARGET}/unregistered.bin"));
    let ids = copy_step_ids(
        &json!({"databases":[],"objects":[{"bucket":BUCKET,"target_key":foreign["target_key"]}]}),
    )
    .unwrap();
    let unregistered = Step {
        id: ids["objects"][0].as_str().unwrap().to_owned(),
        item: &foreign,
        kind: Kind::Object,
        artifact: steps[0].artifact,
    };
    let cases: &[(&[&Step<'_>], &str)] = &[
        (&[], "对象观察批次须包含一至四个"),
        (&[&steps[0], &steps[0]], "对象观察批次步骤重复"),
        (&oversized, "对象观察批次须包含一至四个"),
        (&[&unregistered], "原导出缺少本步骤对象"),
    ];
    for &(selected, expected) in cases {
        let error = port.observe(selected, &|| Ok(())).err().unwrap();
        assert!(error.to_string().contains(expected), "{error}");
        assert_eq!(mock.requests.load(Ordering::SeqCst), 0);
        assert!(mock.calls.lock().unwrap().is_empty());
        assert_eq!(mock.business_gets.load(Ordering::SeqCst), 0);
        assert!(fs::read_dir(&fixture.work).unwrap().next().is_none());
        assert!(port.latest.is_empty());
    }
}

fn require_complete_batch_requests(calls: &[String], steps: &[Step<'_>]) {
    let source_count = steps.len() * 3;
    let target_count = steps.len() * 4;
    assert_eq!(calls.len(), source_count + target_count);
    let (source, target) = calls.split_at(source_count);
    assert!(source.iter().all(|key| key.starts_with(SOURCE)));
    assert!(target.iter().all(|key| key.starts_with(TARGET)));
    for (group, scope) in [(source, SOURCE), (target, TARGET)] {
        let owner = format!("{scope}/.ryframe-owner");
        assert_eq!(
            group
                .iter()
                .filter(|key| key.as_str() == owner.as_str())
                .count(),
            steps.len() * 2
        );
    }
    for step in steps {
        assert_eq!(
            source
                .iter()
                .filter(|key| key.as_str() == step.item["source_key"].as_str().unwrap())
                .count(),
            1
        );
        assert_eq!(
            target
                .iter()
                .filter(|key| key.as_str() == step.item["target_key"].as_str().unwrap())
                .count(),
            2
        );
    }
}

#[test]
fn source_proof_drift_after_target_batch_keeps_existing_latest_and_all_observation_evidence() {
    let fixture = Fixture::new(4);
    let mock = Mock::default();
    let mut port = ObjectPort::new(fixture.inputs(), &mock).unwrap();
    let steps = [0, 1, 2, 3].map(|index| fixture.step(index));
    let original = port.observe(&[&steps[0]], &|| Ok(())).unwrap();
    let before = tree::snapshot(fixture.root.path(), &fixture.work, false).unwrap();
    let previous_requests = mock.requests.load(Ordering::SeqCst);
    mock.calls.lock().unwrap().clear();

    let proof = fixture
        .export_root
        .join("objects/item-1/head-before.diagnostic.json");
    let digest = digest::file(&proof).unwrap();
    let label = manifest::path_text(&proof, "原对象小型证据").unwrap();
    assert_eq!(
        fixture.proof_files[&label],
        json!({"bytes":digest.bytes,"sha256":digest.sha256})
    );
    let changed = b"drift\n";
    let controller = thread::current().id();
    let checkpoints = AtomicUsize::new(0);
    let completed_tree = Mutex::new(None);
    let checkpoint = || {
        if thread::current().id() == controller && checkpoints.fetch_add(1, Ordering::SeqCst) == 1 {
            assert_eq!(
                mock.requests.load(Ordering::SeqCst),
                previous_requests + steps.len() * 7
            );
            require_complete_batch_requests(&mock.calls.lock().unwrap(), &steps);
            let snapshot = tree::snapshot(fixture.root.path(), &fixture.work, false)?;
            let entries = snapshot.as_array().unwrap();
            for entry in before.as_array().unwrap() {
                assert!(entries.contains(entry));
            }
            for prefix in ["source-object-", "target-object-"] {
                let receipts = entries
                    .iter()
                    .filter_map(|entry| entry["path"].as_str())
                    .filter(|path| path.starts_with(prefix) && path.ends_with("/observation.json"));
                assert_eq!(receipts.count(), steps.len() + 1);
            }
            *completed_tree.lock().unwrap() = Some(snapshot);
            fs::write(&proof, changed)?;
        }
        Ok(())
    };

    let error = port.observe(&steps.each_ref(), &checkpoint).err().unwrap();
    assert_eq!(error.to_string(), "本对象原始小型证据发生变化");
    assert_eq!(checkpoints.load(Ordering::SeqCst), 2);
    assert_eq!(
        tree::snapshot(fixture.root.path(), &fixture.work, false).unwrap(),
        completed_tree.into_inner().unwrap().unwrap()
    );
    assert_eq!(fs::read(proof).unwrap(), changed);
    assert_eq!(port.latest.len(), 1);
    port.check_observation(&original.images, &original.evidence)
        .unwrap();
    require_complete_batch_requests(&mock.calls.lock().unwrap(), &steps);
    assert_eq!(
        mock.requests.load(Ordering::SeqCst),
        previous_requests + steps.len() * 7
    );
    assert_eq!(mock.business_gets.load(Ordering::SeqCst), 0);
}

#[test]
fn final_target_heads_and_source_snapshot_do_not_download_another_business_body() {
    let fixture = Fixture::new(1);
    let mock = Mock {
        present: true,
        ..Mock::default()
    };
    let mut port = ObjectPort::new(fixture.inputs(), &mock).unwrap();
    let step = fixture.step(0);
    let observation = port.observe(&[&step], &|| Ok(())).unwrap();
    let requests = mock.requests.load(Ordering::SeqCst);
    port.check_observation(&observation.images, &observation.evidence)
        .unwrap();
    assert_eq!(mock.requests.load(Ordering::SeqCst), requests);
    assert_eq!(mock.business_gets.load(Ordering::SeqCst), 1);
    assert_eq!(
        port.verify_source(&|| Ok(()), &|| Ok(())).unwrap()["whole_source"],
        true
    );
    let target = port.verify_target(&fixture.items, &|| Ok(())).unwrap();
    assert_eq!(target["status"], "target_object_heads_verified");
    assert_eq!(mock.business_gets.load(Ordering::SeqCst), 1);
}

#[test]
fn failed_source_group_drains_without_starting_any_target_observation() {
    let fixture = Fixture::new(2);
    let mock = Mock {
        source_error: true,
        ..Mock::default()
    };
    let mut port = ObjectPort::new(fixture.inputs(), &mock).unwrap();
    let steps = [fixture.step(0), fixture.step(1)];
    assert!(port.observe(&[&steps[0], &steps[1]], &|| Ok(())).is_err());
    let calls = mock.calls.lock().unwrap();
    assert_eq!(calls.len(), 4);
    assert!(calls.iter().all(|key| key.starts_with(SOURCE)));
    assert!(port.latest.is_empty());
}

#[test]
fn preledger_target_owner_gate_observes_every_bucket_and_no_business_object() {
    let fixture = Fixture::new(1);
    let target_file = fixture
        .target_root
        .join(".local-tests/target/app.test.toml");
    let bound_file = digest::file(&target_file).unwrap();
    assert_eq!(fixture.target_configuration["app_env"], "test");
    assert_eq!(
        fixture.target_configuration["files"],
        json!({"app.test.toml":{"bytes":bound_file.bytes,"sha256":bound_file.sha256}})
    );
    let public = app_configuration::public_configuration(
        &fixture.target_root,
        &fixture.target_configuration,
    )
    .unwrap();
    assert_eq!(public, json!({"endpoint":TARGET_ENDPOINT,"region":REGION}));
    let mock = Mock::default();
    let port = ObjectPort::new(fixture.inputs(), &mock).unwrap();
    let receipt = port.verify_target_owners(&|| Ok(())).unwrap();
    assert_eq!(receipt["status"], "target_owners_verified");
    assert_eq!(receipt["remote_writes"], 0);
    assert_eq!(receipt["scope_id"], TARGET);
    assert_eq!(receipt["endpoint"], public["endpoint"]);
    assert_eq!(receipt["region"], public["region"]);
    assert_eq!(
        receipt["configuration_sha256"],
        digest::plan_hash(&json!({"configuration":&fixture.target_configuration})).unwrap()
    );
    mock.assert_target_owner_requests(&TARGET_OWNER_BUCKETS);
    let directory = target_owner_directory(&fixture);
    let owners = receipt["owners"].as_array().unwrap();
    assert_eq!(owners.len(), TARGET_OWNER_BUCKETS.len());
    for (&bucket, row) in TARGET_OWNER_BUCKETS.iter().zip(owners) {
        let filename = format!("owner-{bucket}.bin");
        let body = fs::read(directory.join(&filename)).unwrap();
        assert_eq!(body, owner_body(TARGET, bucket).as_bytes());
        assert_eq!(
            row,
            &json!({"bucket":bucket,"key":format!("{TARGET}/.ryframe-owner"),"file":filename,
                "bytes":body.len(),"sha256":hex::encode(Sha256::digest(&body))})
        );
    }
    assert_eq!(
        document::read(&directory.join("verified.json")).unwrap(),
        receipt
    );
    assert!(!directory.join("failure.json").exists());
}

#[test]
fn preledger_target_owner_gate_rejects_wrong_scope_in_bucket_without_business_objects() {
    let fixture = Fixture::new(1);
    assert!(fixture.items.iter().all(|item| item["bucket"] == BUCKET));
    let mock = Mock {
        owner_fault: Some(OwnerReadFault::WrongImportsScope),
        ..Mock::default()
    };
    let port = ObjectPort::new(fixture.inputs(), &mock).unwrap();
    let error = port
        .verify_target_owners(&|| mock.owner_checkpoint())
        .unwrap_err();
    assert!(
        error
            .to_string()
            .contains("对象桶 owner 不属于已登记 scope")
    );

    mock.assert_target_owner_requests(&TARGET_OWNER_BUCKETS[..4]);
    assert_eq!(
        mock.owner_checkpoints.lock().unwrap().as_slice(),
        &[0, 0, 1, 1, 2, 2, 3, 3, 4]
    );
    let directory = target_owner_failure(&fixture);
    let body = owner_body(SOURCE, "imports");
    assert_eq!(body.len(), owner_body(TARGET, "imports").len());
    assert_eq!(
        fs::read(directory.join("owner-imports.bin")).unwrap(),
        body.as_bytes()
    );
    assert_eq!(
        document::read(&directory.join("owner-imports.json")).unwrap(),
        json!({"ContentLength":body.len()})
    );
    assert_eq!(
        document::read(&directory.join("owner-imports.diagnostic.json")).unwrap(),
        json!({"operation":"get-object","returned":true,"checkpoint_passed":true})
    );
}

#[test]
fn preledger_target_owner_gate_rechecks_bound_test_toml_after_first_get() {
    let fixture = Fixture::new(1);
    let path = fixture
        .target_root
        .join(".local-tests/target/app.test.toml");
    let original = fs::read_to_string(&path).unwrap();
    let changed = original.replace(
        "access_key=\"private-target-example\"",
        "access_key=\"rotated-target-example\"",
    );
    assert!(changed != original, "目标凭据未轮换");
    assert_eq!(changed.len(), original.len());
    let mock = Mock {
        owner_fault: Some(OwnerReadFault::ChangeConfiguration {
            path: path.clone(),
            bytes: changed.as_bytes().to_vec(),
        }),
        ..Mock::default()
    };
    let port = ObjectPort::new(fixture.inputs(), &mock).unwrap();
    let error = port
        .verify_target_owners(&|| mock.owner_checkpoint())
        .unwrap_err();
    assert!(error.to_string().contains("应用配置绑定摘要已变化"));

    mock.assert_target_owner_requests(&TARGET_OWNER_BUCKETS[..1]);
    assert_eq!(
        mock.owner_checkpoints.lock().unwrap().as_slice(),
        &[0, 0, 1]
    );
    assert!(
        fs::read_to_string(&path).unwrap() == changed,
        "目标配置文件未保留轮换结果"
    );
    let rebound = app_configuration::configuration_value(
        &fixture.target_root,
        path.parent().unwrap(),
        "test",
    )
    .unwrap();
    assert_ne!(rebound["sha256"], fixture.target_configuration["sha256"]);
    assert_eq!(
        app_configuration::public_configuration(&fixture.target_root, &rebound).unwrap(),
        json!({"endpoint":TARGET_ENDPOINT,"region":REGION})
    );
    let directory = target_owner_failure(&fixture);
    let body = owner_body(TARGET, "avatar");
    assert_eq!(
        fs::read(directory.join("owner-avatar.bin")).unwrap(),
        body.as_bytes()
    );
    assert_eq!(
        document::read(&directory.join("owner-avatar.json")).unwrap(),
        json!({"ContentLength":body.len()})
    );
    assert_eq!(
        document::read(&directory.join("owner-avatar.diagnostic.json")).unwrap(),
        json!({"operation":"get-object","returned":true,"checkpoint_passed":false})
    );
}

fn target_owner_directory(fixture: &Fixture) -> PathBuf {
    let mut entries = fs::read_dir(&fixture.work).unwrap();
    let directory = entries.next().unwrap().unwrap().path();
    assert!(
        directory
            .file_name()
            .unwrap()
            .to_str()
            .unwrap()
            .starts_with("target-owners-")
    );
    assert!(entries.next().is_none());
    directory
}

fn target_owner_failure(fixture: &Fixture) -> PathBuf {
    let directory = target_owner_directory(fixture);
    assert_eq!(
        document::read(&directory.join("failure.json")).unwrap(),
        json!({"status":"target_owners_failed","error_type":"TargetOwnersObservationError","remote_writes":0})
    );
    assert!(!directory.join("verified.json").exists());
    directory
}
