//! 单线程恢复窗口的可选计时。仅输出固定阶段及数字，不读取业务参数或执行结果。
#[path = "timing/projection.rs"]
pub(in crate::recovery) mod projection;
use std::{
    cell::RefCell,
    collections::BTreeMap,
    io::{self, Write},
    time::{Duration, Instant},
};

use serde::Serialize;

#[derive(Clone, Copy, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Phase {
    Initialization,
    Inventory,
    Export,
    Identity,
    Lock,
    Port,
    Storage,
    StatusClose,
    SourceCapture,
    BuildEnvironment,
    #[cfg(windows)]
    ArmFull,
    #[cfg(windows)]
    ArmBind,
    #[cfg(windows)]
    ArmHeld,
    #[cfg(windows)]
    ArmTerminal,
}

#[derive(Default, Serialize)]
struct Stats {
    calls: u64,
    inclusive_ns: u128,
    exclusive_ns: u128,
    inclusive_max_ns: u128,
    exclusive_max_ns: u128,
    inclusive_avg_ns: u128,
    exclusive_avg_ns: u128,
}

impl Stats {
    fn record(&mut self, elapsed: Duration, exclusive: Duration) {
        let elapsed = elapsed.as_nanos();
        let exclusive = exclusive.as_nanos();
        self.calls = self.calls.saturating_add(1);
        self.inclusive_ns = self.inclusive_ns.saturating_add(elapsed);
        self.exclusive_ns = self.exclusive_ns.saturating_add(exclusive);
        self.inclusive_max_ns = self.inclusive_max_ns.max(elapsed);
        self.exclusive_max_ns = self.exclusive_max_ns.max(exclusive);
    }

    fn summarize(&mut self) {
        if let Some(calls) = std::num::NonZeroU128::new(u128::from(self.calls)) {
            self.inclusive_avg_ns = self.inclusive_ns / calls;
            self.exclusive_avg_ns = self.exclusive_ns / calls;
        }
    }
}

struct Window {
    started: Instant,
    accounted: Duration,
    phases: BTreeMap<Phase, Stats>,
}

impl Window {
    fn new() -> Self {
        let phases = [
            Phase::Initialization,
            Phase::Inventory,
            Phase::Export,
            Phase::Identity,
            Phase::Lock,
            Phase::Port,
            Phase::Storage,
            Phase::StatusClose,
            Phase::SourceCapture,
            Phase::BuildEnvironment,
        ]
        .into_iter()
        .map(|phase| (phase, Stats::default()))
        .collect();
        Self {
            started: Instant::now(),
            accounted: Duration::ZERO,
            phases,
        }
    }
}

#[derive(Default)]
struct State {
    entered: bool,
    active: Option<Window>,
}

thread_local! {
    static STATE: RefCell<State> = const { RefCell::new(State { entered: false, active: None }) };
}

struct Scope(State);

impl Drop for Scope {
    fn drop(&mut self) {
        STATE.replace(std::mem::take(&mut self.0));
    }
}

pub(crate) fn with_report<T>(enabled: bool, task: impl FnOnce() -> T) -> T {
    run(enabled, task, |line| io::stderr().lock().write_all(line))
}

fn run<T>(
    enabled: bool,
    task: impl FnOnce() -> T,
    write: impl FnOnce(&[u8]) -> io::Result<()>,
) -> T {
    // 重入时暂停外层采集，内层不发布第二份报告，退出后恢复原作用域。
    let scope = Scope(STATE.with_borrow_mut(|state| {
        let active = (enabled && !state.entered).then(Window::new);
        std::mem::replace(
            state,
            State {
                entered: true,
                active,
            },
        )
    }));
    let result = task();
    let window = STATE.with_borrow_mut(|state| state.active.take());
    drop(scope);
    if let Some(mut window) = window {
        #[derive(Serialize)]
        struct Report {
            kind: &'static str,
            wall_ns: u128,
            phases: BTreeMap<Phase, Stats>,
        }
        let wall_ns = window.started.elapsed().as_nanos();
        for stats in window.phases.values_mut() {
            stats.summarize();
        }
        let report = Report {
            kind: "ryframe_recovery_timing",
            wall_ns,
            phases: window.phases,
        };
        if let Ok(mut line) = serde_json::to_vec(&report) {
            line.push(b'\n');
            let _ = write(&line);
        }
    }
    result
}

struct Span {
    phase: Phase,
    started: Instant,
    prior: Duration,
}

impl Drop for Span {
    fn drop(&mut self) {
        let elapsed = self.started.elapsed();
        STATE.with_borrow_mut(|state| {
            if let Some(window) = &mut state.active {
                // 同线程子调用已按独占时间累计，任意嵌套深度均只扣一次。
                let nested = window.accounted.saturating_sub(self.prior);
                let exclusive = elapsed.saturating_sub(nested);
                window.accounted = window.accounted.saturating_add(exclusive);
                window
                    .phases
                    .entry(self.phase)
                    .or_default()
                    .record(elapsed, exclusive);
            }
        });
    }
}

pub(crate) fn measure<T>(phase: Phase, task: impl FnOnce() -> T) -> T {
    let _span = STATE.with_borrow(|state| {
        state.active.as_ref().map(|window| Span {
            phase,
            started: Instant::now(),
            prior: window.accounted,
        })
    });
    task()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    #[test]
    fn phase_maxima_and_means_use_individual_calls_and_distinct_time_bases() {
        let mut stats = Stats::default();
        stats.record(Duration::from_nanos(13), Duration::from_nanos(2));
        stats.record(Duration::from_nanos(8), Duration::from_nanos(7));
        stats.summarize();
        assert_eq!(
            (stats.calls, stats.inclusive_ns, stats.exclusive_ns),
            (2, 21, 9)
        );
        assert_eq!((stats.inclusive_max_ns, stats.exclusive_max_ns), (13, 7));
        assert_eq!((stats.inclusive_avg_ns, stats.exclusive_avg_ns), (10, 4));
    }

    #[test]
    fn disabled_and_failed_output_preserve_the_original_result() {
        assert_eq!(run(false, || measure(Phase::Port, || 7), |_| panic!()), 7);
        let result = run(
            true,
            || measure(Phase::Port, || Err::<(), _>("private")),
            |line| {
                assert!(!std::str::from_utf8(line).unwrap().contains("private"));
                Err(io::ErrorKind::BrokenPipe.into())
            },
        );
        assert_eq!(result, Err("private"));
        STATE.with_borrow(|state| assert!(!state.entered && state.active.is_none()));
    }

    #[test]
    fn nested_phases_are_deducted_once_and_reentry_is_isolated() {
        let mut output = Vec::new();
        let value = run(
            true,
            || {
                measure(Phase::Inventory, || {
                    measure(Phase::Storage, || measure(Phase::Port, || ()));
                    run(true, || measure(Phase::Export, || ()), |_| panic!());
                    measure(Phase::StatusClose, || {
                        measure(Phase::BuildEnvironment, || ());
                        measure(Phase::SourceCapture, || ());
                        measure(Phase::SourceCapture, || ());
                    });
                    measure(Phase::Port, || 7)
                })
            },
            |line| output.write_all(line),
        );
        assert_eq!(value, 7);
        assert_eq!(output.iter().filter(|&&byte| byte == b'\n').count(), 1);
        let report: Value = serde_json::from_slice(&output).unwrap();
        let phases = &report["phases"];
        assert_eq!(phases["inventory"]["calls"], 1);
        assert_eq!(phases["storage"]["calls"], 1);
        assert_eq!(phases["port"]["calls"], 2);
        assert_eq!(phases["export"]["calls"], 0);
        for metric in ["inclusive", "exclusive"] {
            let avg = format!("{metric}_avg_ns");
            let max = format!("{metric}_max_ns");
            let total = format!("{metric}_ns");
            assert_eq!(phases["export"][&avg], 0);
            assert_eq!(phases["export"][&max], 0);
            assert_eq!(
                phases["port"][&avg],
                phases["port"][&total].as_u64().unwrap() / 2
            );
            assert_eq!(phases["inventory"][&max], phases["inventory"][&total]);
        }
        assert_eq!(phases["status_close"]["calls"], 1);
        assert_eq!(phases["source_capture"]["calls"], 2);
        assert_eq!(phases["build_environment"]["calls"], 1);
        assert_eq!(
            phases["status_close"]["inclusive_ns"],
            phases["status_close"]["exclusive_ns"].as_u64().unwrap()
                + phases["source_capture"]["inclusive_ns"].as_u64().unwrap()
                + phases["build_environment"]["inclusive_ns"]
                    .as_u64()
                    .unwrap()
        );
        let exclusive: u64 = phases
            .as_object()
            .unwrap()
            .values()
            .map(|phase| phase["exclusive_ns"].as_u64().unwrap())
            .sum();
        assert_eq!(phases["inventory"]["inclusive_ns"], exclusive);
        assert!(report["wall_ns"].as_u64().unwrap() >= exclusive);
    }

    #[test]
    fn unwinding_restores_the_thread_scope() {
        let panic = std::panic::catch_unwind(|| {
            with_report(true, || measure(Phase::Lock, || panic!("test")));
        });
        assert!(panic.is_err());
        STATE.with_borrow(|state| assert!(!state.entered && state.active.is_none()));
    }
}
