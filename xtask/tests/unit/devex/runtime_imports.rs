use super::{Cancellation, TenantRequest, generate, import_samples, worker_slots};
use crate::import_samples_fixture::{
    Fixture, archive_entry, archive_member, sheet_dimension, template, worksheet_rows,
    write_archive,
};
use serde_json::json;
use std::{collections::BTreeMap, fs};

#[test]
fn import_uses_selected_worker_slots_and_keeps_each_original_archive() {
    let fixture = Fixture::new("tenant-templates");
    let mut request = TenantRequest {
        namespace: "a".repeat(20),
        directory: fixture.path("samples"),
        template: BTreeMap::new(),
        template_sha256: BTreeMap::new(),
        model_sha256: import_samples::model_sha256().unwrap(),
        concurrency: 10,
        cycles: 2,
    };
    let mut slots = Vec::new();
    let mut bindings = Vec::new();
    let mut distribution = json!({});
    for index in (1..=10).rev() {
        let slot = format!("tenant-{index:02}");
        let path = fixture.path(&format!("template-{slot}-test.xlsx"));
        let digest = template(
            &path,
            &format!("总部/{slot}"),
            &import_samples::HEADERS,
            Some(("owner.bin", slot.as_bytes())),
        );
        request.template.insert(slot.clone(), path);
        request.template_sha256.insert(slot.clone(), digest);
        slots.push(
            json!({"tenant_slot":slot,"user_slot":format!("{slot}-user-001"),
            "client_address":format!("198.18.1.{index}")}),
        );
        bindings.push(json!({"tenant_id":slot,"username":"reader","password":"fixture"}));
        distribution[&slot] = json!(1);
    }
    let config = json!({
        "contract":{"cycles":2, "import_samples":{"template_sha256":request.template_sha256,"model_sha256":request.model_sha256},
            "identity_pools":{"tenants":{"slots":slots,"selections":{"10":distribution},
                "roles_sha256":"b".repeat(64),"permissions_sha256":"c".repeat(64),
                "client_address_model":"fixed-benchmark-per-user"}},
            "workloads":{"jobs":[{"name":"import","job":{"kind":"import"},"identity_pool":"tenants"}]}
        },
        "bindings":{"import_samples":{"templates":request.template},"identity_pools":{"tenants":bindings}}
    });
    let selected = worker_slots(&config, 10).unwrap();
    let cancel = Cancellation::default();
    let samples = super::prepare(&config, "jobs", 10, fixture.root(), &cancel)
        .unwrap()
        .unwrap();
    let receipt: serde_json::Value =
        serde_json::from_slice(&fs::read(fixture.path("import-preparation.json")).unwrap())
            .unwrap();
    assert_eq!(receipt["worker_tenant_slots"], json!(selected));
    assert_eq!(
        receipt["manifest"]["template_sha256"],
        json!(request.template_sha256)
    );
    assert_eq!(samples.files.len(), 20);
    let original = request.template_sha256.clone();
    for worker in 0..10 {
        for cycle in 0..2 {
            let path = samples.directory.join(format!("{worker}-{cycle}.xlsx"));
            assert_eq!(
                worksheet_rows(&path)[1][4],
                format!("总部/tenant-{:02}", 10 - worker)
            );
            assert_eq!(sheet_dimension(&path), "A1:E2");
            assert_eq!(archive_entry(&path, "owner.bin").1, 9);
            assert_eq!(
                archive_member(&path, "owner.bin"),
                format!("tenant-{:02}", 10 - worker).as_bytes()
            );
        }
    }

    request.directory = fixture.path("rejected");
    let first = request.template.remove("tenant-01").unwrap();
    assert!(generate(&request, &selected, &cancel).is_err());
    request
        .template
        .insert("tenant-01".into(), request.template["tenant-10"].clone());
    request.template_sha256.insert(
        "tenant-01".into(),
        request.template_sha256["tenant-10"].clone(),
    );
    assert!(generate(&request, &selected, &cancel).is_err());
    write_archive(&first, &[("owner.bin", b"changed")]);
    request.template.insert("tenant-01".into(), first);
    request.template_sha256 = original;
    assert!(generate(&request, &selected, &cancel).is_err());
    assert!(!request.directory.exists());
}
