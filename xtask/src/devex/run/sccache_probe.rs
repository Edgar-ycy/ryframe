use std::{
    collections::BTreeMap,
    fs,
    net::{Ipv4Addr, TcpListener},
    path::Path,
    process::Command,
};

use super::sccache_job::{Job, Receipt};
use crate::devex::memory::MemoryReading;

#[test]
#[ignore = "需要原生 Windows sccache，可用于独立诊断"]
fn windows_sccache_job_cold_miss_and_warm_hit() {
    let local = crate::workspace::root_dir().join(".local-tests");
    fs::create_dir_all(&local).unwrap();
    let directory = tempfile::tempdir_in(&local).unwrap();
    let root = directory.path().canonicalize().unwrap();
    fs::create_dir(root.join("src")).unwrap();
    fs::create_dir(root.join("cache")).unwrap();
    fs::write(
        root.join("Cargo.toml"),
        "[workspace]\n[package]\nname = \"sccache_job_probe\"\nversion = \"0.0.0\"\nedition = \"2024\"\n",
    )
    .unwrap();
    fs::write(
        root.join("Cargo.lock"),
        "version = 4\n\n[[package]]\nname = \"sccache_job_probe\"\nversion = \"0.0.0\"\n",
    )
    .unwrap();
    fs::write(root.join("src/lib.rs"), "pub fn probe() -> u32 { 42 }\n").unwrap();
    let config = root.join("sccache.toml");
    fs::write(&config, "").unwrap();

    let reserved = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let port = reserved.local_addr().unwrap().port();
    let environment = BTreeMap::from([
        ("SCCACHE_SERVER_PORT".to_owned(), port.to_string()),
        (
            "SCCACHE_DIR".to_owned(),
            root.join("cache").display().to_string(),
        ),
        ("SCCACHE_CONF".to_owned(), config.display().to_string()),
        ("CARGO_INCREMENTAL".to_owned(), "0".to_owned()),
        ("RUSTC_WRAPPER".to_owned(), "sccache".to_owned()),
    ]);
    assert!(Job::start(&root, &environment).is_err());
    assert_eq!(reserved.local_addr().unwrap().port(), port);
    drop(reserved);

    let target = root.join("target");
    let cold = measure(&root, &target, &environment);
    assert_eq!(rust_count(&cold, "cache_hits"), 0);
    assert_eq!(rust_count(&cold, "cache_misses"), 1);
    let target = target.canonicalize().unwrap();
    assert_eq!(target.parent(), Some(root.as_path()));
    let cleaned = Command::new("cargo")
        .args([
            "+1.100.0",
            "clean",
            "-p",
            "sccache_job_probe",
            "--target-dir",
        ])
        .arg(&target)
        .current_dir(&root)
        .status()
        .unwrap();
    assert!(cleaned.success());

    let warm = measure(&root, &target, &environment);
    assert_eq!(rust_count(&warm, "cache_hits"), 1);
    assert_eq!(rust_count(&warm, "cache_misses"), 0);
    assert_ne!(
        (cold.server_pid, &cold.server_created_100ns),
        (warm.server_pid, &warm.server_created_100ns)
    );
    println!(
        "诊断通过：冷、暖峰值分别为 {:?}、{:?} 字节，端口可重新绑定",
        cold.peak_bytes, warm.peak_bytes
    );
    assert!(TcpListener::bind((Ipv4Addr::LOCALHOST, port)).is_ok());
}

fn measure(root: &Path, target: &Path, environment: &BTreeMap<String, String>) -> Receipt {
    let mut job = Job::start(root, environment).unwrap();
    let mut cargo = Command::new("cargo");
    cargo
        .args([
            "+1.100.0",
            "build",
            "--offline",
            "--locked",
            "--jobs",
            "1",
            "--target-dir",
        ])
        .arg(target)
        .envs(environment)
        .env_remove("SCCACHE_RECACHE")
        .current_dir(root);
    let (status, reading) = job.execute(cargo).unwrap();
    assert!(status.success());
    let MemoryReading::Measured { peak_bytes } = reading else {
        panic!("原生 Windows Job 没有实际峰值");
    };
    let receipt = job.finish().unwrap();
    assert_eq!(receipt.peak_bytes, Some(peak_bytes));
    receipt
}

fn rust_count(receipt: &Receipt, category: &str) -> u64 {
    receipt.stats["stats"][category]["counts"]["Rust"]
        .as_u64()
        .unwrap_or(0)
}
