use super::*;

struct Fixture {
    root: PathBuf,
    plan: Value,
    manifest: Document,
    failed: Document,
    report: Document,
    bindings: Value,
    writes: Value,
    summary: Value,
    current: Value,
    tasks: Value,
    digest: String,
}

fn doc(path: PathBuf, value: Value) -> Document {
    Document {
        path,
        raw: document::canonical_bytes(&value).unwrap(),
        value,
    }
}

impl Fixture {
    fn new() -> Self {
        let root = PathBuf::from(if cfg!(windows) {
            "D:/fixture"
        } else {
            "/fixture"
        });
        let work = root.join("copy");
        let binding = |name: &str| document::binding(&doc(root.join(name), json!({"name":name})));
        let mut tasks = Vec::new();
        let mut targets = Vec::new();
        let mut sources = Vec::new();
        for (key, _, _) in crate::recovery::inputs::domain::TARGET_DATABASES {
            let target = json!({"key":key,"server_uuid":"fixture","database":key});
            tasks.push(
                json!({"kind":"database","target":target,"tables":["example"],
                "relative":format!("databases/{key}.sql")}),
            );
            targets.push(target);
            sources.push(json!({"key":key,"tables":[{"table":"example"}]}));
        }
        let mut objects = vec![];
        for (index, bucket) in BUCKETS.iter().enumerate() {
            let mut entries = vec![];
            for i in 0..if index == 0 { 52 } else { 51 } {
                let original = format!("seed/entry-{i}");
                let digest = hex::encode(Sha256::digest(original.as_bytes()));
                entries.push(json!({"key":original,"bytes":10,"sha256":"a".repeat(64)}));
                tasks.push(json!({"kind":"object","bucket":bucket,"key":format!("measure/entry-{i}"),
                    "relative":format!("objects/{bucket}/{digest}.bin"),
                    "metadata":{"ContentType":"text/plain","CacheControl":null,"ContentDisposition":null,
                        "ContentEncoding":null,"ContentLanguage":null,"Expires":null,"WebsiteRedirectLocation":null,"Metadata":{}}}));
            }
            objects.push(json!({"bucket":bucket,"prefix":"seed/","entries":entries}));
        }
        let plan = json!({"work_dir":work,"target_side":"candidate","source":{"scope_id":"seed"},
            "target":{"scope_id":"measure","databases":targets}});
        let manifest = doc(
            root.join("manifest.json"),
            json!({"scope_id":"seed","databases":sources,"objects":objects}),
        );
        let bindings = json!({"target_side":"candidate","runtime_registration":binding("registration"),
            "target_plan":binding("target"),"record":binding("running"),"begin_receipt":binding("begin"),
            "backup_receipt":binding("backup")});
        let mut failed = bindings.clone();
        failed["command"] = json!("restore");
        failed["status"] = json!("failed");
        failed["plan_sha256"] = json!(document::hash(&plan).unwrap());
        failed["resource_images"] = json!({"before":binding("before")});
        let failed = doc(work.join("restore-candidate.json"), failed);
        let writes = json!({"databases":4,"objects":39,"created_unverified":38,"needs_reconciliation":1,
            "without_intent":217,"execution_root_sha256":"a".repeat(64),
            "bindings":(0..43).map(|i| json!({"intent_sha256":format!("{i:064x}"),
                "diagnostic_sha256":format!("{:064x}",i+50)})).collect::<Vec<_>>()});
        let mut current = json!({"databases":{},"objects":{},"redis":{}});
        for name in BUCKETS {
            let mut keys = BTreeSet::from(["measure/.ryframe-owner".to_owned()]);
            if name == "uploads" {
                keys.extend((0..39).map(|i| format!("measure/entry-{i}")));
            }
            current["objects"][name] = json!({"keys":keys});
        }
        let summary = json!({"present":39,"missing":217,"without_intent":217,"original_unresolved":1,
            "object_39":"present_verified","image_sha256":document::hash(&current).unwrap(),"generation_sha256":"b".repeat(64),
            "object_39_diagnostic":{"original_http_status":200,"original_http_source":"terminal_log_classification",
                "original_outcome":"needs_reconciliation","current_absent_head_statuses":null,
                "absence_after_success_response":false,"original_write_result_inferred":false,"automatic_retry_permitted":false}});
        let image = |name: &str| json!({"resource_image":binding(name),"files_sha256":"c".repeat(64),"absent":null});
        let report = doc(
            root.join("report.json"),
            json!({"format_version":1,"kind":"interrupted-copy-observation",
            "original_pid_absent":true,"structured_exit_receipt":false,"authoritative_exit":false,
            "remote_writes":0,"automatic_retry_permitted":false,"successor_authorized":false,
            "restore_qualified":false,"measurement_qualified":false,"copy_complete":false,
            "observation":{"bindings":bindings,"failed":document::binding(&failed),"manifest":document::binding(&manifest),
                "writes":writes,"before":failed.value["resource_images"]["before"],
                "observed":{"first":image("first"),"last":image("last"),"state":summary}}}),
        );
        let digest = report.sha256();
        Self {
            root,
            plan,
            manifest,
            failed,
            report,
            bindings,
            writes,
            summary,
            current,
            tasks: Value::Array(tasks),
            digest,
        }
    }

    fn evidence(&self) -> Evidence<'_> {
        Evidence {
            plan: &self.plan,
            manifest: &self.manifest,
            failed: &self.failed,
            bindings: &self.bindings,
            writes: &self.writes,
            report: &self.report,
            report_sha256: &self.digest,
            current_summary: &self.summary,
            current_image: &self.current,
        }
    }
}

#[test]
fn continuation_ledger_excludes_all_sql_and_the_observed_prefix() -> Result<()> {
    let f = Fixture::new();
    let directory = f.root.join("copy.continuation");
    let plan = Plan::derive(&f.evidence(), &f.tasks)?;
    let registration = plan.registration();
    let suffix = plan.remaining(&directory, registration)?;
    assert_eq!(suffix.len(), 217);
    assert_eq!(suffix, &f.tasks.as_array().unwrap()[43..]);
    assert!(
        suffix
            .iter()
            .all(|task| task["kind"] == "object" && task != &f.tasks[42])
    );
    assert!(plan.remaining(&f.root.join("copy"), registration).is_err());
    assert!(
        plan.remaining(&f.root.join("other.continuation"), registration)
            .is_err()
    );
    for field in [
        "bindings",
        "failed",
        "report",
        "ordered_tasks_sha256",
        "remaining_sha256",
        "operation",
        "first_object",
        "last_object",
        "automatic_retry_permitted",
        "extra",
    ] {
        let mut changed = registration.clone();
        changed[field] = json!("changed");
        assert!(plan.remaining(&directory, &changed).is_err(), "{field}");
    }
    let mut overlap = f.tasks.clone();
    overlap.as_array_mut().unwrap().swap(42, 43);
    assert!(Plan::derive(&f.evidence(), &overlap).is_err());
    for (left, right) in [(41, 42), (43, 44)] {
        let mut changed = f.tasks.clone();
        changed.as_array_mut().unwrap().swap(left, right);
        let reordered = Plan::derive(&f.evidence(), &changed)?;
        assert!(reordered.remaining(&directory, registration).is_err());
    }
    Ok(())
}

#[test]
fn continuation_rejects_missing_duplicate_foreign_or_modified_tasks() {
    let f = Fixture::new();
    for (index, field, value) in [
        (0, "target", json!({"key":"other"})),
        (4, "kind", json!("database")),
        (42, "key", json!("measure/.ryframe-owner")),
        (43, "bucket", json!("other")),
        (43, "key", json!("seed/entry-39")),
        (43, "relative", f.tasks[42]["relative"].clone()),
        (43, "extra", json!(true)),
        (259, "metadata", Value::Null),
    ] {
        let mut changed = f.tasks.clone();
        changed[index][field] = value;
        assert!(
            Plan::derive(&f.evidence(), &changed).is_err(),
            "{index}/{field}"
        );
    }
    let mut changed = f.tasks.clone();
    changed[43] = changed[42].clone();
    assert!(Plan::derive(&f.evidence(), &changed).is_err());
    changed.as_array_mut().unwrap().pop();
    assert!(Plan::derive(&f.evidence(), &changed).is_err());
}

#[test]
fn continuation_rejects_drift_between_sealed_observation_and_new_snapshot() {
    let mut f = Fixture::new();
    for field in [
        "generation_sha256",
        "image_sha256",
        "object_39",
        "missing",
        "present",
    ] {
        let mut summary = f.summary.clone();
        summary[field] = Value::Null;
        assert!(
            Plan::derive(
                &Evidence {
                    current_summary: &summary,
                    ..f.evidence()
                },
                &f.tasks
            )
            .is_err()
        );
    }
    for field in [
        "runtime_registration",
        "record",
        "target_plan",
        "backup_receipt",
    ] {
        let mut bindings = f.bindings.clone();
        bindings[field]["sha256"] = json!("d".repeat(64));
        assert!(
            Plan::derive(
                &Evidence {
                    bindings: &bindings,
                    ..f.evidence()
                },
                &f.tasks
            )
            .is_err()
        );
    }
    assert!(
        Plan::derive(
            &Evidence {
                report_sha256: &"0".repeat(64),
                ..f.evidence()
            },
            &f.tasks
        )
        .is_err()
    );
    f.summary["object_39"] = json!("absent");
    f.report.value["observation"]["observed"]["state"] = f.summary.clone();
    f.report = doc(f.report.path, f.report.value);
    f.digest = f.report.sha256();
    assert!(Plan::derive(&f.evidence(), &f.tasks).is_err());
}
