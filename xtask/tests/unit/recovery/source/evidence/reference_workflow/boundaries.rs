use std::{fs, path::PathBuf};

use serde_json::{Value, json};

use super::super::super::reference;
use super::{Fixture, formalize, independent_work_fixture};
use crate::{
    Result,
    recovery::inputs::{domain, inventory},
};

fn reference_plan() -> Result<(tempfile::TempDir, PathBuf, Value)> {
    let (directory, backend, mut plan) = independent_work_fixture()?;
    plan["target_side"] = json!("base");
    for side in ["source", "target"] {
        plan[side] = json!({"scope_id":side,"databases":[{
            "key":"control","kind":"combined","mode":"shared",
            "database":format!("{side}_control"),"server_uuid":"uuid-1"
        }]});
    }
    formalize(&mut plan, &backend.join(".local-tests"));
    for side in ["source", "target"] {
        let databases = plan[side]["databases"].as_array_mut().unwrap();
        let mut dedicated = databases[0].clone();
        dedicated["key"] = json!("dedicated");
        dedicated["kind"] = json!("tenant");
        dedicated["mode"] = json!("dedicated");
        dedicated["database"] = json!(format!("{side}_dedicated"));
        databases.push(dedicated);
    }
    domain::validate_plan(&plan, &backend)?;
    Ok((directory, backend, plan))
}

#[test]
fn reference_plan_rejects_overlaps_wrong_modes_endpoints_and_changed_tools() -> Result<()> {
    let (_directory, backend, plan) = reference_plan()?;
    let mut missing = plan.clone();
    missing.as_object_mut().unwrap().remove("target_side");
    assert!(domain::validate_plan(&missing, &backend).is_err());
    for (field, value) in [
        ("/target_side", json!("source")),
        ("/target/scope_id", json!("source")),
        ("/target/databases/0/database", json!("source_control")),
        ("/target/databases/0/key", json!("unknown")),
        ("/target/databases/1/mode", json!("shared")),
        ("/source/s3/endpoint", json!("https://example.com")),
        ("/work_dir", json!(backend)),
        ("/tools/mysql/sha256", json!("a".repeat(64))),
    ] {
        let mut changed = plan.clone();
        *changed.pointer_mut(field).unwrap() = value;
        assert!(
            domain::validate_plan(&changed, &backend).is_err(),
            "{field}"
        );
    }
    Ok(())
}

#[test]
fn reference_plan_rejects_inline_credentials_without_echoing_values() -> Result<()> {
    let (_directory, backend, plan) = reference_plan()?;
    let encoded = plan.to_string();
    assert!(!encoded.contains("fixture-access"));
    assert!(!encoded.contains("fixture-secret"));
    for field in [
        "access_key",
        "secret_key",
        "session_token",
        "security_token",
    ] {
        let mut changed = plan.clone();
        changed["source"]["s3"][field] = json!("private-plan-value");
        let error = domain::validate_plan(&changed, &backend).unwrap_err();
        assert!(!error.to_string().contains("private-plan-value"), "{field}");
    }
    Ok(())
}

#[test]
fn reference_plan_enforces_distinct_id_and_scope_boundaries() -> Result<()> {
    let (_directory, backend, plan) = reference_plan()?;
    for (field, minimum, maximum, invalid) in [
        (
            "/id",
            "a",
            format!("a{}", "_".repeat(63)),
            vec!["", "_restore", "-restore", "Restore", "restore.one"],
        ),
        (
            "/target/scope_id",
            "a1",
            format!("a{}z", "_".repeat(46)),
            vec![
                "",
                "a",
                "_target",
                "-target",
                "target_",
                "target-",
                "Target",
                "target.one",
            ],
        ),
    ] {
        let mut changed = plan.clone();
        for valid in [minimum, maximum.as_str()] {
            *changed.pointer_mut(field).unwrap() = json!(valid);
            domain::validate_plan(&changed, &backend)?;
        }
        let oversized = "a".repeat(maximum.len() + 1);
        for value in invalid.into_iter().chain([oversized.as_str()]) {
            *changed.pointer_mut(field).unwrap() = json!(value);
            assert!(
                domain::validate_plan(&changed, &backend).is_err(),
                "{field} {value}"
            );
        }
    }
    Ok(())
}

#[test]
fn reference_inventory_requires_complete_physical_targets_and_scoped_objects() -> Result<()> {
    let fixture = Fixture::new();
    let plan = &fixture.plan;
    let manifest = &fixture.manifest;
    inventory::validate(plan, manifest)?;
    for (field, value) in [
        ("/id", json!("another-backup")),
        ("/id", json!("Backup")),
        ("/databases", json!([])),
        ("/databases/0/database", json!("other")),
        ("/databases/0/shared", json!(false)),
        (
            "/databases/0/tables/0/table",
            json!("ryframe_resource_ownership"),
        ),
    ] {
        let mut changed = manifest.clone();
        *changed.pointer_mut(field).unwrap() = value;
        assert!(inventory::validate(plan, &changed).is_err(), "{field}");
    }
    // 保留合法条目的字节数和摘要，确保拒绝来自对象归属检查。
    for key in ["source/.ryframe-owner", "another/file"] {
        let mut changed = manifest.clone();
        *changed.pointer_mut("/objects/0/entries/0/key").unwrap() = json!(key);
        let error = inventory::validate(plan, &changed).unwrap_err();
        assert!(
            error.to_string().contains("对象清单越过明确 scope"),
            "{key}"
        );
    }
    Ok(())
}

#[test]
fn formal_backup_rejects_observed_inventory_before_inspecting_resources() {
    let fixture = Fixture::new();
    let mut value = fixture.manifest;
    let instant = value
        .as_object_mut()
        .unwrap()
        .remove("quiesced_at")
        .unwrap();
    value["observed_at"] = instant.clone();
    // 故意不给计划资源，确保错误优先级不依赖资源字段是否齐全。
    for mixed in [false, true] {
        if mixed {
            value["quiesced_at"] = instant.clone();
        }
        let error = inventory::validate(&json!({}), &value).unwrap_err();
        assert!(error.to_string().contains("停机库存"), "{error}");
    }
}

#[test]
fn reference_object_index_rejects_renamed_keys_cross_resource_files_and_tampering() -> Result<()> {
    let fixture = Fixture::new();
    let objects = &fixture.manifest["objects"][0];
    assert_eq!(objects["bucket"], "uploads");
    let args =
        json!({"root":fixture.root, "objects":objects, "artifacts":fixture.manifest["artifacts"]});
    let index = reference::object_index(&args)?;
    let path = fixture.root.join("objects/uploads/index.json");
    for (field, value) in [
        ("key", json!("source/other.txt")),
        ("file", json!("databases/control.sql")),
        ("sha256", json!("f".repeat(64))),
    ] {
        let mut changed = index.clone();
        changed["entries"][0][field] = value;
        fs::write(&path, serde_json::to_vec(&changed)?)?;
        assert!(reference::object_index(&args).is_err(), "{field}");
    }
    Ok(())
}
