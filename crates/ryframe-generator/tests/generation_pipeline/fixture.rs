use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

use ryframe_generator::command::{GenerationBuilder, GenerationOperation};

use super::snapshot;

pub(super) fn verify(frontend_source: &Path, target_dir: &Path) {
    let backend_before =
        snapshot::SourceSnapshot::capture(&Path::new(env!("CARGO_MANIFEST_DIR")).join("../.."))
            .unwrap();
    let frontend_before = snapshot::SourceSnapshot::capture(frontend_source).unwrap();
    assert!(
        backend_before
            .input_paths()
            .any(|path| path == Path::new("Cargo.toml"))
    );
    let (_backend_scope, _frontend_scope, backend, frontend) =
        prepare(&backend_before, &frontend_before, target_dir);
    bootstrap(&backend);
    let model = backend.join("crates/pipeline-business/src/resources/mod.rs");
    fs::write(&model, MODELS).unwrap();
    let before = snapshot::SourceSnapshot::capture(&backend).unwrap();
    let before_front = snapshot::SourceSnapshot::capture(&frontend).unwrap();
    generate(&backend, false).unwrap();
    before.verify().unwrap();
    before_front.verify().unwrap();
    generate(&backend, true).unwrap();
    verify_outputs(&backend, &frontend);
    let changes = before.changes(&backend).unwrap();
    assert!(changes.iter().any(
        |change| change.relative == Path::new("openapi/openapi.json")
            && change.before.is_some()
            && change.after.is_some()
    ));
    let installed = snapshot::SourceSnapshot::capture(&backend).unwrap();
    let installed_front = snapshot::SourceSnapshot::capture(&frontend).unwrap();
    generate(&backend, true).unwrap();
    installed.verify().unwrap();
    installed_front.verify().unwrap();
    fs::write(
        &model,
        MODELS.replace(
            "pub name: String,",
            "pub name: String,\n    pub note: Option<String>,",
        ),
    )
    .unwrap();
    let fault = frontend.join("src/generation_pipeline_failure.ts");
    fs::copy(
        frontend_source
            .join("scripts/tests/fixtures/resource-workspace/generation-failure.ts.part"),
        &fault,
    )
    .unwrap();
    let failed_backend = snapshot::SourceSnapshot::capture(&backend).unwrap();
    let failed_frontend = snapshot::SourceSnapshot::capture(&frontend).unwrap();
    assert!(generate(&backend, true).unwrap_err().contains("本批未安装"));
    failed_backend.verify().unwrap();
    failed_frontend.verify().unwrap();
    fs::remove_file(fault).unwrap();
    backend_before.verify().unwrap();
    frontend_before.verify().unwrap();
}

pub(super) fn prepare(
    backend_before: &snapshot::SourceSnapshot,
    frontend_before: &snapshot::SourceSnapshot,
    target_dir: &Path,
) -> (tempfile::TempDir, tempfile::TempDir, PathBuf, PathBuf) {
    let backend_cache = backend_before.root.join(".local-tests/generation-pipeline");
    let frontend_cache = frontend_before
        .root
        .join(".local-tests/generation-pipeline");
    fs::create_dir_all(&backend_cache).unwrap();
    fs::create_dir_all(&frontend_cache).unwrap();
    let backend_scope = tempfile::tempdir_in(backend_cache).unwrap();
    let frontend_scope = tempfile::tempdir_in(frontend_cache).unwrap();
    let backend = backend_scope.path().join("backend");
    let frontend = frontend_scope.path().join("frontend");
    backend_before.copy_to(&backend).unwrap();
    frontend_before.copy_to(&frontend).unwrap();
    register_frontend_git(frontend_before, &frontend);
    fs::create_dir_all(backend.join(".local-tests")).unwrap();
    fs::write(backend.join(".local-tests/tools.toml"), format!("[workspace]\nfrontend_dir={:?}\n[generator]\ntarget_dir={:?}\npackage='pipeline-business'\nsync_frontend=true\n", frontend.to_string_lossy(), target_dir.to_string_lossy())).unwrap();
    (backend_scope, frontend_scope, backend, frontend)
}

fn register_frontend_git(source: &snapshot::SourceSnapshot, frontend: &Path) {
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
    let original_index = String::from_utf8(git(&source.root, &index_args, None)).unwrap();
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
        fs::read(source.root.join(relative)).unwrap(),
        fs::read(frontend.join(relative)).unwrap()
    );
    let bytes = git(&source.root, &["cat-file", "blob", object], None);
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
    assert!(source.changes(frontend).unwrap().is_empty());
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

fn bootstrap(root: &Path) {
    let lock_path = root.join("Cargo.lock");
    let original_lock = fs::read(&lock_path).unwrap();
    fs::remove_file(&lock_path).unwrap();
    let invalid = snapshot::SourceSnapshot::capture(root).unwrap();
    let build = |write| {
        GenerationBuilder::new(root)
            .operation(GenerationOperation::NewBusiness("pipeline-business".into()))
            .write(write)
            .plan()
            .unwrap()
            .execute()
    };
    assert!(build(true).unwrap_err().contains("Cargo.lock"));
    invalid.verify().unwrap();
    fs::write(&lock_path, original_lock).unwrap();
    let before = snapshot::SourceSnapshot::capture(root).unwrap();
    build(false).unwrap();
    before.verify().unwrap();
    build(true).unwrap();
    let lock: toml::Value = toml::from_str(&fs::read_to_string(&lock_path).unwrap()).unwrap();
    assert!(
        lock["package"]
            .as_array()
            .unwrap()
            .iter()
            .any(|package| package["name"].as_str() == Some("pipeline-business"))
    );
    assert!(
        before
            .changes(root)
            .unwrap()
            .iter()
            .any(|change| change.relative == Path::new("Cargo.lock"))
    );
    let installed = snapshot::SourceSnapshot::capture(root).unwrap();
    assert!(build(true).unwrap_err().contains("已存在"));
    installed.verify().unwrap();
}

fn generate(root: &Path, write: bool) -> Result<(), String> {
    GenerationBuilder::new(root)
        .operation(GenerationOperation::Resource)
        .package("pipeline-business")
        .sync_frontend(true)
        .write(write)
        .plan()?
        .execute()
}

fn verify_outputs(backend: &Path, frontend: &Path) {
    let document: serde_json::Value =
        serde_json::from_slice(&fs::read(backend.join("openapi/openapi.json")).unwrap()).unwrap();
    for resource in ["table1", "table2"] {
        let path = format!("/api/v1/business/pipeline/{resource}");
        assert!(
            document["paths"].get(&path).is_some(),
            "缺少生成接口 {path}"
        );
        let directory = frontend.join("src/generated/resources").join(resource);
        assert!(directory.join("page.vue").is_file());
        let registration = fs::read_to_string(directory.join("registration.ts")).unwrap();
        assert!(registration.contains(&format!("pipeline.{resource}")));
        assert!(registration.contains("requiresSystemTenant: true"));
        assert!(registration.contains("import(\"./page.vue\")"));
        let api = fs::read_to_string(directory.join("api.ts")).unwrap();
        assert!(api.contains("@/api/generated/operations/system"));
        let system =
            fs::read_to_string(frontend.join("src/api/generated/operations/system.ts")).unwrap();
        let core =
            fs::read_to_string(frontend.join("src/api/generated/operations/core.ts")).unwrap();
        assert!(system.contains(&format!("get_business_pipeline_{resource}")));
        assert!(!core.contains(&format!("get_business_pipeline_{resource}")));
    }
    assert_eq!(
        fs::read(backend.join("openapi/openapi.json")).unwrap(),
        fs::read(frontend.join("openapi/openapi.json")).unwrap()
    );
}

pub(super) const MODELS: &str = r#"
#[derive(ryframe_sdk::ResourceModel)]
#[resource(name="table1",title="表一",table="table1",database="control",menu_parent="system")]
pub struct Table1 {
    #[resource(primary_key,auto_increment)] pub id: i64,
    pub name: String,
    #[resource(sql_type="DECIMAL(20,6)",default="0.125000")] pub price: ryframe_sdk::rust_decimal::Decimal,
}

#[derive(ryframe_sdk::ResourceModel)]
#[resource(name="table2",title="表二",table="table2",database="control",menu_parent="system")]
pub struct Table2 {
    #[resource(primary_key,auto_increment)] pub id: u64,
    pub name: String,
    pub reference_id: Option<i64>,
}

pub fn descriptors() -> Vec<ryframe_sdk::ResourceDescriptor> {
    vec![<Table1 as ryframe_sdk::ResourceModel>::descriptor(), <Table2 as ryframe_sdk::ResourceModel>::descriptor()]
}
"#;
