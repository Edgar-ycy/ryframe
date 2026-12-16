//! 原 r4 的双服务事故只登记一次物理后继，保留原服务及两份导出血缘。
use super::dual_terminal;
#[path = "dual_restart/reconcile.rs"]
mod reconciliation;
use crate::{
    Result,
    recovery::{
        clone::native::{
            cache::candidate::dual,
            digest, json as document,
            lifecycle::{
                lock::{ProcessGuard, RunLock, owner_observation},
                stage::failure_type,
                state,
            },
            resources::common,
        },
        fixture_control::services::lifecycle::query,
        monitoring::execution::ProtectedInputs,
    },
};
pub(in crate::recovery) use reconciliation::{reconcile, verify_reconciliation};
use serde_json::{Value, json};
use std::{
    collections::BTreeSet,
    fs,
    path::{Path, PathBuf},
};

const STAGE: &str = "storage-target";
const MODE: &str = "dual-successor";
const SOURCE: &str = "services-fixture-seed-v1p14r4";
const REQUEST: &str = "2bd8a87671b0470bb6ac11475a16f5f3379001a096d506c886f70a1b9b3a0e98";
const PUBLISHED: &str = "d7d31355053e18393334b7d83b106899541f93c0112e80a09ed8214764c292ae";
const ORIGINAL: &str = "aa3d55437e7b6cdcdd64b6cf64148b530ff11e612701f34834c4011d2a38ce6b";

fn locked<T>(dir: &Path, execute: impl FnOnce(&RunLock) -> Result<T>) -> Result<T> {
    let lock = RunLock::claim(dir)?;
    match (execute(&lock), lock.release()) {
        (Ok(v), Ok(())) => Ok(v),
        (Err(a), Ok(())) | (Ok(_), Err(a)) => Err(a),
        (Err(a), Err(b)) => Err(format!("双服务接续失败：{a}；释放锁失败：{b}").into()),
    }
}

struct Inputs<'a> {
    backend: &'a Path,
    run: &'a Path,
    child: PathBuf,
    registration: Value,
    original: Value,
    request: Value,
    next: Value,
    proof: Value,
    files: BTreeSet<PathBuf>,
    rustfs: Value,
}

impl Inputs<'_> {
    fn manifest(&self) -> Result<Value> {
        let service =
            common::read_bound(self.backend, &self.proof["service_manifest"], "服务清单")?;
        Ok(
            json!({"format_version":1,"kind":"candidate-dual-service-successor",
            "scope_id":SOURCE,"service_manifest":self.proof["service_manifest"],"review":service["review"],
            "bootstrap":service["bootstrap"],"terminal":common::binding(&self.child.join("terminal.json"))?,
            "registration":self.registration,"successor_request":self.request}),
        )
    }

    fn prepare(&self) -> Result<Value> {
        let child = &self.child;
        fs::create_dir(child)?;
        common::local_directory(self.backend, child, "双服务后继")?;
        document::write_new(&child.join("terminal.json"), &self.proof)?;
        let descriptor = self.manifest()?;
        document::write_new(&child.join("manifest.json"), &descriptor)?;
        state::initialize(child)?;
        let output = child.join("rustfs");
        fs::create_dir(&output)?;
        document::write_new(&output.join("request.json"), &self.rustfs)?;
        Ok(
            json!({"request":common::binding(&output.join("request.json"))?,
            "service_manifest":descriptor["service_manifest"],"review":descriptor["review"],
            "bootstrap":descriptor["bootstrap"],"terminal":descriptor["terminal"],
            "registration":self.registration,"successor_request":self.request}),
        )
    }

    fn check(&self) -> Result<()> {
        if dual_terminal::originals(self.backend, self.run, &self.original)? != self.files
            || common::read_bound(self.backend, &self.request, "已签后继请求")? != self.next
            || common::read_bound(self.backend, &self.registration, "原候选登记")?["request"]
                != self.original
        {
            return Err("双服务后继的原始输入或成员漂移".into());
        }
        Ok(())
    }

    fn execute(&self, sources: &Value, outer: &dyn Fn() -> Result<()>) -> Result<Value> {
        let dir = &self.child;
        let manifest = state::manifest_binding(dir)?;
        let frozen = ProtectedInputs::open(
            ["manifest.json", "terminal.json", "rustfs/request.json"].map(|name| dir.join(name)),
        )?;
        let result = locked(dir, |inner| {
            let (number, attempt) = state::begin(dir, STAGE, MODE, sources)?;
            let (_, owner) = owner_observation(dir)?.ok_or("双后继子锁缺失")?;
            if number != 1
                || owner_observation(self.run)?.ok_or("原服务锁缺失")?.1["identity"]
                    != owner["identity"]
            {
                return Err("双服务后继不属于同一控制器的唯一阶段".into());
            }
            state::bind_controller(dir, number, &owner, &attempt)?;
            let controller = common::binding(&state::controller_path(dir, number))?;
            let guard = || {
                outer()?;
                inner.verify()?;
                frozen.assert_unchanged()?;
                if state::manifest_binding(dir)? != manifest
                    || common::binding(&state::controller_path(dir, number))? != controller
                    || common::binding(&dir.join("rustfs/request.json"))? != sources["request"]
                    || common::binding(&dir.join("terminal.json"))? != sources["terminal"]
                {
                    return Err("双服务后继控制器或启动输入变化".into());
                }
                Ok(())
            };
            let operation = (|| -> Result<Value> {
                guard()?;
                if self.manifest()? != document::read(&dir.join("manifest.json"))?
                    || self.proof != document::read(&dir.join("terminal.json"))?
                    || self.rustfs != document::read(&dir.join("rustfs/request.json"))?
                    || dual_terminal::observe(self.backend, self.run, &self.original)? != self.proof
                {
                    return Err("启动前双终态或原始请求变化".into());
                }
                let rustfs =
                    query::start_dual_storage(self.backend, self.run, dir, &controller, &guard)?;
                let live = || {
                    guard()?;
                    query::check_dual_storage(self.backend, dir, &rustfs)
                };
                let redis =
                    dual::start(self.backend, self.run, dir, &self.proof, &self.next, &live)?;
                live()?;
                dual::verify(
                    self.backend,
                    self.run,
                    dir,
                    &self.proof,
                    &self.next,
                    &redis,
                    &live,
                )?;
                self.check()?;
                guard()?;
                Ok(
                    json!({"format_version":1,"kind":"candidate-dual-service-started","manifest":manifest,
                    "controller":controller,"rustfs":rustfs,"redis":redis,"remote_writes":0}),
                )
            })();
            match operation {
                Ok(value) => {
                    guard()?;
                    state::finish(dir, number, Some(&value), None)?;
                    let receipt = common::binding(&state::result_path(dir, number))?;
                    let written = common::read_bound(self.backend, &receipt, "双服务签收")?;
                    if written != value {
                        return Err("后继签收内容不一致".into());
                    }
                    query::verify_dual_storage(self.backend, dir, &written["rustfs"])?;
                    dual::verify(
                        self.backend,
                        self.run,
                        dir,
                        &self.proof,
                        &self.next,
                        &written["redis"],
                        &|| {
                            guard()?;
                            query::check_dual_storage(self.backend, dir, &written["rustfs"])
                        },
                    )?;
                    self.check()?;
                    guard()?;
                    Ok(
                        json!({"status":"candidate_dual_services_restarted","receipt":receipt,"remote_writes":0}),
                    )
                }
                Err(error) => {
                    let class = failure_type(error.as_ref());
                    let record = (|| -> Result<()> {
                        outer()?;
                        inner.verify()?;
                        state::record_failure(dir, number, STAGE, MODE, &class)?;
                        state::finish(dir, number, None, Some(&class))?;
                        Ok(())
                    })();
                    match record {
                        Ok(()) => Err(error),
                        Err(save) => Err(format!("{error}；后继失败收据未封口：{save}").into()),
                    }
                }
            }
        });
        frozen.finish(result)
    }
}

fn require_authority(
    registration: &Value,
    published: &Value,
    request: &Value,
    proof: &Value,
    expected: &str,
) -> Result<()> {
    if registration["sha256"] != ORIGINAL
        || request["sha256"] != REQUEST
        || *published
            != json!({"format_version":1,"kind":"fresh-successor-request-published","remote_writes":0,"request":request})
        || proof["kind"] != "candidate-dual-service-terminal"
        || proof["restart_authorized"] != false
        || proof["remote_writes"] != 0
        || proof["rustfs"]["members"] != 143
        || digest::plan_hash(proof)? != expected
    {
        return Err("原事故、初始化或已签候选请求与只读审阅不一致".into());
    }
    Ok(())
}

pub(in crate::recovery) fn restart(
    backend: &Path,
    run: &Path,
    file: &Path,
    next_file: &Path,
    expected: &str,
) -> Result<Value> {
    let actual = common::common_file(backend, file, "原初始化登记")?;
    let registered = document::read(&actual)?;
    let stored = Path::new(document::text(
        &registered["storage_run"]["path"],
        "原服务账本",
    )?);
    if stored != run {
        return Err("原初始化与所选服务账本目录不一致".into());
    }
    let run = stored;
    common::local_directory(backend, run, "原服务账本")?;
    let child = run.join("candidate-source-export/dual-successor");
    if child.try_exists()? {
        return Err("双后继已有输出或未决意图，禁止再次启动".into());
    }
    let process = ProcessGuard::acquire_existing(run)?;
    let registration = dual_terminal::registration_binding(backend, run, file)?;
    let original = common::read_bound(backend, &registration, "原初始化登记")?["request"].clone();
    let request = common::binding(&common::common_file(backend, next_file, "已签后继请求")?)?;
    let next = common::read_bound(backend, &request, "后继请求")?;
    let publication = next_file
        .parent()
        .ok_or("缺少后继请求目录")?
        .join("published.json");
    let files = dual_terminal::originals(backend, run, &original)?;
    let first = run.join("candidate-source-export/rustfs-successor/rustfs/request.json");
    let held = ProtectedInputs::open(files.iter().cloned().chain([
        file.to_owned(),
        next_file.to_owned(),
        publication.clone(),
    ]))?;
    let result = (|| {
        if common::binding(&publication)?["sha256"] != PUBLISHED
            || dual_terminal::registration_binding(backend, run, file)? != registration
        {
            return Err("后继签收或原候选绑定变化".into());
        }
        locked(run, |outer| {
            let guard = || {
                process.check()?;
                outer.verify()?;
                held.assert_unchanged()
            };
            guard()?;
            let proof = dual_terminal::observe(backend, run, &original)?;
            require_authority(
                &registration,
                &document::read(&publication)?,
                &request,
                &proof,
                expected,
            )?;
            let inputs = Inputs {
                backend,
                run,
                child,
                registration,
                original,
                request,
                next,
                proof,
                files,
                rustfs: document::read(&first)?,
            };
            inputs.check()?;
            guard()?;
            dual::preflight(backend, run, &inputs.child, &inputs.proof, &inputs.next)?;
            guard()?;
            let sources = inputs.prepare()?;
            let operation = inputs.execute(&sources, &guard);
            let end = guard().and_then(|_| inputs.check());
            match (operation, end) {
                (Ok(v), Ok(())) => {
                    let sealed = json!({"format_version":1,"kind":"candidate-dual-verified",
                        "terminal_sha256":expected,"receipt":v["receipt"],"remote_writes":0});
                    let path = inputs.child.join("verified.json");
                    guard()?;
                    document::write_new(&path, &sealed)?;
                    if document::read(&path)? != sealed {
                        return Err("后继签收复读不一致".into());
                    }
                    guard()?;
                    Ok(v)
                }
                (Err(a), Ok(())) | (Ok(_), Err(a)) => Err(a),
                (Err(a), Err(b)) => Err(format!("{a}；终检失败：{b}").into()),
            }
        })
    })();
    held.finish(result)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn dual_successor_requires_the_verified_termination_and_exact_signed_request() {
        let registration = json!({"sha256":ORIGINAL});
        let request = json!({"sha256":REQUEST});
        let published = json!({"format_version":1,"kind":"fresh-successor-request-published","remote_writes":0,"request":request});
        let proof = json!({"kind":"candidate-dual-service-terminal","remote_writes":0,"restart_authorized":false,"rustfs":{"members":143}});
        let expected = digest::plan_hash(&proof).unwrap();
        let check = |a, b, c, d| require_authority(a, b, c, d, &expected);
        check(&registration, &published, &request, &proof).unwrap();
        assert!(check(&Value::Null, &published, &request, &proof).is_err());
        assert!(check(&registration, &Value::Null, &request, &proof).is_err());
        assert!(check(&registration, &published, &Value::Null, &proof).is_err());
        let mut other = proof.clone();
        other["original_request"] = json!({"sha256":"different"});
        assert!(check(&registration, &published, &request, &other).is_err());
        assert!(require_authority(&registration, &published, &request, &proof, "").is_err());
    }
}
