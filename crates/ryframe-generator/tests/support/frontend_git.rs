//! 为独立临时前端测试夹具登记原有的契约生成入口。

use std::{
    fs,
    io::Write,
    path::Path,
    process::{Command, Stdio},
};

pub(crate) fn register_frontend_git(source: &Path, frontend: &Path) {
    assert!(source.join(".git").exists(), "原前端夹具必须是独立 Git 根");
    assert!(
        !frontend.join(".git").exists(),
        "受管前端夹具必须尚未登记 Git 索引"
    );
    let entry_paths = [
        "scripts/generate-api-artifacts.mjs",
        "scripts/generate-api-artifacts.ts",
    ];
    let index_args = [
        "ls-files",
        "--stage",
        "-z",
        "--",
        entry_paths[0],
        entry_paths[1],
    ];
    let original_index = String::from_utf8(git(source, &index_args, None)).unwrap();
    let record = original_index
        .strip_suffix('\0')
        .filter(|record| !record.contains('\0'))
        .expect("原前端 Git 索引必须有唯一契约生成入口");
    let (metadata, relative) = record.split_once('\t').unwrap();
    assert!(entry_paths.contains(&relative));
    let fields = metadata.split(' ').collect::<Vec<_>>();
    let [mode @ ("100644" | "100755"), object, "0"] = fields.as_slice() else {
        panic!("原契约生成入口必须是 Git 索引中的普通文件");
    };
    assert!(object.bytes().all(|byte| byte.is_ascii_hexdigit()));
    let object_format = match object.len() {
        40 => "--object-format=sha1",
        64 => "--object-format=sha256",
        _ => panic!("原契约生成入口的 Git 对象摘要无效"),
    };
    assert_eq!(
        fs::read(source.join(relative)).unwrap(),
        fs::read(frontend.join(relative)).unwrap()
    );
    let bytes = git(source, &["cat-file", "blob", object], None);
    git(
        frontend,
        &["init", "--quiet", "--template=", object_format],
        None,
    );
    #[cfg(windows)]
    git(
        frontend,
        &["config", "--local", "core.longpaths", "true"],
        None,
    );
    // 已复制的快照包含被忽略但受跟踪的资产，临时索引也必须保留它们。
    git(frontend, &["add", "--force", "--all", "--", "."], None);
    let copied = git(frontend, &["hash-object", "-w", "--stdin"], Some(&bytes));
    assert_eq!(String::from_utf8(copied).unwrap().trim(), *object);
    let index_entry = format!("{mode},{object},{relative}");
    git(
        frontend,
        &["update-index", "--add", "--cacheinfo", &index_entry],
        None,
    );
    assert_eq!(git(frontend, &index_args, None), original_index.as_bytes());
}

fn git(root: &Path, arguments: &[&str], input: Option<&[u8]>) -> Vec<u8> {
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
    let mut child = command
        .args([
            "--no-optional-locks",
            "--literal-pathspecs",
            "-c",
            "core.fsmonitor=false",
        ])
        .args(arguments)
        .current_dir(root)
        .stdin(if input.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    if let Some(input) = input {
        child.stdin.take().unwrap().write_all(input).unwrap();
    }
    let output = child.wait_with_output().unwrap();
    assert!(
        output.status.success(),
        "前端生成测试 Git 夹具失败：{}",
        String::from_utf8_lossy(&output.stderr)
    );
    output.stdout
}
