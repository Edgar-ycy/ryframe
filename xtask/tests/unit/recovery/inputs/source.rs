use super::{Result, file_sha256, validate_external};
use serde_json::json;

#[test]
fn unheld_source_tool_rechecks_real_bytes() -> Result<()> {
    let directory = tempfile::tempdir()?;
    let path = directory.path().join("mysql.exe");
    std::fs::write(&path, b"original")?;
    let tool = json!({"path":path,"sha256":file_sha256(&path)?});
    validate_external(&tool, None)?;
    std::fs::write(&path, b"modified")?;
    assert!(validate_external(&tool, None).is_err());
    Ok(())
}

#[cfg(windows)]
#[test]
fn held_direct_tools_bind_both_paths_and_actual_digests() -> Result<()> {
    let directory = tempfile::tempdir()?;
    let paths = ["mysql.exe", "mysqldump.exe"].map(|name| directory.path().join(name));
    let replacement = directory.path().join("replacement.exe");
    std::fs::write(&paths[0], b"mysql")?;
    std::fs::write(&paths[1], b"dump")?;
    std::fs::copy(&paths[0], &replacement)?;
    let tools = super::Inputs::open(paths.clone())?;
    let window = crate::recovery::runtime::dataset_authority::reads::Window::direct()?;
    for path in &paths {
        let digest = file_sha256(path)?;
        let tool = json!({"path":path,"sha256":digest});
        validate_external(&tool, Some(&tools))?;
        let mut drift = tool.clone();
        drift["sha256"] = json!("0".repeat(64));
        assert!(validate_external(&drift, Some(&tools)).is_err());
        drift["path"] = json!(replacement);
        drift["sha256"] = json!(digest);
        assert!(validate_external(&drift, Some(&tools)).is_err());
        assert!(std::fs::write(path, b"overwrite").is_err());
    }
    window.finish(tools.check())
}
