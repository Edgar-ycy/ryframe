//! 使用内存文档和隔离临时目录，测试不启动服务、修改真实账本或执行脚本。
use super::*;
use std::path::PathBuf;

fn doc(path: PathBuf, value: Value) -> Document {
    Document {
        path,
        raw: document::canonical_bytes(&value).unwrap(),
        value,
    }
}

fn proof(path: PathBuf) -> Value {
    binding(&doc(path, json!({"fixture":true})))
}

fn actor(path: &Path, pid: u32) -> Value {
    json!({"pid":pid,"started":pid.to_string(),"executable":path})
}

fn runtime(request: &Value, output: PathBuf, pid: u32, run_id: &str) -> Value {
    let path = Path::new(request["tool"]["path"].as_str().unwrap());
    json!({"format_version":3,"output":output,"request_sha256":hash(request).unwrap(),
        "supervisor":actor(&output.join("monitor.exe"),pid+1),"process":actor(path,pid),
        "facts":{"run_id":run_id},"redis":{"platform":"windows","port":request["port"],
        "pid":pid,"started":pid.to_string(),"executable":path,"sha256":request["tool"]["sha256"],
        "configuration":request["configuration"],"tool":request["tool"],"run_id":run_id}})
}

fn scenario(test: impl FnOnce(Evidence<'_>)) {
    let base = Path::new(env!("CARGO_MANIFEST_DIR")).join("measurement-model");
    let run = base.join("service-run");
    let output = run.join("lifecycle-0005");
    let scope = "fixture-candidate-unit";
    let service = format!("services-{scope}");
    let environment = proof(base.join("environment.json"));
    let review = proof(base.join("review.json"));
    let manifest = doc(
        run.join("manifest.json"),
        json!({"format_version":1,
        "kind":"reference-fixture-service-run","scope_id":service,"review":review,
        "bootstrap":proof(base.join("bootstrap.json")),"execution_backend":base,"data_directory_was_empty":true}),
    );
    let redis_request = doc(
        run.join("redis/request.json"),
        json!({"format_version":3,"scope_id":service,
        "port":12345,"tool":{"platform":"windows","path":base.join("redis.exe"),"sha256":"a".repeat(64)},
        "configuration":proof(base.join("redis.conf")),"previous_identity":null,"previous_run_id":null}),
    );
    let old = runtime(
        &redis_request.value,
        run.join("redis"),
        101,
        &"a".repeat(40),
    );
    let cache = doc(
        run.join("results/0002.json"),
        json!({"service":"redis","remote_writes":0,
        "runtime":old,"request_sha256":old["request_sha256"]}),
    );
    let storage = doc(
        run.join("results/0001.json"),
        json!({
        "sha256":"a".repeat(64),"identity":actor(&base.join("rustfs.exe"),201),
        "tree":proof(run.join("rustfs/rustfs-tree.json")),"launch_receipt":proof(run.join("rustfs/launch.json")),
        "process_receipt":proof(run.join("rustfs/process.json"))}),
    );
    let rustfs = proof(run.join("rustfs/request.json"));
    let mut rows = vec![
        json!({"stage":"storage-target","number":1,"status":"passed","mode":"initial",
            "result":binding(&storage),"sources":{"request":rustfs}}),
        json!({"stage":"cache-target","number":2,"status":"passed","mode":"initial",
            "result":binding(&cache),"sources":{"request":binding(&redis_request),"environment":environment}}),
        json!({"stage":"fixture-buckets","number":3,"status":"passed","mode":"prepare",
            "sources":{"environment":environment}}),
    ];
    let ledger = |items: &[Value]| {
        doc(
            run.join("state.json"),
            json!({"format_version":1,
        "manifest":binding(&manifest),"attempts":items}),
        )
    };
    let original = binding(&ledger(&rows));
    let failure = proof(run.join("redis/failed.json"));
    let exit = proof(run.join("redis/exited.json"));
    let evidence = json!({"kind":"windows-mixed-service-termination","variant":"windows-monitor-exited-redis-job-closed",
        "normal_job_exit_proof":null,"rustfs_request":rustfs,"rustfs_tree":storage.value["tree"],
        "redis_request":binding(&redis_request),"redis_incident":{"kind":"windows-redis-accepted-failure",
        "bindings":{"redis_failed.json":failure,"redis_exited.json":exit},"windows_closed":{
        "state":"stopped","failure":failure,"exit":exit,"process":old["process"],"supervisor":old["supervisor"]}}});
    let incident = doc(
        run.join("lifecycle-0004/external-termination.json"),
        json!({
        "format_version":4,"kind":"reference-fixture-external-termination","run":run,
        "owner":original,"normal_shutdown_proof":null,"remote_writes":0,"resources_deleted":false,
        "observation":{"status":"external-termination-unreconciled","evidence":evidence}}),
    );
    let recover = doc(
        run.join("results/0004.json"),
        json!({"run":run,"remote_writes":0,"resources_deleted":false,
        "operation":"recover","status":"external_termination_reconciled","owner":original,"evidence":binding(&incident)}),
    );
    rows.push(
        json!({"stage":"fixture-services","number":4,"status":"passed","mode":"recover",
        "sources":{"state_before":original},"result":binding(&recover)}),
    );
    let predecessor = binding(&ledger(&rows));
    let mut next = redis_request.value.clone();
    next["previous_identity"] = old["process"].clone();
    next["previous_run_id"] = old["redis"]["run_id"].clone();
    let successor_request = doc(output.join("redis/request.json"), next);
    let previous = json!({"kind":"initial","rustfs":binding(&storage),"redis":binding(&cache)});
    let controller = proof(run.join("controller-0005.json"));
    let generation = doc(
        output.join("restart.json"),
        json!({
        "kind":"reference-fixture-service-generation","format_version":1,"run":run,"attempt":5,
        "owner":predecessor,"predecessor":binding(&recover),"previous_generation":previous,
        "controller":controller,"remote_writes":0,"resources_deleted":false,"services":{"redis":"running","rustfs":"running"},
        "redis":{"request":binding(&successor_request),"runtime":runtime(&successor_request.value,output.join("redis"),301,&"b".repeat(40))},
        "rustfs":{"storage":{"identity":actor(&base.join("rustfs.exe"),401),"sha256":storage.value["sha256"]}}}),
    );
    let restart = doc(
        run.join("results/0005.json"),
        json!({"operation":"restart","status":"services_restarted",
        "run":run,"remote_writes":0,"resources_deleted":false,"previous_generation":previous,
        "controller":controller,"generation":binding(&generation)}),
    );
    rows.push(json!({"stage":"fixture-services","number":5,"status":"passed","mode":"restart",
        "sources":{"state_before":predecessor,"restart_predecessor":binding(&recover)},"result":binding(&restart)}));
    let state = ledger(&rows);
    let namespace = format!("ryframe:{{{scope}}}:");
    let key = format!("{namespace}.ryframe-owner");
    let owner = format!("ryframe-owner:v1:{scope}:redis");
    let sentinel = "devex-fresh:test";
    let redis = json!({"keys":[key],"owner":owner,"sentinel":sentinel});
    let request = doc(
        base.join("request.json"),
        json!({"kind":"devex-clone-fresh-target","format_version":1,
        "id":"test","side":"candidate","target":{"scope_id":scope},"review":review,"execution_backend":{"path":base},
        "storage":{"rustfs":storage.value,"redis":old["redis"]},"configuration_sha256":"b".repeat(64),
        "reset":{"sentinel_key":format!("ryframe:devex-fresh:{scope}:sentinel"),"sentinel_value":sentinel}}),
    );
    let initialized = doc(
        base.join("initialized.json"),
        json!({"format_version":1,"status":"fresh_target_initialized",
        "id":"test","scope_id":scope,"controlled_generation_never_started":true,"external_writers_discovered":false,
        "history":{"request.json":{"bytes":request.raw.len(),"sha256":request.sha256()}},"redis":redis,
        "generation":{"request_sha256":hash(&request.value).unwrap(),"configuration_sha256":"b".repeat(64),
        "storage":request.value["storage"],"selected":{"scope_id":scope,"redis":{
        "namespace":namespace,"ownership_key":key,"ownership_value":owner}}}}),
    );
    let registration = doc(
        base.join("registration.json"),
        json!({"kind":"devex-clone-fresh-target-registration",
        "format_version":1,"request":binding(&request),"target_directory":base,"environment":environment,
        "storage_run":{"path":run,"manifest":binding(&manifest),"state":original}}),
    );
    let plan = doc(
        base.join("plan.json"),
        json!({"kind":"restore-reference-target-plan","format_version":2,
        "target_side":"candidate","product_plan":{"scope_id":scope},"fresh_target":{"registration":binding(&registration),
        "initialized":binding(&initialized),"environment":environment}}),
    );
    let image = |name: &str, phase: &str| {
        doc(
            base.join(name),
            json!({"kind":"restore-reference-resource-image",
        "format_version":1,"target_plan":binding(&plan),"phase":phase,"image":{"redis":redis}}),
        )
    };
    let before = image("before.json", "before");
    let first = image("first.json", "failure-after");
    let last = image("last.json", "failure-after");
    let report = doc(
        base.join("report.json"),
        json!({"kind":"interrupted-copy-observation",
        "format_version":1,"remote_writes":0,"original_pid_absent":true,"authoritative_exit":false,
        "automatic_retry_permitted":false,"copy_complete":false,"measurement_qualified":false,
        "restore_qualified":false,"structured_exit_receipt":false,"successor_authorized":false,
        "observation":{"bindings":{"target_plan":binding(&plan),"target_side":"candidate"},"before":binding(&before),
        "writes":{"databases":4,"objects":39,"created_unverified":38,"needs_reconciliation":1,"without_intent":217},
        "observed":{"first":{"resource_image":binding(&first)},"last":{"resource_image":binding(&last)},
        "state":{"present":39,"missing":217,"original_unresolved":1,"object_39":"present_verified",
        "image_sha256":hash(&first.value["image"]).unwrap()}}}}),
    );
    test(Evidence {
        plan: &plan,
        registration: &registration,
        request: &request,
        initialized: &initialized,
        report: &report,
        report_sha256: &report.sha256(),
        before: &before,
        first: &first,
        last: &last,
        manifest: &manifest,
        state: &state,
        storage: &storage,
        cache: &cache,
        redis_request: &redis_request,
        recover: &recover,
        incident: &incident,
        restart: &restart,
        generation: &generation,
        successor_request: &successor_request,
    });
}

#[test]
fn measurement_markers_require_empty_or_complete_image_and_never_resend() {
    scenario(|e| {
        let model = e.verify().unwrap();
        let after = model.after();
        let root = tempfile::tempdir().unwrap();
        let run = root.path().join("service-run");
        let work = root.path().join("work");
        let output = run.join("lifecycle-0005");
        std::fs::create_dir_all(&output).unwrap();
        let classify = |image: &Value| model.classify(image, &run, &work);
        assert!(classify(&empty_image()).is_err());
        std::fs::create_dir(&work).unwrap();
        assert_eq!(classify(&empty_image()).unwrap(), "empty");
        assert_eq!(classify(after).unwrap(), "registered_markers");
        for (field, value) in [
            ("sentinel", Value::Null),
            ("owner", json!("other")),
            ("keys", json!(["extra"])),
        ] {
            let mut drift = after.clone();
            drift[field] = value;
            assert!(classify(&drift).is_err());
        }
        for invalid in [
            Value::Null,
            json!({}),
            json!({"keys":[]}),
            json!({"keys":[],"owner":null,"sentinel":null,"extra":null}),
        ] {
            assert!(classify(&invalid).is_err());
        }
        for path in [
            run.join("target-cache-markers"),
            work.join("target-cache-markers"),
            run.join("lifecycle-0006"),
        ] {
            std::fs::create_dir(&path).unwrap();
            assert!(classify(after).is_err());
            assert!(classify(&empty_image()).is_err());
            std::fs::remove_dir(&path).unwrap();
        }
        for path in [
            run.join("marker-intent.json"),
            work.join(".marker-intent.json.123.pending"),
            output.join("marker-intent.json"),
            output.join("markers-after.json"),
        ] {
            std::fs::write(&path, b"{}").unwrap();
            assert!(classify(after).is_err());
            assert!(classify(&empty_image()).is_err());
            std::fs::remove_file(&path).unwrap();
        }
    });
}

#[test]
fn measurement_markers_reject_unrelated_observation_or_ledger() {
    scenario(|e| {
        assert!(
            Evidence {
                report_sha256: "",
                ..e
            }
            .verify()
            .is_err()
        );
        assert!(Evidence { first: e.last, ..e }.verify().is_err());
        assert!(
            Evidence {
                before: e.first,
                ..e
            }
            .verify()
            .is_err()
        );
        assert!(
            Evidence {
                successor_request: e.redis_request,
                ..e
            }
            .verify()
            .is_err()
        );
        let mut state = e.state.clone();
        state.value["attempts"]
            .as_array_mut()
            .unwrap()
            .push(json!({"mode":"restart"}));
        assert!(Evidence { state: &state, ..e }.verify().is_err());
        let mut state = e.state.clone();
        state.value["attempts"][1]["extra"] = json!(true);
        state.raw = document::canonical_bytes(&state.value).unwrap();
        assert!(Evidence { state: &state, ..e }.verify().is_err());
    });
}

#[test]
fn measurement_markers_refuse_namespace_drift_and_reused_runtime() {
    scenario(|e| {
        let mut initialized = e.initialized.value.clone();
        initialized["generation"]["selected"]["redis"]["namespace"] = json!("other");
        assert!(check_initial(&e.request.value, &initialized, &binding(e.request)).is_err());
        let mut request = e.request.value.clone();
        request["reset"]["sentinel_key"] = json!("other");
        let mut initialized = e.initialized.value.clone();
        initialized["generation"]["request_sha256"] = json!(hash(&request).unwrap());
        assert!(check_initial(&request, &initialized, &binding(e.request)).is_err());
        let output = e.successor_request.path.parent().unwrap();
        let mut runtime = e.generation.value["redis"]["runtime"].clone();
        runtime["redis"]["run_id"] = e.cache.value["runtime"]["redis"]["run_id"].clone();
        assert!(check_runtime(&e.successor_request.value, &runtime, output).is_err());
    });
}
