//! 同一存储锁内，采集和写入各自持有独立的首次对照及累计计时。
use crate::Result;
use std::{
    cell::Cell,
    time::{Duration, Instant},
};

pub(in super::super) struct Checkpoints {
    stage: &'static str,
    compared: Cell<bool>,
    calls: Cell<u64>,
    elapsed: Cell<Duration>,
}

impl Checkpoints {
    pub(in super::super) fn new(stage: &'static str) -> Self {
        Self {
            stage,
            compared: Cell::new(false),
            calls: Cell::new(0),
            elapsed: Cell::new(Duration::ZERO),
        }
    }

    pub(in super::super) fn check<T: PartialEq>(
        &self,
        original: impl FnOnce() -> Result<T>,
        protected: impl FnOnce() -> Result<T>,
    ) -> Result<T> {
        let reference = if self.compared.get() {
            None
        } else {
            let start = Instant::now();
            let result = original();
            let elapsed = start.elapsed();
            if result.is_err() {
                eprintln!(
                    "{} full_ms={} full_failed=true",
                    self.stage,
                    elapsed.as_millis()
                );
            }
            Some((result?, elapsed))
        };
        let start = Instant::now();
        let result = protected();
        let elapsed = start.elapsed();
        self.calls.set(self.calls.get() + 1);
        self.elapsed.set(self.elapsed.get() + elapsed);
        if let Some((expected, full)) = reference {
            eprintln!(
                "{} full_ms={} held_ms={}",
                self.stage,
                full.as_millis(),
                elapsed.as_millis()
            );
            let observed = result?;
            if expected != observed {
                return Err(format!("{} 首次持有证明与完整检查结果不同", self.stage).into());
            }
            self.compared.set(true);
            return Ok(observed);
        }
        result
    }
}

impl Drop for Checkpoints {
    fn drop(&mut self) {
        if self.calls.get() != 0 {
            eprintln!(
                "{} held_calls={} held_total_ms={} equivalent={}",
                self.stage,
                self.calls.get(),
                self.elapsed.get().as_millis(),
                self.compared.get()
            );
        }
    }
}

#[cfg(test)]
#[path = "../../../../../../tests/unit/recovery/source/evidence/reference_workflow/restore/checkpoints.rs"]
mod tests;
