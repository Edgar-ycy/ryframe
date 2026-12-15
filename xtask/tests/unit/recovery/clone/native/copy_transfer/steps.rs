use super::*;
use std::{fs::OpenOptions, io::Write, path::PathBuf};

use crate::recovery::clone::native::copy_ledger::session::tests::{ARTIFACT, Fixture, images};

#[path = "steps_database.rs"]
mod database;

#[path = "steps_finish.rs"]
mod finish_cases;
#[path = "steps_resume_database_before.rs"]
mod resume_database_before;
#[path = "steps_resume_environment.rs"]
mod resume_environment;
#[path = "steps_resume_locks.rs"]
mod resume_locks;
#[path = "steps_resume_object.rs"]
mod resume_object;
#[path = "steps_resume_orphan.rs"]
mod resume_orphan;

fn declaration(object_count: usize) -> Value {
    json!({
        "databases": [{"key":"control", "artifact":{"sha256":ARTIFACT}}],
        "objects": (0..object_count).map(|index| json!({
            "bucket":"uploads", "target_key":format!("target-{index}"),
            "artifact":{"sha256":ARTIFACT},
        })).collect::<Vec<_>>(),
    })
}

struct FixtureIo {
    current: Map<String, Value>,
    bases: Map<String, Value>,
    writes: Vec<String>,
    object_batches: Vec<Vec<String>>,
    database_ids: Vec<String>,
    database_events: Vec<DatabaseEvent>,
    database_evidence: Map<String, Value>,
    database_fault: Option<DatabaseFault>,
    source_fault: Option<SourceFault>,
    omitted_database: Option<String>,
    stop_at: Option<String>,
    committed_write_image: Option<Value>,
    resume_target_usable: bool,
    complete_checks: usize,
    final_check: fn() -> Result<()>,
}

#[derive(Debug, PartialEq, Eq)]
enum DatabaseEvent {
    Observe(Vec<String>),
    Write(String),
    WriteObject(String),
    VerifyComplete,
}

enum DatabaseFault {
    Checkpoint,
    Basis(String),
    Ledger(PathBuf),
    Evidence(String),
}

enum SourceFault {
    StorageLost {
        after_writes: usize,
        reads: Vec<usize>,
    },
    ObjectProof(String),
}

fn source_checkpoint(written: usize, after_writes: usize, reads: &mut Vec<usize>) -> Result<()> {
    use super::super::authority::{complete_checkpoint, select_source_storage};
    use crate::cli::CloneSide;
    use std::cell::RefCell;

    let backend = PathBuf::from("backend");
    let run = backend.join("seed-run");
    let storage = Some(json!({"generation":7}));
    let events = RefCell::new(Vec::new());
    let record = |event: &'static str| -> Result<()> {
        events.borrow_mut().push(event);
        Ok(())
    };
    let result = complete_checkpoint(
        || record("request"),
        || record("stopped"),
        &storage,
        || {
            select_source_storage(
                &backend,
                &run,
                &json!({"copy_stage":"source_to_seed"}),
                |root, directory, side| {
                    assert_eq!(root, backend);
                    assert_eq!(directory, run);
                    assert_eq!(side, CloneSide::Source);
                    record("storage")?;
                    reads.push(written);
                    if written < after_writes {
                        Ok(storage.clone())
                    } else if written == 0 {
                        Err("测试：首轮源存储失联".into())
                    } else {
                        Err("测试：首个数据库提交后源存储失联".into())
                    }
                },
                |_, _| panic!("首次复制不能解析继承来源"),
            )
        },
        || record("source-after"),
        || record("target"),
    );
    let events = events.into_inner();
    if written < after_writes {
        assert_eq!(
            events,
            [
                "request",
                "stopped",
                "storage",
                "source-after",
                "target",
                "request"
            ]
        );
    } else {
        assert_eq!(events, ["request", "stopped", "storage"]);
    }
    result
}

impl FixtureIo {
    fn new(plan: &Plan<'_>) -> Self {
        let mut current = Map::new();
        let mut bases = Map::new();
        for (index, step) in plan.all().enumerate() {
            let hash = format!("{index:064x}");
            let (before, after) = if step.kind == Kind::Database {
                let initial = json!({"kind":"database","resource_sha256":hash,
                    "schema_sha256":"d".repeat(64), "tables_sha256":"e".repeat(64),
                    "preserved_sha256":"f".repeat(64)});
                (initial.clone(), initial)
            } else {
                images(char::from_digit(index.try_into().unwrap(), 16).unwrap())
            };
            current.insert(step.id.clone(), before.clone());
            bases.insert(step.id.clone(), json!({"before":before,"after":after}));
        }
        Self {
            current,
            bases,
            writes: Vec::new(),
            object_batches: Vec::new(),
            database_ids: plan.databases.iter().map(|step| step.id.clone()).collect(),
            database_events: Vec::new(),
            database_evidence: Map::new(),
            database_fault: None,
            source_fault: None,
            omitted_database: None,
            stop_at: None,
            committed_write_image: None,
            resume_target_usable: true,
            complete_checks: 0,
            final_check: || Ok(()),
        }
    }

    fn snapshot<'a>(
        &self,
        steps: impl Iterator<Item = &'a Step<'a>>,
    ) -> Observation<Map<String, Value>> {
        let images = steps
            .map(|step| (step.id.clone(), self.current[&step.id].clone()))
            .collect::<Map<_, _>>();
        Observation {
            evidence: images.clone(),
            images,
        }
    }
}

impl CopyIo for FixtureIo {
    type Evidence = Map<String, Value>;

    fn checkpoint(&mut self, _: Option<&Step<'_>>) -> Result<()> {
        if let Some(SourceFault::StorageLost {
            after_writes,
            reads,
        }) = &mut self.source_fault
        {
            source_checkpoint(self.writes.len(), *after_writes, reads)?;
        }
        if !matches!(self.database_events.last(), Some(DatabaseEvent::Observe(_))) {
            return Ok(());
        }
        match self.database_fault.take() {
            Some(DatabaseFault::Checkpoint) => return Err("测试：数据库观察后代次校验失败".into()),
            Some(DatabaseFault::Basis(id)) => {
                self.bases.get_mut(&id).unwrap()["after"]["tables_sha256"] = json!("9".repeat(64));
            }
            Some(DatabaseFault::Ledger(path)) => {
                OpenOptions::new()
                    .append(true)
                    .open(path)?
                    .write_all(b"\n")?;
            }
            Some(DatabaseFault::Evidence(id)) => {
                self.database_evidence.get_mut(&id).unwrap()["tables_sha256"] =
                    json!("9".repeat(64));
            }
            None => {}
        }
        Ok(())
    }

    fn check_resume_target(&mut self) -> Result<()> {
        if !self.resume_target_usable {
            return Err("目标 Redis 缺少初始化标记".into());
        }
        Ok(())
    }

    fn basis(&mut self, step: &Step<'_>) -> Result<Basis> {
        if matches!(&self.source_fault, Some(SourceFault::ObjectProof(id)) if id == &step.id) {
            return Err("测试：当前对象原始证明损坏".into());
        }
        Ok(Basis {
            before: self.bases[&step.id]["before"].clone(),
            after: self.bases[&step.id]["after"].clone(),
        })
    }

    fn observe_databases(&mut self, all: &[Step<'_>]) -> Result<Observation<Self::Evidence>> {
        let ids = all.iter().map(|step| step.id.clone()).collect::<Vec<_>>();
        assert_eq!(ids, self.database_ids);
        let mut observed = self.snapshot(all.iter());
        if let Some(id) = self.omitted_database.take() {
            assert!(observed.images.remove(&id).is_some());
            assert!(observed.evidence.remove(&id).is_some());
        }
        self.database_evidence = observed.evidence.clone();
        self.database_events.push(DatabaseEvent::Observe(ids));
        Ok(observed)
    }

    fn observe_objects(&mut self, selected: &[&Step<'_>]) -> Result<Observation<Self::Evidence>> {
        self.object_batches
            .push(selected.iter().map(|step| step.id.clone()).collect());
        Ok(self.snapshot(selected.iter().copied()))
    }

    fn check_observation(&mut self, observed: &Observation<Self::Evidence>) -> Result<()> {
        assert_eq!(observed.images, observed.evidence);
        if observed
            .images
            .values()
            .any(|image| image["kind"] == "database")
            && observed.evidence != self.database_evidence
        {
            return Err("测试：数据库原观察证据变化".into());
        }
        Ok(())
    }

    fn write(&mut self, step: &Step<'_>, session: &mut Session<'_>, basis: &Basis) -> Result<()> {
        session.write_once(
            &step.id,
            &basis.before,
            &basis.after,
            step.artifact,
            |check| {
                check()?;
                self.writes.push(step.id.clone());
                if step.kind == Kind::Database {
                    self.database_events
                        .push(DatabaseEvent::Write(step.id.clone()));
                } else {
                    self.database_events
                        .push(DatabaseEvent::WriteObject(step.id.clone()));
                }
                if self.stop_at.as_ref() == Some(&step.id) {
                    if let Some(image) = self.committed_write_image.take() {
                        self.current.insert(step.id.clone(), image);
                    }
                    return Err("复制进程结束，资源写入结果未知".into());
                }
                let image = if self.stop_at.is_none() {
                    self.committed_write_image.take()
                } else {
                    None
                };
                let committed = image.unwrap_or_else(|| basis.after.clone());
                self.current.insert(step.id.clone(), committed);
                check()
            },
        )
    }

    fn verify_complete(&mut self) -> Result<()> {
        self.complete_checks += 1;
        self.database_events.push(DatabaseEvent::VerifyComplete);
        (self.final_check)()
    }
}

#[test]
fn source_storage_loss_at_first_checkpoint_prevents_observation_writes_and_publication() {
    use crate::recovery::clone::native::copy_transfer::record::Prepared;
    use finish_cases::{
        completion_count, database_writes, four_database_declaration, run_published_copy,
    };

    let fixture = Fixture::new();
    let mut declaration = four_database_declaration(2);
    declaration["pending_target_actions"] = json!([]);
    let prepared = Prepared::from_test_session(&fixture.copy, declaration).unwrap();
    let plan = Plan::from_verified(&prepared.plan).unwrap();
    let mut io = FixtureIo::new(&plan);
    database_writes(&mut io, &plan.databases);
    io.source_fault = Some(SourceFault::StorageLost {
        after_writes: 0,
        reads: Vec::new(),
    });
    let error = run_published_copy(&fixture, &prepared, &plan, Mode::New, &mut io).unwrap_err();
    assert_eq!(error.to_string(), "测试：首轮源存储失联");
    let Some(SourceFault::StorageLost { reads, .. }) = io.source_fault else {
        panic!("首轮来源核验未保留读取记录");
    };
    assert_eq!(reads, [0]);
    assert!(io.database_events.is_empty());
    assert!(io.object_batches.is_empty());
    assert!(io.writes.is_empty());
    assert_eq!(io.complete_checks, 0);
    assert_eq!(completion_count(&fixture.copy.join("ledger")), 0);
    assert!(!fixture.copy.join("result.json").try_exists().unwrap());
}

#[test]
fn source_failures_stop_at_the_unconfirmed_commit_or_before_the_first_put() {
    use crate::recovery::clone::native::{copy_ledger::inspect, copy_transfer::record::Prepared};
    use finish_cases::{
        completion_count, database_writes, four_database_declaration, run_published_copy,
    };

    for after_commit in [true, false] {
        let fixture = Fixture::new();
        let mut declaration = four_database_declaration(2);
        declaration["pending_target_actions"] = json!([]);
        let prepared = Prepared::from_test_session(&fixture.copy, declaration).unwrap();
        let plan = Plan::from_verified(&prepared.plan).unwrap();
        let mut io = FixtureIo::new(&plan);
        database_writes(&mut io, &plan.databases);
        let (fault, expected, written) = if after_commit {
            (
                SourceFault::StorageLost {
                    after_writes: 1,
                    reads: Vec::new(),
                },
                "测试：首个数据库提交后源存储失联",
                1,
            )
        } else {
            (
                SourceFault::ObjectProof(plan.objects[0].id.clone()),
                "测试：当前对象原始证明损坏",
                plan.databases.len(),
            )
        };
        io.source_fault = Some(fault);
        let error = run_published_copy(&fixture, &prepared, &plan, Mode::New, &mut io).unwrap_err();
        assert_eq!(error.to_string(), expected);
        if let Some(SourceFault::StorageLost { reads, .. }) = &io.source_fault {
            let (last, previous) = reads.split_last().unwrap();
            assert_eq!(*last, 1);
            assert!(!previous.is_empty() && previous.iter().all(|count| *count == 0));
        }
        assert_eq!(io.writes, io.database_ids[..written]);
        assert_eq!(io.complete_checks, 0);
        let ledger = fixture.copy.join("ledger");
        let saved = inspect(
            &fixture.backend,
            &ledger,
            prepared.record["plan_sha256"].as_str().unwrap(),
            prepared.record["generation_sha256"].as_str().unwrap(),
        )
        .unwrap();
        assert_eq!(saved["status"], "needs_reconciliation");
        assert_eq!(saved["steps"].as_object().unwrap().len(), written);
        for id in &io.writes {
            assert_eq!(io.current[id], io.bases[id]["after"]);
            assert_eq!(
                saved["steps"][id]["phase"],
                if after_commit { "unknown" } else { "confirmed" }
            );
        }
        assert_eq!(completion_count(&ledger), 0);
        assert!(!fixture.copy.join("result.json").try_exists().unwrap());
        let failure = document::read(&fixture.copy.join("failure.json")).unwrap();
        assert_eq!(failure["status"], "needs_reconciliation");
        assert_eq!(failure["automatic_retry"], false);
    }
}

#[test]
fn rejects_unregistered_drift_before_appending_a_reconcile_batch_and_resumes_only_known_before() {
    let fixture = Fixture::new();
    let declaration = declaration(9);
    let plan = Plan::from_verified(&declaration).unwrap();
    let mut io = FixtureIo::new(&plan);
    let ids: Vec<_> = plan.objects.iter().map(|step| step.id.clone()).collect();
    let expected_batches = ids.chunks(4).map(<[String]>::to_vec).collect::<Vec<_>>();
    let database = &plan.databases[0].id;
    io.stop_at = Some(ids[1].clone());
    assert!(
        fixture
            .run(Mode::New, |session, _| {
                run(&plan, session, Mode::New, &mut io).map(|_| ())
            })
            .is_err()
    );
    assert_eq!(io.writes, ids[..2]);
    let batches_before_resume = io.object_batches.len();
    assert!(
        fixture
            .run(Mode::Resume, |session, _| {
                run(&plan, session, Mode::Resume, &mut io).map(|_| ())
            })
            .is_err()
    );
    assert_eq!(io.object_batches.len(), batches_before_resume);
    assert_eq!(io.writes, ids[..2]);

    let drift = io.bases[&ids[2]]["after"].clone();
    let before = io.current.insert(ids[2].clone(), drift).unwrap();
    assert!(
        fixture
            .run(Mode::Reconcile, |session, _| {
                run(&plan, session, Mode::Reconcile, &mut io).map(|_| ())
            })
            .is_err()
    );
    io.current.insert(ids[2].clone(), before);

    let batches_before_reconcile = io.object_batches.len();
    fixture
        .run(Mode::Reconcile, |session, _| {
            assert_eq!(session.steps()?[&ids[1]]["phase"], "unknown");
            let Outcome::Reconciled(receipt) = run(&plan, session, Mode::Reconcile, &mut io)?
            else {
                panic!("显式核对必须返回只读核对结果");
            };
            assert_eq!(receipt["status"], "copy_reconciled");
            assert_eq!(receipt["steps"][&ids[0]], "confirmed");
            assert_eq!(receipt["steps"][&ids[1]], "reconciled_before");
            assert_eq!(receipt["pending_steps"].as_array().unwrap().len(), 8);
            assert_eq!(receipt["remote_writes"], 0);
            Ok(())
        })
        .unwrap();
    assert_eq!(
        &io.object_batches[batches_before_reconcile..],
        expected_batches.as_slice(),
    );
    assert_eq!(io.writes, ids[..2]);

    io.stop_at = None;
    let receipt = fixture
        .run(Mode::Resume, |session, _| {
            let Outcome::Verified {
                unchanged_databases,
            } = run(&plan, session, Mode::Resume, &mut io)?
            else {
                panic!("完整复制必须通过收尾核验");
            };
            assert_eq!(unchanged_databases.len(), 1);
            assert_eq!(unchanged_databases[database], io.current[database]);
            Ok(())
        })
        .unwrap();
    assert_eq!(receipt["status"], "ledger_evidence_complete");
    assert_eq!(io.writes, [ids[..2].to_vec(), ids[1..].to_vec()].concat());
    assert_eq!(io.complete_checks, 1);
    assert_eq!(
        &io.object_batches[io.object_batches.len() - expected_batches.len()..],
        expected_batches.as_slice(),
    );
}

#[test]
fn rejects_resume_without_target_redis_before_observing_or_writing_steps() {
    let fixture = Fixture::new();
    let declaration = declaration(3);
    let plan = Plan::from_verified(&declaration).unwrap();
    let mut io = FixtureIo::new(&plan);
    let first = &plan.objects[0].id;
    let interrupted = &plan.objects[1].id;
    let pending = &plan.objects[2].id;
    io.stop_at = Some(interrupted.clone());
    assert!(
        fixture
            .run(Mode::New, |session, _| {
                run(&plan, session, Mode::New, &mut io).map(|_| ())
            })
            .is_err()
    );

    io.stop_at = None;
    io.resume_target_usable = false;
    fixture
        .run(Mode::Reconcile, |session, _| {
            run(&plan, session, Mode::Reconcile, &mut io).map(|_| ())
        })
        .unwrap();
    let previous_batches = io.object_batches.clone();

    let failure = fixture
        .run(Mode::Resume, |session, _| {
            let before = session.steps()?;
            assert_eq!(before[first]["phase"], "confirmed");
            assert_eq!(before[interrupted]["phase"], "reconciled_before");
            assert!(!before.contains_key(pending));
            let result = run(&plan, session, Mode::Resume, &mut io);
            assert_eq!(session.steps()?, before);
            result.map(|_| ())
        })
        .unwrap_err();
    assert_eq!(failure.to_string(), "目标 Redis 缺少初始化标记");
    assert_eq!(io.object_batches, previous_batches);
    assert_eq!(io.writes.as_slice(), [first.clone(), interrupted.clone()]);
    assert_eq!(io.complete_checks, 0);
}

#[test]
fn existing_target_matching_the_expected_object_is_not_adopted_or_overwritten() {
    let fixture = Fixture::new();
    let declared = declaration(1);
    let plan = Plan::from_verified(&declared).unwrap();
    let mut io = FixtureIo::new(&plan);
    let id = &plan.objects[0].id;
    let existing = io.bases[id]["after"].clone();
    io.current.insert(id.clone(), existing.clone());
    let error = fixture
        .run(Mode::New, |session, _| {
            let result = run(&plan, session, Mode::New, &mut io);
            assert!(session.steps()?.is_empty());
            result.map(|_| ())
        })
        .unwrap_err();
    assert_eq!(
        error.to_string(),
        "当前资源偏离同代次完整初始前像，禁止接管或重放"
    );
    assert_eq!(io.object_batches, [vec![id.clone()]]);
    assert_eq!(io.current[id], existing);
    assert!(io.writes.is_empty());
    assert_eq!(io.complete_checks, 0);
}

#[test]
fn independently_observes_the_complete_no_write_plan_before_closing_as_partial() {
    let fixture = Fixture::new();
    let declaration = declaration(0);
    let plan = Plan::from_verified(&declaration).unwrap();
    let mut io = FixtureIo::new(&plan);
    let receipt = fixture
        .run(Mode::New, |session, _| {
            let Outcome::Verified {
                unchanged_databases,
            } = run(&plan, session, Mode::New, &mut io)?
            else {
                panic!("收尾仍须验全量无写入计划");
            };
            assert_eq!(unchanged_databases.len(), 1);
            Ok(())
        })
        .unwrap();
    assert_eq!(receipt["status"], "partial");
    assert_eq!(io.complete_checks, 1);
    assert!(io.writes.is_empty());
}
