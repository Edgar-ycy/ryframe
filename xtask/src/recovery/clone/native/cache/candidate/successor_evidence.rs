//! 严格区分原历史身份与独立候选实际连接代次。
use super::*;
use crate::recovery::clone::native::{
    cache::{host_control, windows},
    digest,
};

impl Proof<'_> {
    fn marker_receipts(&self, runtime: &Value) -> Result<Value> {
        let ready = self.load("ready.json")?;
        let result = self.load("result.json")?;
        let intent = self.load("intent.json")?;
        let confirmed = json!({"process":runtime["process"],"run_id":runtime["redis"]["run_id"],
            "markers_sha256":digest::plan_hash(&self.markers)?,"classification":"preserved",
            "image":self.initialized["redis"]});
        if self.intent(runtime, &ready["before"], &ready["source_empty"])? != ready
            || intent
                != json!({"ready":self.bind("ready.json")?,"operation":"restore-candidate-only","automatic_retry":false})
            || !matches!(
                result["operation"].as_str(),
                Some("restore-markers" | "reconcile")
            )
            || result
                != json!({"format_version":1,"kind":"candidate-cache-restored",
                "intent":self.bind("intent.json")?,"after":confirmed,"operation":result["operation"],"source_resume_allowed":false})
        {
            return Err(rejected("缓存后继的前后像或原意图不一致"));
        }
        Ok(
            json!({"redis":runtime["redis"],"request":ready["request"],"runtime":ready["runtime"],
            "restart_result":self.bind("result.json")?}),
        )
    }

    fn evidence(&self, live: bool) -> Result<Value> {
        let runtime = self.current()?;
        let receipts = self.marker_receipts(&runtime)?;
        if windows::predecessor_request(
            self.backend,
            &self.root.join("redis/runtime.json"),
            &runtime,
        )? != self.request
        {
            return Err(rejected("缓存后继原进程收据不一致"));
        }
        if live {
            host_control::observe(self.backend, &self.request, &runtime)?;
            self.require_source_empty(&runtime)?;
        }
        Ok(receipts)
    }
}

/// 终态专用。保留原标记签收，禁止将失败代次当作运行中的缓存。
pub(in crate::recovery) fn terminal_history(
    backend: &Path,
    run: &Path,
    original: &Value,
) -> Result<Value> {
    let proof = load(backend, run)?.ok_or("缺少已使用的独立缓存后继")?;
    if proof.target != *original {
        return Err(rejected("事故缓存与候选请求不一致"));
    }
    let held = proof.hold(run, "terminal-history")?;
    let observed = (|| {
        let runtime = proof.current()?;
        let receipts = proof.marker_receipts(&runtime)?;
        let terminal = host_control::accepted_failure(backend, &proof.request, &runtime, true)?;
        if terminal["kind"] != "windows-redis-accepted-failure"
            || terminal["runtime"] != receipts["runtime"]
            || terminal["windows_closed"]["process"] != runtime["process"]
            || terminal["windows_closed"]["supervisor"] != runtime["supervisor"]
        {
            return Err(rejected("缓存失败收据缺少原后继与完整 Job 退出绑定"));
        }
        Ok(json!({"receipts":receipts,"terminal":terminal}))
    })();
    match (observed, held.check()) {
        (Ok(value), Ok(())) => Ok(value),
        (Err(error), Ok(())) | (Ok(_), Err(error)) => Err(error),
        (Err(error), Err(check)) => {
            Err(format!("{error}；缓存事故证据复核同时失败：{check}").into())
        }
    }
}

fn load<'a>(backend: &'a Path, run: &Path) -> Result<Option<Proof<'a>>> {
    let root = directory(run);
    match std::fs::symlink_metadata(&root) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.into()),
        Ok(_) => common::local_directory(backend, &root, "候选缓存后继")?,
    };
    let start = document::read(&common::common_file(
        backend,
        &root.join("start.json"),
        "后继启动意图",
    )?)?;
    Ok(Some(Proof::read(backend, run, &start["observation"])?))
}

pub(in crate::recovery) fn select(
    backend: &Path,
    run: &Path,
    request: &Value,
    live: bool,
) -> Result<Option<Value>> {
    let Some(proof) = load(backend, run)? else {
        return Ok(None);
    };
    if proof.target != *request {
        return Err(rejected("候选缓存后继不能跨请求或来源使用"));
    }
    proof.evidence(live).map(Some)
}

pub(in crate::recovery) fn for_restore(
    backend: &Path,
    run: &Path,
    snapshot: &Value,
    lineage: &Value,
) -> Result<Option<Value>> {
    let Some(proof) = load(backend, run)? else {
        return Ok(None);
    };
    let relation = common::read_bound(
        backend,
        &proof.target["candidate_relationship"],
        "缓存后继候选关系",
    )?;
    let export = common::read_bound(
        backend,
        &relation["source_export"]["result"],
        "缓存后继原导出",
    )?;
    if proof.observation["rustfs"] != *lineage
        || common::read_bound(backend, &export["intent"], "原接续意图")?["snapshot"] != *snapshot
    {
        return Err(rejected("缓存后继不属于原停止代次和导出"));
    }
    proof.evidence(true).map(Some)
}
