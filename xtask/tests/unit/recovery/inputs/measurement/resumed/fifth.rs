use super::*;
use std::path::PathBuf;

fn doc(path: PathBuf, value: Value) -> Document {
    Document {
        path,
        raw: document::canonical_bytes(&value).unwrap(),
        value,
    }
}

fn fixture(
    run_test: impl FnOnce(&Fifth<'_>, &Document, &Value, &Document, &Value, &Value) -> Result<()>,
) -> Result<()> {
    let path = if cfg!(windows) {
        PathBuf::from(r"C:\example\service-run")
    } else {
        PathBuf::from("/example/service-run")
    };
    let state_path = path.join("state.json");
    let descriptor = |name: &str| binding(&doc(path.join(name), json!({"name":name})));
    let manifest = descriptor("manifest.json");
    let rustfs = descriptor("storage.json");
    let redis = descriptor("cache.json");
    let initial = json!({"kind":"initial","rustfs":rustfs,"redis":redis});
    let mut ledger = json!({"manifest":manifest,"attempts":[
        {"stage":"storage-target","mode":"initial","number":1,"status":"passed","result":rustfs},
        {"stage":"cache-target","mode":"initial","number":2,"status":"passed","result":redis},
        {"stage":"fixture-buckets","mode":"prepare","number":3,"status":"passed"}
    ]});
    let first = binding(&doc(state_path.clone(), ledger.clone()));
    let run = json!({"path":path,"manifest":manifest,"state":first});
    let registration = doc(path.join("registration.json"), json!({"storage_run":run}));
    let held = descriptor("recovered.json");
    ledger["attempts"]
        .as_array_mut()
        .unwrap()
        .push(json!({"stage":"fixture-services","mode":"recover",
        "number":4,"status":"passed","result":held,"sources":{"state_before":first}}));
    let previous = binding(&doc(state_path.clone(), ledger.clone()));
    let storage = json!({"tree":descriptor("tree.json"),"identity":{"created":"sample"}});
    let runtime = json!({"attempt":5});
    let generation = doc(
        path.join("lifecycle-0005/restart.json"),
        json!({
            "previous_generation":initial,"run":path,"attempt":5,"owner":previous,"predecessor":held,
            "services":{"redis":"running","rustfs":"running"},"redis":{"runtime":runtime},"rustfs":{"storage":storage}
        }),
    );
    let restart = doc(
        path.join("restarted.json"),
        json!({"previous_generation":initial,"generation":binding(&generation)}),
    );
    ledger["attempts"].as_array_mut().unwrap().push(json!({"stage":"fixture-services","mode":"restart",
        "number":5,"status":"passed","result":binding(&restart),"sources":{"state_before":previous,"restart_predecessor":held}}));
    let state = doc(state_path, ledger);
    let initialized = descriptor("initialized.json");
    let mut intent = json!({"format_version":1,"kind":"devex-clone-independent-b1-arm-intent",
        "target_side":"candidate","target_registration":binding(&registration),"initialized":initialized,
        "target_storage_run":selected(&run,initial),"target_storage_state":first,"source_state":descriptor("source.json"),
        "remote_writes":0,"restore_qualified":false});
    let original = doc(path.join("intent.json"), intent.clone());
    intent["target_storage_run"] = selected(&run, binding(&restart));
    intent["target_storage_state"] = binding(&state);
    let report = doc(
        path.join("report.json"),
        json!({"request":descriptor("input.json"),"observation":{"observed":{"state":{
        "object_39":"present_verified","original_unresolved":1,"object_39_diagnostic":{
        "original_outcome":"needs_reconciliation","original_write_result_inferred":false,"automatic_retry_permitted":false}}}}}),
    );
    let target = descriptor("plan.json");
    let observed = json!({"initialized":initialized,"registration":binding(&registration),"state":binding(&state),
        "restart":binding(&restart),"generation":binding(&generation),"target_plan":target,"report":binding(&report)});
    let mut ordered = vec![json!({"kind":"database"}); 4];
    let mut pending = Vec::new();
    let mut keys = BTreeSet::from(["example/.ryframe-owner".to_owned()]);
    for ordinal in 1..=256 {
        let key = format!("example/{ordinal}");
        let file = format!("backup/{ordinal}");
        ordered.push(json!({"kind":"object","bucket":"uploads","key":key,"relative":file,"metadata":{"ContentType":"example"}}));
        if ordinal <= 39 {
            keys.insert(key);
        } else {
            pending.push(json!({"ordinal":ordinal,"bucket":"uploads","target_key":key,"backup_file":file,"content_type":"example"}));
        }
    }
    let tasks = json!(ordered);
    let claims = json!({"operation":"put-if-absent","automatic_retry_permitted":false,"first_object":40,"last_object":256,
        "reconciled_object":39,"scope_id":"example","report":binding(&report),"bindings":{"target_plan":target},
        "ordered_tasks_sha256":document::hash(&tasks)?,"remaining_sha256":document::hash(&json!(&ordered[43..]))?});
    let image = json!({"binding":observed,"objects":{"uploads":{"keys":keys}},"contents":{},"redis":{},
        "inventory":{"observations":{}},"generation_sha256":document::hash(&generation.value)?,"tasks_sha256":claims["ordered_tasks_sha256"]});
    let close = doc(
        path.join("markers.json"),
        json!({"kind":"measurement-marker-close","status":"confirmed","target_plan":target,
        "report":binding(&report),"state":binding(&state),"operation":{"status":"confirmed","current":{"image":image}}}),
    );
    let review = json!({"format_version":2,"kind":"p16-r2-object-reconciliation-review",
        "successor_authorized":false,"ready_for_execution":false,"scope":"example",
        "restore_qualified":false,"measurement_qualified":false,"automatic_retry_permitted":false,
        "remote_writes":0,"operation":"conditional_create_missing_objects_only","observation_request":report.value["request"],
        "preserved_objects":39,"pending_count":217,"if_none_match":"*","pending":pending,
        "pending_sha256":document::hash(&json!(pending))?,"registration":claims,"marker_close":binding(&close),
        "current_generation_sha256":image["generation_sha256"],"current_image_sha256":document::hash(&image)?,
        "observation":binding(&report),"current_state":binding(&state),
        "current":{"binding":observed,"summary":{"redis_state":"registered_markers"},"image":image}});
    let fifth = Fifth {
        registration: &registration,
        state: &state,
        restart: &restart,
        generation: &generation,
        close: &close,
    };
    run_test(&fifth, &original, &intent, &report, &review, &tasks)
}

#[test]
fn only_original_arm_can_project_the_confirmed_fifth_generation() -> Result<()> {
    fixture(|window, original, rebuilt, _, _, _| {
        window.check_arm(original, rebuilt)?;
        for field in ["source_state", "target_storage_run", "target_storage_state"] {
            let mut changed = rebuilt.clone();
            changed[field] = json!({});
            assert!(window.check_arm(original, &changed).is_err(), "{field}");
        }
        let mut replacement = window.generation.clone();
        replacement.value["attempt"] = json!(6);
        replacement.raw = document::canonical_bytes(&replacement.value)?;
        let swapped = Fifth {
            generation: &replacement,
            ..*window
        };
        assert!(swapped.check_arm(original, rebuilt).is_err());
        let mut stale = original.clone();
        stale.raw.push(b' ');
        assert!(window.check_arm(&stale, rebuilt).is_err());
        Ok(())
    })
}

#[test]
fn rejects_a_replaced_running_generation_or_different_redis() -> Result<()> {
    fixture(|window, _, _, _, _, _| {
        let active = binding(window.restart);
        let generation = &window.generation.value;
        let mut context = json!({"run":generation["run"],"state":window.state.value,"history":{"active_generation":active,"closed":false,"initial_complete":true,"unsettled":[],"external_recovery":null,"restart_predecessor":null}});
        let storage = &generation["rustfs"]["storage"];
        let mut current = json!({"storage":storage,"tree":{"process":storage["identity"]},"evidence":{"rustfs_tree":storage["tree"]},
            "runtime":generation["redis"]["runtime"],"cache_effective":null});
        window.check_current(&context, &current)?;
        context["history"]["active_generation"] = binding(window.generation);
        assert!(window.check_current(&context, &current).is_err());
        context["history"]["active_generation"] = active;
        context["history"]["unsettled"] = json!([6]);
        assert!(window.check_current(&context, &current).is_err());
        context["history"]["unsettled"] = json!([]);
        current["runtime"]["attempt"] = json!(6);
        assert!(window.check_current(&context, &current).is_err());
        Ok(())
    })
}

fn verify_review(
    window: &Fifth<'_>,
    report: &Document,
    review: &Document,
    claims: &Value,
    tasks: &Value,
) -> Result<()> {
    let authority = doc(
        report.path.with_file_name("approval.json"),
        json!({
        "format_version":1,"kind":"interrupted-copy-object-approval",
        "operation":"put-if-absent","scope_id":"example","observation":binding(report),"review":binding(review)}),
    );
    let pins = approval::Pins {
        approval_sha256: &authority.sha256(),
        review_sha256: &review.sha256(),
        marker_close_sha256: &window.close.sha256(),
        current_generation_sha256: &document::hash(&window.generation.value)?,
        report_sha256: &report.sha256(),
    };
    assert!(
        window
            .verify_approval(None, &authority, report, review, claims, tasks)
            .is_err()
    );
    assert_eq!(
        window.verify_approval(Some(&pins), &authority, report, review, claims, tasks)?,
        &authority.value
    );
    Ok(())
}

#[test]
fn rejects_missing_approval_and_never_reissues_object_39_even_after_resealing() -> Result<()> {
    fixture(|window, _, _, report, value, tasks| {
        let path = report.path.with_file_name("review.json");
        let claims = &value["registration"];
        let review = doc(path.clone(), value.clone());
        verify_review(window, report, &review, claims, tasks)?;
        let mut changed = value.clone();
        changed["pending"][0]["target_key"] = tasks[42]["key"].clone();
        changed["pending"][0]["backup_file"] = tasks[42]["relative"].clone();
        changed["pending_sha256"] = json!(document::hash(&changed["pending"])?);
        let forged = doc(path.clone(), changed);
        assert!(verify_review(window, report, &forged, claims, tasks).is_err());
        let mut reordered = tasks.clone();
        reordered.as_array_mut().unwrap().swap(42, 43);
        assert!(verify_review(window, report, &review, claims, &reordered).is_err());
        for (name, bad) in [
            ("first_object", 39),
            ("last_object", 257),
            ("reconciled_object", 38),
        ] {
            let mut drift = value.clone();
            drift["registration"][name] = json!(bad);
            let other = doc(path.clone(), drift);
            assert!(
                verify_review(window, report, &other, &other.value["registration"], tasks).is_err(),
                "{name}"
            );
        }
        Ok(())
    })
}
