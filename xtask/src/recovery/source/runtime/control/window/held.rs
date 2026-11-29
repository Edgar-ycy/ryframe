//! STOP 仅在完整像采集区间持有原源码和构建，保留实时角色和存储观察。
use std::path::Path;

use serde_json::Value;

use super::{Window, common, document, images, running};
use crate::{
    Result,
    recovery::{
        clone::native::{
            export::transport::Transport, seed::source_registration::copied,
            target_verify::authority::require_closed,
        },
        source::evidence::running::builds::held::HeldBuilds,
    },
};

pub(super) fn capture<T: Transport + Sync>(
    window: &Window<'_, '_, T>,
    start: &Value,
    phase: &str,
) -> Result<(Value, Value)> {
    let backend = window.frame.backend;
    let request = &window.facts["request"];
    let opened = (|| {
        window.checkpoint()?;
        let build = common::read_bound(backend, &request["backend_build"], "来源原产品构建")?;
        HeldBuilds::open(backend, request, &build)
    })();
    let held = match opened {
        Ok(held) => held,
        Err(error) => return combine(Err(error), window.checkpoint()),
    };
    let plan = match copied::hold_completed_plan(
        backend,
        window.frame.run,
        &window.facts["source"]["manifest"],
    ) {
        Ok(plan) => plan,
        Err(error) => {
            let result = combine(Err(error), held.finish(backend, request));
            return combine(result, window.checkpoint());
        }
    };
    let images = images::window::Window::default();
    let live = phase == "stop-before";
    let checkpoint = |check_frame: &dyn Fn() -> Result<()>| {
        window.checkpoint_with(check_frame, || {
            images.load(|| {
                running::load_held(
                    backend,
                    start,
                    running::HeldLoad::Historical { live, plan: &plan },
                    &held,
                )
            })
        })?;
        if !live {
            let api = document::text(&window.facts["selected"]["api_url"], "源 API 地址")?;
            let worker = document::text(
                &window.facts["runtime"]["worker_ready_url"],
                "源 Worker 地址",
            )?;
            combine(require_closed(api), require_closed(worker))?;
        }
        Ok(())
    };
    let full_frame = || window.frame.checkpoint();
    let result = checkpoint(&full_frame).and_then(|()| {
        let output = window.output()?.join(phase);
        let execution = Path::new(document::text(&request["execution_backend"], "来源执行根")?);
        let scope = window.frame.scope.hold_for_capture(execution)?;
        let held_checkpoint = || {
            checkpoint(&|| {
                window
                    .frame
                    .checkpoint_with_held_scope(&scope, held.inputs())
            })
        };
        let captured = window.capture_with(&output, &scope, &held_checkpoint);
        let result = combine(captured, scope.assert_unchanged_full());
        drop(scope);
        result
    });
    let result = combine(result, held.finish(backend, request));
    let result = combine(result, window.checkpoint());
    let result = combine(result, images.finish());
    let result = combine(result, plan.check_end());
    combine(result, checkpoint(&full_frame))
}

fn combine<T>(result: Result<T>, checked: Result<()>) -> Result<T> {
    match (result, checked) {
        (Ok(value), Ok(())) => Ok(value),
        (Err(error), Ok(())) | (Ok(_), Err(error)) => Err(error),
        (Err(error), Err(checked)) => Err(format!(
            "源 STOP 采集失败：{error}；保护窗口复核也失败：{checked}；保留现场，禁止重放"
        )
        .into()),
    }
}
