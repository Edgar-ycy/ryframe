use super::{
    fixture::{MODELS, prepare},
    snapshot,
};
use ryframe_generator::command::{GenerationBuilder, GenerationOperation};
use std::{
    fs,
    path::{Path, PathBuf},
    sync::OnceLock,
    time::Instant,
};

#[path = "conflicts.rs"]
mod conflicts;

#[test]
fn build_summary_preserves_nested_durations_without_raw_diagnostics() {
    use conflicts::build_summary;
    let log = "    Blocking waiting for file lock on build directory\r\n\
        Finished `dev` profile [unoptimized] target(s) in 2m 10s\n\
        Finished `dev` profile [unoptimized] target(s) in 0.82s\n\
        Finished `dev` profile target(s) in 12 private-paths\n";
    assert_eq!(
        build_summary(log),
        (vec!["2m 10s".to_owned(), "0.82s".to_owned()], 1)
    );
    assert_eq!(build_summary("编译失败"), (vec![], 0));
    let colored = "\x1b[1m\x1b[92m    Finished\x1b[0m `dev` profile target(s) in 2m 10s\x1b[0m\n\
        \x1b[1;36m    Blocking\x1b[0m waiting for file lock on build directory\n\
        Finished `dev` profile target(s) in 3 private-paths\x1b[0m\n\
        Finished `dev` profile target(s) in 4\x1b[private-ms\n";
    assert_eq!(build_summary(colored), (vec!["2m 10s".to_owned()], 1));
}

struct Baseline {
    backend: snapshot::SourceSnapshot,
    frontend: snapshot::SourceSnapshot,
    generated: snapshot::SourceSnapshot,
    target: PathBuf,
}

fn generate_baseline(frontend_source: &Path, target_dir: &Path) -> Baseline {
    let started = Instant::now();
    let backend_before =
        snapshot::SourceSnapshot::capture(&Path::new(env!("CARGO_MANIFEST_DIR")).join("../.."))
            .unwrap();
    let frontend_before = snapshot::SourceSnapshot::capture(frontend_source).unwrap();
    let (_backend_scope, _frontend_scope, backend, frontend) = prepare(
        &backend_before.root,
        &backend_before,
        &frontend_before,
        target_dir,
    );
    GenerationBuilder::new(&backend)
        .operation(GenerationOperation::NewBusiness("pipeline-business".into()))
        .write(true)
        .plan()
        .unwrap()
        .execute()
        .unwrap();
    let model = backend.join("crates/pipeline-business/src/resources/mod.rs");
    fs::write(&model, MODELS).unwrap();
    let generate = |sync| {
        GenerationBuilder::new(&backend)
            .operation(GenerationOperation::Resource)
            .package("pipeline-business")
            .sync_frontend(sync)
            .write(true)
            .plan()?
            .execute()
    };
    // 仅构建一次有效后端 baseline；不执行原前端正链、重复生成或 TS 故障链。
    generate(false).unwrap();
    let generated = snapshot::SourceSnapshot::capture(&backend).unwrap();
    assert!(frontend_before.changes(&frontend).unwrap().is_empty());
    eprintln!(
        "跨模块冲突基线生成耗时 {} ms",
        started.elapsed().as_millis()
    );
    Baseline {
        backend: backend_before,
        frontend: frontend_before,
        generated,
        target: target_dir.to_owned(),
    }
}

pub(super) fn verify_conflicts(frontend_source: &Path, target_dir: &Path, cases: &[(&str, &str)]) {
    // 仅共享本次测试进程中的源码字节，每组重新绑定自己的前端索引和工具配置。
    static BASELINE: OnceLock<Baseline> = OnceLock::new();
    let base = BASELINE.get_or_init(|| generate_baseline(frontend_source, target_dir));
    assert_eq!(base.frontend.root, frontend_source.canonicalize().unwrap());
    assert_eq!(base.target, target_dir);
    let started = Instant::now();
    let (_backend_scope, _frontend_scope, backend, frontend) = prepare(
        &base.backend.root,
        &base.generated,
        &base.frontend,
        target_dir,
    );
    assert!(base.generated.changes(&backend).unwrap().is_empty());
    eprintln!(
        "跨模块冲突独立副本耗时 {} ms",
        started.elapsed().as_millis()
    );
    let model = backend.join("crates/pipeline-business/src/resources/mod.rs");
    fs::write(
        model,
        MODELS.replace(
            "pub name: String,",
            "pub name: String,\n    pub note: Option<String>,",
        ),
    )
    .unwrap();
    conflicts::verify(
        &backend,
        Some(&frontend),
        "pipeline_business",
        cases,
        |sync| {
            let output = std::process::Command::new(env!("CARGO_BIN_EXE_ryframe-generate"))
                .args([
                    "resource",
                    "--package",
                    "pipeline-business",
                    "--write",
                    if sync {
                        "--sync-frontend"
                    } else {
                        "--no-sync-frontend"
                    },
                ])
                .current_dir(backend.join("crates/pipeline-business/src"))
                .output()
                .map_err(|error| error.to_string())?;
            if output.status.success() {
                Ok(())
            } else {
                Err(format!(
                    "{}\n{}",
                    String::from_utf8_lossy(&output.stdout),
                    String::from_utf8_lossy(&output.stderr)
                ))
            }
        },
    );
    base.backend.verify().unwrap();
    base.frontend.verify().unwrap();
}
