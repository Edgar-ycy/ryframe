use std::{
    fs,
    io::{ErrorKind, Write},
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
};

use serde::{Deserialize, Deserializer};
use serde_json::json;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Contract {
    permissions: String,
    operations: String,
    schema: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Response {
    format_version: u8,
    #[serde(deserialize_with = "optional_contract")]
    updated: Option<Contract>,
}

fn optional_contract<'de, D: Deserializer<'de>>(decoder: D) -> Result<Option<Contract>, D::Error> {
    Option::<Contract>::deserialize(decoder)
}

pub(super) fn register(source: &Path, frontend: &Path) {
    let paths = [
        frontend.join("src/api/generated/permissions.ts"),
        frontend.join("src/api/generated/operations/system.ts"),
        frontend.join("src/api/generated/schema/system.ts"),
    ];
    let input = json!({
        "format_version": 1,
        "permissions": fs::read_to_string(&paths[0]).expect("应读取候选权限清单"),
        "operations": fs::read_to_string(&paths[1]).expect("应读取候选 operation 清单"),
        "schema": fs::read_to_string(&paths[2]).expect("应读取候选 OpenAPI schema"),
    });
    let output = invoke(source, &serde_json::to_vec(&input).unwrap());
    let value: serde_json::Value = serde_json::from_slice(&output.stdout).expect("前端应返回 JSON");
    assert!(value.is_object(), "响应必须是具名字段对象");
    assert!(value["updated"].is_null() || value["updated"].is_object());
    let response: Response =
        serde_json::from_slice(&output.stdout).expect("前端响应应符合严格协议");
    assert_eq!(response.format_version, 1);
    if let Some(updated) = response.updated {
        for (path, content) in
            paths
                .into_iter()
                .zip([updated.permissions, updated.operations, updated.schema])
        {
            fs::write(path, content).expect("应写入选中的临时前端契约");
        }
    }
}

fn invoke(source: &Path, input: &[u8]) -> Output {
    let source = std::path::absolute(source).expect("应解析前端绝对路径");
    let script = frontend_contract_entry(&source).expect("应登记配套前端的 Workspace 契约工具");
    let corepack = if cfg!(windows) {
        "corepack.cmd"
    } else {
        "corepack"
    };
    let backend = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let cache = ryframe_config::ToolSettings::load(&backend)
        .unwrap()
        .pnpm_cache_dir(&backend)
        .unwrap();
    let mut command = Command::new(corepack);
    command.arg("pnpm");
    if let Some(cache) = cache {
        command.arg(format!("--config.cache-dir={}", cache.display()));
    }
    let mut child = command
        .args(["--config.verifyDepsBeforeRun=error", "exec", "node"])
        .arg(script)
        .current_dir(source)
        .env("COREPACK_ENABLE_NETWORK", "0")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("应从已安装前端环境启动契约工具");
    let written = child.stdin.take().expect("应取得标准输入").write_all(input);
    let output = child.wait_with_output().expect("应等待并回收契约工具");
    assert!(written.is_ok(), "契约请求未完整传递：{written:?}");
    assert!(
        output.status.success(),
        "前端契约工具失败：{}；{}",
        output.status,
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(output.stderr.is_empty(), "前端契约工具产生意外标准错误输出");
    output
}

const FRONTEND_CONTRACT_ENTRIES: [&str; 2] = [
    "scripts/tests/helpers/resource-workspace-contract-cli.mjs",
    "scripts/tests/helpers/resource-workspace-contract-cli.ts",
];

fn frontend_git(source: &Path, arguments: &[&str]) -> Result<Vec<u8>, String> {
    let mut command = Command::new("git");
    for (name, _) in std::env::vars_os() {
        if name
            .to_string_lossy()
            .to_ascii_uppercase()
            .starts_with("GIT_")
        {
            command.env_remove(name);
        }
    }
    let output = command
        .args([
            "--no-optional-locks",
            "--literal-pathspecs",
            "-c",
            "core.fsmonitor=false",
        ])
        .args(arguments)
        .current_dir(source)
        .stdin(Stdio::null())
        .output()
        .map_err(|error| format!("无法启动前端 Workspace Git：{error}"))?;
    if !output.status.success() {
        return Err(format!(
            "前端 Workspace Git 核验失败：{}",
            String::from_utf8_lossy(&output.stderr)
        ));
    }
    Ok(output.stdout)
}

fn frontend_contract_entry(source: &Path) -> Result<PathBuf, String> {
    let actual = source
        .canonicalize()
        .map_err(|error| format!("无法解析前端 Workspace 源码根：{error}"))?;
    let reported = frontend_git(source, &["rev-parse", "--show-toplevel"])?;
    let reported = std::str::from_utf8(&reported)
        .map_err(|_| "前端 Workspace Git 根必须使用 UTF-8")?
        .strip_suffix('\n')
        .ok_or("前端 Workspace Git 根响应不完整")?;
    #[cfg(windows)]
    let reported = reported.strip_suffix('\r').unwrap_or(reported);
    let git_root = Path::new(reported)
        .canonicalize()
        .map_err(|error| format!("无法解析前端 Workspace Git 根：{error}"))?;
    if git_root != actual {
        return Err("前端 Workspace 必须使用同一实际 Git 根".into());
    }

    let [legacy, current] = FRONTEND_CONTRACT_ENTRIES;
    let records = frontend_git(
        source,
        &["ls-files", "--stage", "-z", "--", legacy, current],
    )?;
    let invalid = "前端 Workspace 必须登记唯一暂存阶段为 0 的普通契约工具";
    let record = std::str::from_utf8(&records)
        .map_err(|_| invalid)?
        .strip_suffix('\0')
        .filter(|record| !record.contains('\0'))
        .ok_or(invalid)?;
    let (header, selected) = record.split_once('\t').ok_or(invalid)?;
    let mut fields = header.split(' ');
    let (Some("100644" | "100755"), Some(hash), Some("0"), None) =
        (fields.next(), fields.next(), fields.next(), fields.next())
    else {
        return Err(invalid.into());
    };
    if !matches!(hash.len(), 40 | 64)
        || !hash
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    {
        return Err(invalid.into());
    }
    let alternate = match selected {
        name if name == legacy => current,
        name if name == current => legacy,
        _ => return Err(invalid.into()),
    };

    // 保持 Corepack 现用的绝对路径写法，Git 根比较使用规范路径。
    let script = super::snapshot::safe_path(source, Path::new(selected))?;
    let shadow = super::snapshot::safe_path(source, Path::new(alternate))?;
    if !fs::symlink_metadata(&script).is_ok_and(|metadata| metadata.is_file()) {
        return Err("前端 Workspace 登记的契约工具必须是现有普通文件".into());
    }
    match fs::symlink_metadata(&shadow) {
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(script),
        Ok(_) => Err("前端 Workspace 存在未选择的契约工具入口".into()),
        Err(error) => Err(format!("无法确认另一代前端契约工具缺席：{error}")),
    }
}

#[test]
fn workspace_contract_entry_requires_one_tracked_file_in_the_exact_git_root() {
    let parent = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.local-tests");
    fs::create_dir_all(&parent).unwrap();
    let directory = tempfile::tempdir_in(&parent).unwrap();
    let root = directory.path();
    let git = |args: &[&str]| frontend_git(root, args).unwrap();
    let commit = || {
        git(&[
            "-c",
            "user.name=Workspace fixture",
            "-c",
            "user.email=workspace@example.invalid",
            "-c",
            "commit.gpgSign=false",
            "-c",
            "core.hooksPath=.git/no-test-hooks",
            "commit",
            "--quiet",
            "-m",
            "Workspace contract fixture",
        ])
    };
    git(&["init", "--quiet", "--template="]);
    let [legacy, current] = FRONTEND_CONTRACT_ENTRIES;
    let legacy_path = root.join(legacy);
    let current_path = root.join(current);
    let helpers = legacy_path.parent().unwrap();
    fs::create_dir_all(helpers).unwrap();
    fs::write(&legacy_path, b"export {}\n").unwrap();

    assert!(
        frontend_contract_entry(root)
            .unwrap_err()
            .contains("暂存阶段")
    );
    git(&["add", "--", legacy]);
    commit();
    assert_eq!(frontend_contract_entry(root).unwrap(), legacy_path);
    assert!(
        frontend_contract_entry(helpers)
            .unwrap_err()
            .contains("实际 Git 根")
    );

    fs::write(&current_path, b"export {}\n").unwrap();
    assert!(
        frontend_contract_entry(root)
            .unwrap_err()
            .contains("未选择")
    );
    git(&["add", "--", current]);
    assert!(
        frontend_contract_entry(root)
            .unwrap_err()
            .contains("暂存阶段")
    );

    fs::remove_file(&legacy_path).unwrap();
    git(&["add", "-A", "--", legacy, current]);
    commit();
    assert_eq!(frontend_contract_entry(root).unwrap(), current_path);
}
