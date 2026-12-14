//! 参考备份从已停止的同一来源重新读取真实数据，只在本地发布备份。
use std::{fs, path::Path};

use serde_json::{Value, json};

use super::{inputs, model, native, path, proof, readonly::BackupDatabases, text};
use crate::Result;
use inputs::document::{self, Document};
use native::{
    export::transport::{
        CommandOutput, CommandSpec, CommandTimeout, StderrDigest, SystemTransport, Transport,
    },
    resources::common,
    target_verify::guard::Inputs,
};

mod objects;

pub(super) fn run(
    backend: &Path,
    reference: &Document,
    work: &Path,
    request: &Value,
) -> Result<Value> {
    let plan = &reference.value;
    let raw = document::read(path(&request["inventory"])?, backend, "共享导出原始库存")?;
    let inventory = model::backup_inventory(plan, &raw.value, || {
        native::source::protocol::request(&json!({"action":"source-snapshot","root":backend}))
    })?;
    inputs::inventory::validate(plan, &inventory)?;
    let generation = document::read(
        path(&request["source_generation"])?,
        backend,
        "备份来源停止代次",
    )?;
    let published = document::read(
        path(&request["source_export_result"])?,
        backend,
        "共享导出发布",
    )?;
    let protected = hold_inputs([reference, &raw, &generation, &published])?;
    if inputs::backup::direct::is_direct(&published.value) {
        return run_direct(
            backend,
            reference,
            work,
            request,
            &inventory,
            [&raw, &generation, &published],
            &protected,
        );
    }
    let verify_source =
        || verify_source(backend, plan, &inventory, [&raw, &generation, &published]);
    let source = verify_source()?;
    let stopped = || require_stopped(backend, &plan["source"], common::process_identity);
    stopped()?;
    let stage = Stage {
        backend,
        reference: plan,
        work,
        inventory: &inventory,
        plan_path: path(&request["plan"])?,
        transport: &SystemTransport,
    };
    let result = stage.copy(&source, || {
        stopped()?;
        let verified = verify_source()?;
        protected.check()?;
        Ok(verified)
    })?;
    protected.check()?;
    Ok(result)
}

fn run_direct(
    backend: &Path,
    reference: &Document,
    work: &Path,
    request: &Value,
    inventory: &Value,
    [raw, generation, publication]: [&Document; 3],
    protected: &Inputs,
) -> Result<Value> {
    use crate::recovery::source::evidence::control::candidate_direct::with_stopped;
    let generation_binding = document::binding(generation);
    let publication_binding = document::binding(publication);
    let plan = &reference.value;
    with_stopped(
        backend,
        &generation_binding,
        publication
            .value
            .get("continuation")
            .map(|value| &value["result"]),
        |stopped| {
            let held = direct_payloads(backend, &publication.value["export"])?;
            let read = || {
                native::export::candidate_direct::read_published_stopped(
                    backend,
                    &publication_binding,
                    stopped,
                    held.as_ref(),
                )
            };
            let published = read()?;
            inputs::backup::direct::require_inputs(&published, generation, raw)?;
            let source = inputs::backup::direct::verify_published(
                backend,
                plan,
                inventory,
                &generation_binding,
                &published,
            )?;
            #[cfg(windows)]
            let started = std::time::Instant::now();
            let storage = stopped.observe_storage()?;
            #[cfg(windows)]
            let full_elapsed = started.elapsed();
            #[cfg(windows)]
            let retained = stopped
                .continuation
                .as_ref()
                .map(|proof| proof.backup_window(backend).map(|window| (proof, window)))
                .transpose()?;
            let checkpoint = || {
                #[cfg(windows)]
                protected.check_identities()?;
                #[cfg(not(windows))]
                protected.checkpoint()?;
                #[cfg(windows)]
                if let Some((proof, window)) = &retained {
                    stopped.checkpoint()?;
                    proof.check_backup_clock()?;
                    window.check()?;
                    proof.check_backup_clock()?;
                    return stopped.checkpoint();
                }
                if stopped.observe_storage_in_window()? != storage {
                    return Err("候选备份读取期间原存储或受管角色发生变化".into());
                }
                Ok(())
            };
            #[cfg(windows)]
            let mut pending = retained.as_ref();
            let result = (|| {
                // 在独占 STOP 锁内先对照两种观察，未通过时不能创建备份。
                #[cfg(windows)]
                if let Some((proof, _)) = &retained {
                    let fast_elapsed = compare_window(
                        &storage,
                        || {
                            checkpoint()?;
                            Ok(proof.storage())
                        },
                        || stopped.observe_storage(),
                    )?;
                    eprintln!(
                        "candidate-backup full_ms={} held_ms={}",
                        full_elapsed.as_millis(),
                        fast_elapsed.as_millis()
                    );
                }
                let transport = BackupReads {
                    plan,
                    checkpoint: &checkpoint,
                };
                let stage = Stage {
                    backend,
                    reference: plan,
                    work,
                    inventory,
                    plan_path: path(&request["plan"])?,
                    transport: &transport,
                };
                stage.copy(&source, || {
                    #[cfg(windows)]
                    if let Some((proof, window)) = pending.take() {
                        window.finish()?;
                        proof.check_backup_clock()?;
                    }
                    // Windows 在本次锁内终检原 SQL/对象载荷，后继近端核验复用持有的正文证明。
                    if let Some(held) = &held {
                        held.check_end()?;
                    }
                    let final_origin = read()?;
                    stopped.boundary()?;
                    protected.check()?;
                    inputs::backup::direct::verify_published(
                        backend,
                        plan,
                        inventory,
                        &generation_binding,
                        &final_origin,
                    )
                })
            })();
            #[cfg(windows)]
            if let Some((_, window)) = pending {
                return CommandTimeout::preserve(result, window.finish())?.0;
            }
            let result = result?;
            protected.check()?;
            Ok(result)
        },
    )
}

#[cfg(any(windows, test))]
fn compare_window(
    storage: &Value,
    fast: impl FnOnce() -> Result<Value>,
    full: impl FnOnce() -> Result<Value>,
) -> Result<std::time::Duration> {
    let start = std::time::Instant::now();
    let observed = fast()?;
    let elapsed = start.elapsed();
    if observed != *storage || full()? != *storage {
        return Err("接续备份快速核验与完整现场不一致".into());
    }
    Ok(elapsed)
}

fn direct_payloads(
    backend: &Path,
    descriptor: &Value,
) -> Result<Option<native::export::frozen::HeldPayloads>> {
    #[cfg(windows)]
    {
        native::export::frozen::HeldPayloads::open(backend, descriptor).map(Some)
    }
    #[cfg(not(windows))]
    {
        let _ = (backend, descriptor);
        Ok(None)
    }
}

struct Stage<'a, T> {
    backend: &'a Path,
    reference: &'a Value,
    work: &'a Path,
    inventory: &'a Value,
    plan_path: &'a Path,
    transport: &'a T,
}

impl<T: Transport> Stage<'_, T> {
    fn copy(&self, source: &Value, verify_source: impl FnOnce() -> Result<Value>) -> Result<Value> {
        let databases =
            BackupDatabases::capture(self.backend, self.plan_path, self.reference, self.work)?;
        let storage = objects::Storage {
            backend: self.backend,
            source: &self.reference["source"],
            transport: self.transport,
        };
        databases.verify(self.transport)?;
        storage.verify_owners(self.work)?;
        let root = self.work.join("backup");
        fs::create_dir(&root)?;
        let mut artifacts = dump_databases(
            &root,
            self.reference,
            self.inventory,
            &databases,
            self.transport,
        )?;
        storage.store_buckets(&root, self.inventory, &mut artifacts)?;
        publish(
            self.backend,
            &root,
            self.reference,
            self.inventory,
            artifacts,
            source,
            || {
                databases.check()?;
                verify_source()
            },
        )
    }
}

struct BackupReads<'a> {
    plan: &'a Value,
    checkpoint: &'a dyn Fn() -> Result<()>,
}

impl BackupReads<'_> {
    fn command(&self, spec: &CommandSpec) -> Result<()> {
        let args = &spec.args;
        let mysql = Path::new(text(&self.plan["tools"]["mysql"]["path"])?);
        let dump = Path::new(text(&self.plan["tools"]["mysqldump"]["path"])?);
        let read = if spec.program == mysql {
            use native::target_verify::database::evidence::verification_sql;
            let identity = verification_sql("identity")?;
            let ownership = verification_sql("ownership")?;
            args.last()
                .is_some_and(|sql| sql == identity || sql == ownership)
                && args
                    .get(args.len().saturating_sub(2))
                    .is_some_and(|flag| flag == "--execute")
        } else if spec.program == dump {
            ["--no-create-info", "--skip-lock-tables", "--skip-triggers"]
                .into_iter()
                .all(|flag| args.iter().any(|arg| flag == arg))
        } else {
            false
        };
        if !read || spec.stdin.is_some() {
            return Err("直建候选备份仅允许两项原已登记 MySQL 工具执行固定只读操作".into());
        }
        Ok(())
    }

    fn checked<R>(&self, read: impl FnOnce() -> Result<R>) -> Result<R> {
        (self.checkpoint)()?;
        let result = read();
        let (result, ()) = CommandTimeout::preserve(result, (self.checkpoint)())?;
        result
    }
}

impl Transport for BackupReads<'_> {
    fn run(&self, spec: CommandSpec) -> Result<CommandOutput> {
        self.command(&spec)?;
        self.checked(|| SystemTransport.run(spec))
    }

    fn run_mysql_verification(&self, spec: CommandSpec) -> Result<(CommandOutput, StderrDigest)> {
        self.command(&spec)?;
        self.checked(|| SystemTransport.run_mysql_verification(spec))
    }

    fn run_private(&self, _: CommandSpec) -> Result<CommandOutput> {
        Err("直建候选备份拒绝私有 SQL 执行入口".into())
    }

    fn s3(&self, request: native::s3::Request) -> Result<Value> {
        if !matches!(&request.operation, native::s3::Operation::Get { .. }) {
            return Err("直建候选正式备份只允许读取原对象和归属".into());
        }
        self.checked(|| SystemTransport.s3(request))
    }
}

fn hold_inputs<const N: usize>(documents: [&Document; N]) -> Result<Inputs> {
    let protected = Inputs::open(documents.map(|document| document.path.clone()))?;
    for document in documents {
        document.assert_unchanged()?;
    }
    Ok(protected)
}

fn verify_source(
    backend: &Path,
    plan: &Value,
    inventory: &Value,
    documents: [&Document; 3],
) -> Result<Value> {
    let [_, generation, published] = documents;
    let verified = inputs::backup::verify_source(
        backend,
        plan,
        inventory,
        &document::binding(generation),
        &document::binding(published),
        true,
    )?;
    for document in documents {
        document.assert_unchanged()?;
    }
    Ok(verified)
}

fn require_stopped(
    backend: &Path,
    side: &Value,
    process: impl Fn(u32) -> Result<Option<Value>>,
) -> Result<()> {
    let runtime = path(&side["runtime_dir"])?;
    for role in ["api", "worker"] {
        let receipt = document::read(
            &runtime.join(format!("{role}.json")),
            backend,
            "备份进程登记",
        )?;
        let value = &receipt.value;
        if value["format_version"].as_u64() != Some(1)
            || value["role"] != role
            || value["scope_id"] != side["scope_id"]
        {
            return Err("备份进程收据的角色或隔离 scope 不匹配".into());
        }
        let pid = value["identity"]["pid"]
            .as_u64()
            .and_then(|pid| u32::try_from(pid).ok())
            .filter(|pid| *pid > 1)
            .ok_or("备份进程收据 PID 无效")?;
        if process(pid)?.is_some() {
            return Err("备份期间已登记 API/Worker 必须停止；PID 重用也须重新确认".into());
        }
        receipt.assert_unchanged()?;
    }
    Ok(())
}

fn dump_databases(
    root: &Path,
    plan: &Value,
    inventory: &Value,
    databases: &BackupDatabases,
    transport: &impl Transport,
) -> Result<Vec<Value>> {
    let directory = root.join("databases");
    fs::create_dir(&directory)?;
    let declared = native::json::array(&plan["source"]["databases"], "备份数据库")?;
    native::json::array(&inventory["databases"], "备份数据库库存")?
        .iter()
        .map(|database| {
            let key = text(&database["key"])?;
            let selected = declared
                .iter()
                .find(|db| db["key"] == key)
                .ok_or("备份数据库未登记")?;
            let tables = native::json::array(&database["tables"], "备份数据库表")?
                .iter()
                .map(|table| text(&table["table"]))
                .collect::<Result<Vec<_>>>()?;
            let relative = format!("databases/{key}.sql");
            databases.dump(transport, selected, &tables, &root.join(&relative))?;
            artifact(root, &relative, &format!("db:{key}"))
        })
        .collect()
}

fn artifact(root: &Path, relative: &str, resource: &str) -> Result<Value> {
    let file = root.join(relative);
    super::unlinked(&file)?;
    let digest = native::digest::file(&file)?;
    Ok(
        json!({"relative_path":relative,"resource":resource,"bytes":digest.bytes,"sha256":digest.sha256}),
    )
}

fn publish(
    backend: &Path,
    root: &Path,
    plan: &Value,
    inventory: &Value,
    artifacts: Vec<Value>,
    source: &Value,
    verify_source: impl FnOnce() -> Result<Value>,
) -> Result<Value> {
    let manifest = model::manifest(
        &json!({"plan":plan,"inventory":inventory,"artifacts":artifacts,"root":root}),
    )?;
    if verify_source()? != *source {
        return Err("备份期间共享导出或来源绑定被替换".into());
    }
    // 活体复核可能耗时，发布前重新确认将被绑定的实际本地备份文件。
    inputs::inventory::verify_artifacts(root, &manifest)?;
    let file = root.join("manifest.json");
    super::unlinked(&file)?;
    native::json::write_new(&file, &manifest)?;
    let document = document::read(&file, backend, "正式备份清单")?;
    if document.value != manifest {
        return Err("正式备份清单在发布期间变化".into());
    }
    let value = json!({"format_version":2,"kind":"restore-reference-backup","reference_plan":plan,
        "manifest":document::binding(&document),"backup_root":root,"artifacts":artifacts.len(),
        "source_export":source["source_export"],"source_generation":source["source_generation"]});
    proof::backup_result(&json!({"value":value}))?;
    document.assert_unchanged()?;
    Ok(value)
}

#[cfg(test)]
#[path = "../../../../../tests/unit/recovery/source/evidence/reference_workflow/backup.rs"]
mod tests;

#[cfg(test)]
mod direct_tests {
    use super::*;
    use native::export::transport::StdoutTarget;
    use std::{cell::Cell, collections::BTreeMap, path::PathBuf, time::Duration};

    #[test]
    fn direct_backup_window_rejects_drift_before_any_read() -> Result<()> {
        let original = json!({"redis":1,"rustfs":2});
        let same = || Ok(original.clone());
        compare_window(&original, same, same)?;
        let drift = || Ok(json!({"redis":1,"rustfs":3}));
        assert!(compare_window(&original, drift, same).is_err());
        assert!(compare_window(&original, same, drift).is_err());
        let failed = || Err("观察失响".into());
        assert!(compare_window(&original, failed, same).is_err());
        assert!(compare_window(&original, same, failed).is_err());
        Ok(())
    }

    #[test]
    fn direct_backup_read_boundary_checks_failed_reads_and_rejects_unbound_queries() -> Result<()> {
        let plan =
            json!({"tools":{"mysql":{"path":"mysql-test"},"mysqldump":{"path":"dump-test"}}});
        let checks = Cell::new(0);
        let checkpoint = || {
            checks.set(checks.get() + 1);
            Ok(())
        };
        let reader = BackupReads {
            plan: &plan,
            checkpoint: &checkpoint,
        };
        let mut command = CommandSpec {
            program: PathBuf::from("mysql-test"),
            args: vec![
                "--execute".into(),
                "SELECT @@server_uuid, DATABASE();".into(),
            ],
            cwd: PathBuf::new(),
            environment: BTreeMap::new(),
            stdin: None,
            stdout: StdoutTarget::Capture,
            work_dir: PathBuf::new(),
            label: "test".into(),
            timeout: Duration::ZERO,
        };
        reader.command(&command)?;
        command.args[1] = "SELECT 10;".into();
        assert!(reader.command(&command).is_err());
        command.program = PathBuf::from("unbound-executable");
        assert!(reader.command(&command).is_err());
        assert!(reader.checked::<()>(|| Err("读取结果未知".into())).is_err());
        assert_eq!(checks.get(), 2);
        Ok(())
    }
}
