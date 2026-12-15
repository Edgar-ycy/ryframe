use super::*;

fn fixture() -> tempfile::TempDir {
    let base = crate::workspace::root_dir().join(".local-tests");
    std::fs::create_dir_all(&base).unwrap();
    tempfile::Builder::new()
        .prefix("direct-lineage-unit-")
        .tempdir_in(base)
        .unwrap()
}

fn issue(backend: &Path, root: &Path, name: &str, value: &Value) -> Document {
    let output = root.join(name);
    std::fs::create_dir_all(output.parent().unwrap()).unwrap();
    std::fs::write(&output, serde_json::to_vec(value).unwrap()).unwrap();
    document::read(&output, backend, "直建血缘单元输入").unwrap()
}

fn sealed(
    backend: &Path,
    generation: &Path,
    runtime: &Value,
    intent: &Document,
    pending_name: &str,
) -> Document {
    let pending = issue(backend, generation, pending_name, runtime);
    let mut final_receipt = runtime.clone();
    final_receipt["candidate_closure"] = json!({
        "format_version": 1,
        "kind": "restore-candidate-direct-runtime-closure",
        "pending": document::binding(&pending),
        "controller": intent.value["controller"],
        "verified_at": "2026-12-12T12:01:00Z",
        "run_lock_released": true,
    });
    issue(
        backend,
        generation,
        "verification/source-runtime.json",
        &final_receipt,
    )
}

#[test]
fn candidate_direct_restore_lineage_requires_the_exact_same_positive_stop_and_seal() {
    let backend = crate::workspace::root_dir();
    let generation = fixture();
    let generation = generation.path();
    let intent = issue(
        &backend,
        generation,
        "candidate-admission.json",
        &json!({
            "format_version":1, "kind":"restore-candidate-direct-session-intent",
            "admission":{"kind":"restore-candidate-direct-admission","format_version":1},
            "coordinator_source":{}, "controller":{"pid":123},
            "api_configuration":{}, "worker_configuration":{}, "private_environment":{},
        }),
    );
    let lineage = issue(&backend, generation, "dataset-lineage.json", &json!({}));
    let mut runtime: Value = Value::Object(
        source_runtime::fields(false, false)
            .into_iter()
            .map(|key| (key.to_owned(), Value::Null))
            .collect(),
    );
    runtime["format_version"] = json!(4);
    runtime["kind"] = json!("restore-candidate-direct-source-runtime");
    runtime["status"] = json!("source_runtime_verified");
    runtime["source_generation"] = document::binding(&intent);
    runtime["dataset_lineage"] = document::binding(&lineage);
    runtime["restore_qualified"] = json!(false);
    runtime["verified_at"] = json!("2026-12-12T12:00:00Z");
    let verify = |pending_name| {
        let closed = sealed(&backend, generation, &runtime, &intent, pending_name);
        let stop = issue(
            &backend,
            generation,
            "candidate-closeout/results/0001.json",
            &json!({
                "format_version":1, "kind":"restore-candidate-direct-source-stop",
                "status":"candidate_direct_source_stopped","source_runtime":document::binding(&closed),
                "candidate_admission":document::binding(&intent),"dataset_lineage":document::binding(&lineage),
                "stop_before":{},"after":{},"runtime_evidence":{},"runtime_roles":{},
                "remote_writes":0,"restore_qualified":false,
            }),
        );
        let mut inputs = Inputs::new(&backend);
        let backup = json!({"source_export":{"source_generation":document::binding(&stop)}});
        let result = read_generation(&mut inputs, &backup, &stop);
        inputs.finish(result.map(|_| ()))
    };
    verify("candidate-runtime.pending.json").unwrap();
    let rejected = verify("substituted.pending.json").unwrap_err();
    assert!(rejected.to_string().contains("正闭口"));
}

#[test]
fn candidate_direct_restore_lineage_requires_original_seed_and_formal_scale_for_live_use() {
    let scope = "fixture-seed-v100";
    let mut value = json!({
        "format_version":1, "kind":KIND, "status":"candidate_direct_dataset_verified",
        "source_authority":{}, "current_image":{}, "reference_plan":{},
        "dataset":{}, "dataset_producer":{}, "restore_qualified":false,
        "scopes":{"origin_tenant_scope_id":scope,"current_source_scope_id":scope,"current_object_scope_id":scope},
        "scale":{"records":100000,"tenants":11,"business_objects":256,"verified_objects":256,"object_bytes":1073741824_u64},
        "verification":{"scope_id":scope,"request_interval_ms":1000}, "tenants":vec![Value::Null;11],
    });
    crate::recovery::runtime::dataset_authority::lineage::validate_for_live(&value).unwrap();
    let require = crate::recovery::runtime::dataset_authority::require_measurement_dataset;
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let dataset = json!({"path":root.join("original.json"),"bytes":123,"sha256":"a".repeat(64)});
    assert!(require(&value, &dataset, scope).is_err());
    value["dataset"] = dataset.clone();
    require(&value, &dataset, scope).unwrap();
    assert!(require(&value, &dataset, "foreign-source").is_err());
    for (field, replacement) in [
        ("path", json!(root.join("other.json"))),
        ("bytes", json!(124)),
        ("sha256", json!("b".repeat(64))),
    ] {
        let mut changed = dataset.clone();
        changed[field] = replacement;
        assert!(require(&value, &changed, scope).is_err());
    }
    value["scopes"]["current_object_scope_id"] = json!("substitute-scope");
    assert!(validate_live(&value).is_err());
    value["scopes"]["current_object_scope_id"] = json!(scope);
    value["scale"]["verified_objects"] = json!(255);
    assert!(validate_live(&value).is_err());
    value["scale"]["verified_objects"] = json!(256);
    value["kind"] = json!("restore-source-derived-dataset-lineage");
    assert!(
        crate::recovery::runtime::dataset_authority::lineage::validate_for_live(&value).is_err()
    );
}
