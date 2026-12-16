use super::*;
use std::{collections::VecDeque, fs, path::PathBuf};
#[path = "../../../../../../src/recovery/fixture_control/services/lifecycle/tests/context.rs"]
mod context_tests;
#[path = "../../../../../../src/recovery/fixture_control/services/lifecycle/tests/observation.rs"]
mod observation_tests;
#[path = "../../../../../../src/recovery/fixture_control/services/lifecycle/tests/recovery.rs"]
mod recovery;
#[path = "../../../../../../src/recovery/fixture_control/services/lifecycle/tests/registration.rs"]
mod registration_tests;
#[path = "../../../../../../src/recovery/fixture_control/services/lifecycle/tests/restart.rs"]
mod restart_tests;
#[path = "../../../../../../src/recovery/fixture_control/services/lifecycle/tests/status.rs"]
mod status_tests;
#[path = "../../../../../../src/recovery/fixture_control/services/lifecycle/tests/support.rs"]
mod support;
#[path = "../../../../../../src/recovery/fixture_control/services/lifecycle/tests/wait.rs"]
mod wait;
use support::*;
#[path = "close_recovery.rs"]
mod close_recovery;
#[path = "native_writes.rs"]
mod native_writes;
#[path = "partial_close.rs"]
mod partial_close;

#[test]
fn write_and_owner_policy_reject_before_context_or_service_access() {
    for operation in ["close", "recover", "reconcile", "restart"] {
        let mut runtime = FakeRuntime::new();
        let fixture = &runtime.fixture;
        let (backend, review, bootstrap) = (
            fixture.backend.clone(),
            fixture.review.clone(),
            fixture.bootstrap.clone(),
        );
        assert!(
            execute_with(
                &mut runtime,
                &backend,
                operation,
                &review,
                &bootstrap,
                None,
                false
            )
            .is_err()
        );
        assert!(runtime.events.is_empty());
    }
}

#[test]
fn close_stops_redis_before_tree_and_appends_only_one_successful_generation() {
    let mut runtime = FakeRuntime::new();
    let prefix = state::attempts(&runtime.fixture.state()).unwrap().to_vec();
    let value = runtime.execute("close", None).unwrap();
    assert_eq!(value["status"], "services_closed");
    assert!(runtime.event_position("cache-stop") < runtime.event_position("tree-stop"));
    assert_eq!(
        &state::attempts(&runtime.fixture.state()).unwrap()[..3],
        &prefix
    );
    assert_eq!(runtime.fixture.history()["closed"], true);
    assert!(!runtime.fixture.run.join("run.lock").exists());
    let before = fs::read(runtime.fixture.run.join("state.json")).unwrap();
    let value = runtime.execute("close", None).unwrap();
    assert_eq!(value["status"], "services_already_closed");
    assert_eq!(
        fs::read(runtime.fixture.run.join("state.json")).unwrap(),
        before
    );
}

#[test]
fn unknown_redis_stop_is_not_replayed_and_never_stops_the_tree() {
    let mut runtime = FakeRuntime::new();
    runtime.fail = Some("cache-stop".into());
    assert!(runtime.execute("close", None).is_err());
    assert!(!runtime.events.iter().any(|event| event == "tree-stop"));
    assert_eq!(runtime.fixture.state()["attempts"][3]["status"], "failed");
    let count = runtime
        .events
        .iter()
        .filter(|event| *event == "cache-stop")
        .count();
    assert!(runtime.execute("close", None).is_err());
    assert_eq!(
        runtime
            .events
            .iter()
            .filter(|event| *event == "cache-stop")
            .count(),
        count
    );
}

#[test]
fn close_refuses_unknown_recovery_and_controller_pid_reuse_before_writes() {
    let mut runtime = FakeRuntime::new();
    fs::write(
        runtime.fixture.run.join("recovery-orphan.intent.json"),
        b"{}",
    )
    .unwrap();
    let before = runtime.fixture.state();
    assert!(runtime.execute("close", None).is_err());
    assert_eq!(runtime.fixture.state(), before);
    assert!(!runtime.events.iter().any(|event| event == "cache-stop"));
    fs::remove_file(runtime.fixture.run.join("recovery-orphan.intent.json")).unwrap();
    runtime.controller = json!({"owner":{},"process_matches":false,"process_missing":false});
    assert!(runtime.execute("close", None).is_err());
    assert_eq!(runtime.fixture.state(), before);
}

#[test]
fn input_drift_during_redis_stop_blocks_tree_and_retains_failed_attempt() {
    let mut runtime = FakeRuntime::new();
    runtime.drift_on_stop = true;
    assert!(runtime.execute("close", None).is_err());
    assert!(!runtime.events.iter().any(|event| event == "tree-stop"));
    assert_eq!(runtime.fixture.state()["attempts"][3]["status"], "failed");
}

#[test]
fn close_rejects_external_termination_without_inventing_normal_shutdown() {
    let mut runtime = FakeRuntime::new();
    runtime.external();
    let before = runtime.fixture.state();
    assert!(runtime.execute("close", None).is_err());
    assert_eq!(runtime.fixture.state(), before);
    assert!(
        !runtime
            .events
            .iter()
            .any(|event| event == "tree-stop" || event == "cache-stop")
    );
}

struct FailedPublication {
    inner: FakeRuntime,
    output: PathBuf,
    started: Option<(Value, Value)>,
    lose_stop_ack: bool,
}

impl Runtime for FailedPublication {
    fn now(&self) -> Duration {
        self.inner.now()
    }

    fn pause(&mut self, delay: Duration) {
        self.inner.pause(delay);
    }

    fn call(&mut self, operation: &str, args: Value) -> Result<Value> {
        match operation {
            "cache-start" => {
                let runtime = self.inner.call(operation, args.clone())?;
                self.started = Some((args, runtime.clone()));
                Ok(runtime)
            }
            "observe" if self.output.join("restart.json").is_file() => {
                Err(model::error("模拟发布前服务观察失败"))
            }
            "cache-stop" => {
                let (start, runtime) = self.started.as_ref().unwrap();
                let backend = &self.inner.fixture.backend;
                primitive::validate(backend, operation, &args)?;
                for key in ["context", "running", "private", "request"] {
                    assert_eq!(args[key], start[key]);
                }
                assert_eq!(&args["runtime"], runtime);
                assert_ne!(args["runtime"], self.inner.fixture.services["runtime"]);
                assert_eq!(
                    args["output"],
                    json!(self.output.join("failed-start-cleanup"))
                );
                let context = &args["context"];
                context::guarded(backend, context, Some(&args["running"]))?;
                let stale = &context["sources"]["state_before"];
                assert!(context::guarded(backend, context, Some(stale)).is_err());
                let result = self.inner.call(operation, args)?;
                if self.lose_stop_ack {
                    return Err(model::error("模拟 Redis 停止回执失响"));
                }
                Ok(result)
            }
            _ => self.inner.call(operation, args),
        }
    }
}

#[test]
fn restart_publication_failure_guards_new_generation_cleanup_and_never_replays_stop() {
    for lose_stop_ack in [false, true] {
        let mut inner = FakeRuntime::new();
        inner.execute("close", None).unwrap();
        inner.events.clear();
        let fixture = &inner.fixture;
        let backend = fixture.backend.clone();
        let review = fixture.review.clone();
        let bootstrap = fixture.bootstrap.clone();
        let owner = inner.owner();
        let mut runtime = FailedPublication {
            output: fixture.run.join("lifecycle-0005"),
            inner,
            started: None,
            lose_stop_ack,
        };
        let error = execute_with(
            &mut runtime,
            &backend,
            "restart",
            &review,
            &bootstrap,
            Some(&owner),
            true,
        )
        .unwrap_err();
        if lose_stop_ack {
            assert_eq!(model::category(error.as_ref()), "RestartCleanupUnknown");
        } else {
            assert_eq!(
                model::reason(error.as_ref()),
                Some("模拟发布前服务观察失败")
            );
        }
        let receipt = read(&runtime.output.join("failed-start-cleanup/stopped.json")).unwrap();
        let generation = read(&runtime.output.join("restart.json")).unwrap();
        assert_eq!(receipt["runtime"], generation["redis"]["runtime"]);
        let inner = &mut runtime.inner;
        assert!(!inner.new_running);
        assert!(inner.event_position("cache-stop") < inner.event_position("tree-stop"));
        let ledger = inner.fixture.state();
        assert_eq!(ledger["attempts"][4]["status"], "failed");
        assert!(inner.execute("restart", Some(inner.owner())).is_err());
        assert_eq!(inner.fixture.state(), ledger);
        for op in ["storage-start", "cache-start", "cache-stop", "tree-stop"] {
            assert_eq!(inner.events.iter().filter(|event| *event == op).count(), 1);
        }
    }
}
