use super::*;
use std::path::PathBuf;

#[test]
fn resumed_measurement_preserves_primary_and_terminal_failures() {
    let primary = || -> Result<usize> { Err("原观察失败".into()) };
    let end = || -> Result<()> { Err("归档身份漂移".into()) };
    let both = finish(primary(), end()).unwrap_err().to_string();
    assert!(both.contains("原观察失败") && both.contains("归档身份漂移"));
    assert_eq!(
        finish(primary(), Ok(())).unwrap_err().to_string(),
        "原观察失败"
    );
    assert_eq!(
        finish(Ok(3), end()).unwrap_err().to_string(),
        "归档身份漂移"
    );
    assert_eq!(finish(Ok(3), Ok(())).unwrap(), 3);
}

fn doc(path: PathBuf, value: Value) -> Document {
    Document {
        path,
        raw: document::canonical_bytes(&value).unwrap(),
        value,
    }
}

fn sample(
    adjust: impl FnOnce(&mut Value),
    change: impl FnOnce(&mut Original<'_>, &mut Sealed<'_>, &mut Document),
) -> Result<Value> {
    sample_with(adjust, change, |_, _| {})
}

fn sample_with(
    adjust: impl FnOnce(&mut Value),
    change: impl FnOnce(&mut Original<'_>, &mut Sealed<'_>, &mut Document),
    mutate: impl FnOnce(&mut Value, &mut Value),
) -> Result<Value> {
    let root = PathBuf::from(if cfg!(windows) {
        r"C:\offline"
    } else {
        "/offline"
    });
    let work = root.join("copy");
    let base = |name: &str, value| doc(root.join(name), value);
    let scope = "test-scope";
    let plan = json!({"target_side":"candidate","source":{"scope_id":"seed"},"target":{"scope_id":scope},"work_dir":work});
    let mut buckets = vec![json!({"entries":[]}); 5];
    buckets[0]["entries"] = json!(vec![Value::Null; 256]);
    let mut databases = vec![json!({"tables":[{"table":"sys_post","rows":25000}]}); 4];
    databases[0]["tables"]
        .as_array_mut()
        .unwrap()
        .push(json!({"table":"sys_tenant","rows":11}));
    let manifest = base(
        "manifest.json",
        json!({"id":"backup","scope_id":"seed","captured_at":"2026-01-01T00:00:00Z",
        "objects":buckets,"databases":databases}),
    );
    let measurement_review = base(
        "review.json",
        json!({"kind":Kind::MEASUREMENT,"scopes":{"candidate":{"scope_id":scope}}}),
    );
    let mut review_binding = binding(&measurement_review);
    review_binding["canonical_sha256"] = json!(document::hash(&measurement_review.value)?);
    let request = base(
        "request.json",
        json!({"target":{"scope_id":scope},"side":"candidate","review":review_binding}),
    );
    let product_plan = json!({"id":"drill","backup_id":"backup","scope_id":scope,"fault_at":"2026-01-01T00:00:00Z","databases":[],
        "object_endpoint":"endpoint","object_prefix":"prefix","api_ready_url":"api","worker_ready_url":"worker","frontend_sha":"a".repeat(40)});
    let running = doc(
        work.join("begin.json"),
        json!({"status":"running","plan":product_plan,"plan_hash":product_hash(&product_plan)?,
        "started_at":"2026-01-01T00:01:00Z","recovered_at":manifest.value["captured_at"],"completed_at":null,"failure":null,"data_verified_at":null}),
    );
    let mut timeout = running.value.clone();
    timeout["status"] = json!("failed");
    timeout["completed_at"] = json!("2026-01-01T01:01:00.000001Z");
    timeout["failure"] = json!("参数校验失败: 恢复演练超过 60 分钟或时钟发生回退");
    let bound = |name: &str| binding(&base(name, json!({"name":name})));
    let mut product = base(
        "product.json",
        json!({"product_failure":timeout,"product_observed_at":["2026-01-01T02:00:00.000000Z","2026-01-01T02:01:00.000000Z"],"observations":[bound("first/measurement/image.json"),bound("last/measurement/image.json")]}),
    );
    let target = base(
        "target.json",
        json!({"target_side":"candidate","format_version":2,"product_plan":product_plan,"backup_receipt":bound("backup.json")}),
    );
    let bindings = json!({"target_side":"candidate","target_plan":binding(&target),"backup_receipt":target.value["backup_receipt"],
        "record":binding(&running),"begin_receipt":bound("begin-receipt.json"),"runtime_registration":bound("runtime.json")});
    let mut failure = bindings.clone();
    failure.as_object_mut().unwrap().extend(json!({"command":"restore","status":"failed","plan_sha256":document::hash(&plan)?,
        "started_at":"2026-01-01T00:03:00Z","completed_at":"2026-01-01T01:00:00Z","failure":{"error_type":"ReferenceRestoreFailure"},
        "resource_images":{"before":bound("before.json")}}).as_object().unwrap().clone());
    let failed = doc(work.join("restore-candidate.json"), failure);
    let writes = json!({"databases":4,"objects":39,"created_unverified":38,"needs_reconciliation":1,"without_intent":217,"bindings":vec![Value::Null;43]});
    let mut original = Original {
        plan: &plan,
        target: &target,
        request: &request,
        measurement_review: &measurement_review,
        manifest: &manifest,
        running: &running,
        failed: &failed,
        bindings: &bindings,
        writes: &writes,
    };
    let mut copy = json!({"failed":binding(&failed),"writes":writes,"bindings":bindings,"before":failed.value["resource_images"]["before"],
        "manifest":binding(&manifest),"observed":{"state":{"object_39":"present_verified","present":39,"missing":217}}});
    let report = base(
        "observation.json",
        json!({"kind":"interrupted-copy-observation","observation":copy}),
    );
    let directory = work.with_added_extension("continuation");
    let registration = json!({"format_version":1,"kind":"interrupted-copy-object-continuation","scope_id":scope,"directory":directory,
        "bindings":bindings,"failed":binding(&failed),"report":binding(&report),"manifest":binding(&manifest),"plan_sha256":document::hash(&plan)?,
        "ordered_tasks_sha256":"b".repeat(64),"remaining_sha256":"c".repeat(64),"reconciled_object":39,"first_object":40,"last_object":256,
        "operation":"put-if-absent","automatic_retry_permitted":false});
    let key = |ordinal: usize| format!("{scope}/item-{ordinal:03}");
    let owner = format!("{scope}/.ryframe-owner");
    let mut observed = json!({});
    for bucket in domain::BUCKETS {
        observed[bucket] = json!({"keys":[owner],"owner":{"bytes":13,"sha256":"e".repeat(64)}});
    }
    let keys = |limit: usize| {
        std::iter::once(owner.clone())
            .chain((1..=limit).map(key))
            .collect::<Vec<_>>()
    };
    observed["uploads"]["keys"] = json!(keys(39));
    let state = bound("state.json");
    let db = json!({"a":{},"b":{},"c":{},"d":{}});
    let redis = json!({"owner":"original","sentinel":"original"});
    let image = json!({"binding":{"report":binding(&report),"state":state,"target_plan":binding(&target)},
        "inventory":{"observations":db},"generation_sha256":"a".repeat(64),"objects":observed,"redis":redis});
    let pending = (40..=256)
        .map(|ordinal| json!({"ordinal":ordinal,"bucket":"uploads","target_key":key(ordinal)}))
        .collect::<Vec<_>>();
    let mut review_value = json!({"format_version":2,"kind":"p16-r2-object-reconciliation-review","ready_for_execution":false,
        "successor_authorized":false,"restore_qualified":false,"measurement_qualified":false,
        "scope":scope,"source_scope":"seed","observation":binding(&report),"old_failed":binding(&failed),
        "original_bindings":bindings,"manifest":binding(&manifest),"registration":registration,
        "marker_close":bound("marker-close.json"),"current_state":state,"current_generation_sha256":"a".repeat(64),
        "current_image_sha256":document::hash(&image)?,"pending":pending,
        "current":{"image":image,"summary":{"redis_state":"registered_markers"}}});
    observed["uploads"]["keys"] = json!(keys(256));
    let expected = json!({"databases":db,"objects":observed,"redis":redis});
    let phase = "result.json.continuation-evidence/restore-candidate-after";
    let mut receipts = (0..256)
        .map(|index| bound(&format!("{phase}/object-uploads-{index}/observation.json")))
        .collect::<Vec<_>>();
    receipts.push(bound(&format!("{phase}/object-heads/verified.json")));
    let mut after = json!({"format_version":1,"kind":"restore-reference-resource-image","phase":"after","target_plan":binding(&target),
        "image":expected,"inventory":bound(&format!("{phase}/inventory/inventory.json")),
        "expected_sha256":document::hash(&expected)?,"matches_expected":true,"object_observations":receipts});
    mutate(&mut review_value, &mut after);
    let review = base("reconcile.json", review_value);
    let file = base(&format!("{phase}/image.json"), after);
    let approval = base(
        "approval.json",
        json!({"format_version":1,"kind":"interrupted-copy-object-approval","operation":"put-if-absent",
        "observation":binding(&report),"review":binding(&review),"scope_id":scope}),
    );
    let ledger = doc(directory.join("registration.json"), registration.clone());
    let mut files = vec![];
    let mut item = |d: &Document| {
        files.push(
            json!({"type":"file","path":d.path.file_name().unwrap().to_str().unwrap(),
        "bytes":d.raw.len(),"sha256":d.sha256()}),
        )
    };
    item(&ledger);
    let mut objects = Vec::new();
    for i in 40..=256 {
        for name in ["claim", "intent", "diagnostic", "provisional"] {
            let file = doc(
                directory.join(format!("{name}-{i:03}.json")),
                json!({"ordinal":i,"kind":name}),
            );
            item(&file);
            if name == "provisional" {
                objects.push(binding(&file));
            }
        }
    }
    let inventory = Value::Array(files);
    copy["observed"] = json!({"before":{"resource_image":bound("prefix.json"),"absent":null,"files_sha256":"d".repeat(64)},
        "after":binding(&file),"evidence_sha256":"f".repeat(64),"ledger_sha256":document::hash(&inventory)?,"preserved_objects":39,"conditional_creates":217,
        "provisional":{"format_version":1,"kind":"continuation-objects-provisional","registration":binding(&ledger),
            "objects":objects,"copy_complete":false,"restore_qualified":false,"measurement_qualified":false,"automatic_retry_permitted":false}});
    adjust(&mut copy);
    let result = base(
        "result.json",
        json!({"format_version":1,"kind":"interrupted-copy-object-continuation-result",
        "copy":{"format_version":1,"kind":"interrupted-measurement-object-continuation","observation":binding(&report),
            "review":binding(&review),"copy":copy,"product_updated":false,"restore_qualified":false,"measurement_qualified":false,"automatic_retry_permitted":false},
        "authority":binding(&approval),"observation":binding(&report),"review":binding(&review),
        "restore_qualified":false,"measurement_qualified":false,"automatic_retry_permitted":false}),
    );
    let seal = base(
        "result.json.published.json",
        json!({"format_version":1,"kind":"interrupted-copy-object-continuation-published",
        "result":binding(&result),"authority":binding(&approval)}),
    );
    let mut sealed = Sealed {
        result: &result,
        seal: &seal,
        approval: &approval,
        report: &report,
        review: &review,
        ledger: &ledger,
        registration: &registration,
        inventory: &inventory,
        after: AfterImage {
            file: &file,
            expected: &expected,
        },
    };
    change(&mut original, &mut sealed, &mut product);
    project_verified(&original, &sealed, &product)
}

#[test]
fn resumed_measurement_binds_original_failure_and_is_never_a_completed_record() -> Result<()> {
    let copy = sample(|_| {}, |_, _, _| {})?;
    assert_eq!(copy["kind"], KIND);
    assert_eq!(copy["format_version"], 2);
    assert_eq!(copy["verified_objects"], 256);
    assert_eq!(copy["current_generation_sha256"], "a".repeat(64));
    assert_eq!(copy["restore_qualified"], false);
    assert_eq!(copy["automatic_retry_permitted"], false);
    for name in ["record", "completed", "status", "result"] {
        assert!(copy.get(name).is_none());
    }
    assert!(sample(|_| {}, |_, s, _| s.seal = s.result).is_err());
    assert!(sample(|_| {}, |o, _, _| o.measurement_review = o.request).is_err());
    assert!(sample(|_| {}, |_, s, _| s.after.expected = s.inventory).is_err());
    assert!(sample(|_| {}, |o, _, _| o.failed = o.running).is_err());
    Ok(())
}

#[test]
fn resumed_measurement_rejects_resealed_scope_counts_or_wrong_order() {
    for (pointer, value) in [
        ("/observed/preserved_objects", json!(38)),
        ("/observed/conditional_creates", json!(218)),
        ("/observed/evidence_sha256", Value::Null),
        ("/observed/provisional/copy_complete", json!(true)),
        (
            "/observed/provisional/automatic_retry_permitted",
            json!(true),
        ),
        (
            "/observed/provisional/objects/216/sha256",
            json!("b".repeat(64)),
        ),
        ("/observed/ledger_sha256", json!("e".repeat(64))),
        ("/failed/bytes", json!(1)),
        ("/writes/objects", json!(40)),
        ("/bindings/target_side", json!("base")),
        ("/observed/after/bytes", json!(1)),
    ] {
        assert!(
            sample(
                |copy| *copy.pointer_mut(pointer).unwrap() = value,
                |_, _, _| {}
            )
            .is_err(),
            "{pointer}"
        );
    }
    assert!(
        sample(
            |copy| copy["observed"]["provisional"]["objects"]
                .as_array_mut()
                .unwrap()
                .swap(0, 1),
            |_, _, _| {}
        )
        .is_err()
    );
}

#[test]
fn resumed_measurement_requires_the_exact_expired_product_failure() {
    for (pointer, value) in [
        (
            "/product_failure/completed_at",
            json!("2026-01-01T01:01:00.000000Z"),
        ),
        ("/product_failure/status", json!("succeeded")),
        ("/product_failure/failure", json!("unrelated")),
        ("/product_failure/plan/scope_id", json!("other")),
        (
            "/product_observed_at/1",
            json!("2026-01-01T01:59:59.000000Z"),
        ),
    ] {
        assert!(
            sample(
                |_| {},
                |_, _, p| *p.value.pointer_mut(pointer).unwrap() = value
            )
            .is_err(),
            "{pointer}"
        );
    }
}

#[test]
fn resumed_measurement_rejects_unbound_fifth_or_replayed_range() {
    for (pointer, value) in [
        ("/format_version", json!(1)),
        ("/current_generation_sha256", json!("f".repeat(64))),
        ("/current_state/bytes", json!(1)),
        ("/marker_close", Value::Null),
        ("/registration/reconciled_object", json!(38)),
        ("/current/summary/redis_state", json!("empty")),
        ("/pending/0/target_key", json!("test-scope/item-039")),
        ("/pending/216/ordinal", json!(255)),
        ("/pending/216/bucket", json!("imports")),
    ] {
        assert!(
            sample_with(
                |_| {},
                |_, _, _| {},
                |review, _| *review.pointer_mut(pointer).unwrap() = value
            )
            .is_err(),
            "{pointer}"
        );
    }
}

#[test]
fn resumed_measurement_rechecks_fifth_against_complete_after_image() {
    for pointer in [
        "/current/image/inventory/observations/a",
        "/current/image/objects/avatar/owner",
        "/current/image/objects/uploads/keys/39",
        "/current/image/redis/sentinel",
    ] {
        assert!(
            sample_with(
                |_| {},
                |_, _, _| {},
                |review, _| {
                    *review.pointer_mut(pointer).unwrap() = json!("other");
                    review["current_image_sha256"] =
                        json!(document::hash(&review["current"]["image"]).unwrap());
                }
            )
            .is_err(),
            "{pointer}"
        );
    }
    for pointer in [
        "/inventory/path",
        "/object_observations/0",
        "/object_observations/38",
        "/object_observations/255/sha256",
        "/object_observations/256/path",
    ] {
        assert!(
            sample_with(
                |_| {},
                |_, _, _| {},
                |_, after| *after.pointer_mut(pointer).unwrap() = Value::Null
            )
            .is_err(),
            "{pointer}"
        );
    }
    assert!(
        sample_with(
            |_| {},
            |_, _, _| {},
            |_, after| after["object_observations"]
                .as_array_mut()
                .unwrap()
                .swap(38, 39)
        )
        .is_err()
    );
}
