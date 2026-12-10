//! 核对移交后继的 Redis 标记授权、写入意图与后像。
use std::{fs, io, path::Path};

use serde_json::{Value, json};

use super::{bound_at, check, exact};
use crate::{Result, recovery::clone::native::digest};

const MARKER_KEYS: &[&str] = &[
    "ownership_key",
    "ownership_value",
    "sentinel_key",
    "sentinel_value",
];

pub(super) fn verify_marker_authority(value: &Value, expected: &str) -> Result<()> {
    exact(
        value,
        &["format_version", "kind", "inputs", "admission", "markers"],
    )?;
    exact(&value["markers"], MARKER_KEYS)?;
    check(
        value["format_version"] == 1
            && value["kind"] == "reference-fixture-retained-redis-authority"
            && value["inputs"].is_object()
            && value["admission"].is_object()
            && MARKER_KEYS.iter().all(|key| {
                value["markers"][*key]
                    .as_str()
                    .is_some_and(|field| !field.is_empty())
            })
            && digest::plan_hash(&value["markers"])? == expected,
        "保留 Redis 后继授权未绑定原移交标记",
    )
}

pub(super) fn verify_marker_confirmation(
    run: &Path,
    root: &Path,
    successor: &Value,
    current: &Value,
    contract: &str,
    remote_writes: &Value,
) -> Result<()> {
    let confirmation = bound_at(
        run,
        &successor["markers_after"],
        &root.join("markers-after.json"),
    )?;
    exact(
        &confirmation,
        &[
            "format_version",
            "kind",
            "intent",
            "process",
            "run_id",
            "contract_sha256",
            "before",
            "after",
        ],
    )?;
    let process = &current["process"];
    let run_id = &current["redis"]["run_id"];
    check(
        confirmation["format_version"] == 1
            && confirmation["kind"] == "reference-fixture-retained-redis-marker-confirmation"
            && confirmation["process"] == *process
            && confirmation["run_id"] == *run_id
            && confirmation["contract_sha256"] == contract
            && confirmation["after"] == "exact",
        "保留 Redis 后继未确认同一运行代次的精确标记后像",
    )?;
    let path = root.join("marker-intent.json");
    match confirmation["before"].as_str() {
        Some("empty") => check(
            *remote_writes == 2
                && bound_at(run, &confirmation["intent"], &path)?
                    == json!({
                        "format_version":1,"kind":"reference-fixture-retained-redis-marker-intent",
                        "authority":successor["authority"],"process":process,"run_id":run_id,
                        "contract_sha256":contract,"before":"empty"
                    }),
            "空 Redis 前像必须绑定两个已确认标记写入的原意图",
        ),
        Some("retained") => {
            let missing = match fs::symlink_metadata(&path) {
                Ok(_) => false,
                Err(error) if error.kind() == io::ErrorKind::NotFound => true,
                Err(error) => return Err(error.into()),
            };
            check(
                *remote_writes == 0 && confirmation["intent"].is_null() && missing,
                "已保留标记的 Redis 前像只允许零写入且无恢复意图",
            )
        }
        _ => Err("保留 Redis 后继未登记可接受的标记前像".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::super::binding;
    use super::*;
    use crate::recovery::clone::native::json as json_io;

    fn write(path: &Path, value: &Value) -> Value {
        json_io::write_new(path, value).unwrap();
        binding(path).unwrap()
    }

    #[test]
    fn authority_requires_the_exact_original_marker_contract() {
        let mut authority = json!({
            "format_version":1,"kind":"reference-fixture-retained-redis-authority",
            "inputs":{},"admission":{},
            "markers":{"ownership_key":"owner","ownership_value":"scope",
                "sentinel_key":"sentinel","sentinel_value":"original"}
        });
        let digest = digest::plan_hash(&authority["markers"]).unwrap();
        verify_marker_authority(&authority, &digest).unwrap();
        authority["markers"]["sentinel_value"] = json!("different");
        assert!(verify_marker_authority(&authority, &digest).is_err());
        authority["markers"]["sentinel_value"] = json!("original");
        authority["unexpected"] = json!(true);
        assert!(verify_marker_authority(&authority, &digest).is_err());
    }

    #[test]
    fn restored_markers_require_exact_intent_and_two_writes() {
        let run = tempfile::tempdir().unwrap();
        let root = run.path().join("lifecycle-0030");
        fs::create_dir(&root).unwrap();
        let current = json!({"process":{"pid":42},"redis":{"run_id":"new-run"}});
        let contract = "a".repeat(64);
        let authority = json!({"path": root.join("retained-redis-authority.json"),
        "bytes":90,"sha256":"b".repeat(64)});
        let intent = write(
            &root.join("marker-intent.json"),
            &json!({
                "format_version":1,"kind":"reference-fixture-retained-redis-marker-intent",
                "authority":authority,"process":current["process"],"run_id":current["redis"]["run_id"],
                "contract_sha256":contract,"before":"empty"
            }),
        );
        let after = write(
            &root.join("markers-after.json"),
            &json!({
                "format_version":1,"kind":"reference-fixture-retained-redis-marker-confirmation",
                "intent":intent,"process":current["process"],"run_id":current["redis"]["run_id"],
                "contract_sha256":contract,"before":"empty","after":"exact"
            }),
        );
        let successor = json!({"authority":authority,"markers_after":after});
        let validate = |current: &Value, count: u32| {
            verify_marker_confirmation(
                run.path(),
                &root,
                &successor,
                current,
                &contract,
                &json!(count),
            )
        };
        validate(&current, 2).unwrap();
        assert!(validate(&current, 0).is_err());
        let mut foreign = current.clone();
        foreign["redis"]["run_id"] = json!("foreign");
        assert!(validate(&foreign, 2).is_err());
        fs::write(root.join("marker-intent.json"), b"{}").unwrap();
        assert!(validate(&current, 2).is_err());
    }

    #[test]
    fn retained_markers_require_zero_writes_and_no_intent_file() {
        let run = tempfile::tempdir().unwrap();
        let root = run.path().join("lifecycle-0030");
        fs::create_dir(&root).unwrap();
        let current = json!({"process":{"pid":42},"redis":{"run_id":"new-run"}});
        let contract = "a".repeat(64);
        let after = write(
            &root.join("markers-after.json"),
            &json!({
                "format_version":1,"kind":"reference-fixture-retained-redis-marker-confirmation",
                "intent":null,"process":current["process"],"run_id":current["redis"]["run_id"],
                "contract_sha256":contract,"before":"retained","after":"exact"
            }),
        );
        let successor = json!({"markers_after":after});
        let validate = |count: u32| {
            verify_marker_confirmation(
                run.path(),
                &root,
                &successor,
                &current,
                &contract,
                &json!(count),
            )
        };
        validate(0).unwrap();
        assert!(validate(2).is_err());
        fs::write(root.join("marker-intent.json"), b"{}").unwrap();
        assert!(validate(0).is_err());
    }
}
