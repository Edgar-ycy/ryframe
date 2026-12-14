use super::*;
use serde_json::json;

#[cfg(windows)]
#[test]
fn windows_held_export_tools_reject_path_and_digest_drift() -> Result<()> {
    let root = tempfile::tempdir()?;
    let path = root.path().join("mysql.exe");
    let other = root.path().join("other.exe");
    std::fs::write(&path, b"original")?;
    std::fs::copy(&path, &other)?;
    let expected = digest::file(&path)?.sha256;
    let tools = Inputs::open([path.clone()])?;
    let window = crate::recovery::runtime::dataset_authority::reads::Window::direct()?;
    check_tool(&path, &expected, Some(&tools))?;
    assert!(check_tool(&other, &expected, Some(&tools)).is_err());
    assert!(check_tool(&path, "changed", Some(&tools)).is_err());
    assert!(std::fs::write(&path, b"modified").is_err());
    assert!(std::fs::remove_file(&path).is_err());
    drop(window);
    drop(tools);
    std::fs::write(&path, b"modified")?;
    assert!(check_tool(&path, &expected, None).is_err());
    Ok(())
}

#[test]
fn direct_capture_request_kind_cannot_cross_into_legacy_execution() {
    let candidate = REQUEST_FIELDS
        .iter()
        .map(|name| (name.to_string(), Value::Null))
        .collect::<serde_json::Map<_, _>>();
    let mut candidate = Value::Object(candidate);
    candidate["format_version"] = json!(1);
    candidate["kind"] = json!(CANDIDATE_REQUEST);
    let root = Path::new(".");
    assert!(
        validate_request(root, &candidate)
            .unwrap_err()
            .to_string()
            .contains("源导出请求类型无效")
    );
    assert!(
        validate_saved_request(root, &candidate, None)
            .unwrap_err()
            .to_string()
            .contains("源导出 ID")
    );
    candidate["kind"] = json!("devex-clone-source-export");
    assert!(
        validate_candidate_request(root, &candidate)
            .unwrap_err()
            .to_string()
            .contains("源导出请求类型无效")
    );
}
