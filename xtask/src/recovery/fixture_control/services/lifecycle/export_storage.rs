//! 只启动原数据目录中的 RustFS。Redis 保留原进程，不执行初始化。
use super::*;
use crate::recovery::{clone::native::resources::common, fixture_control::services::storage};

pub(in crate::recovery) fn start_export_storage(
    backend: &Path,
    seed: &Path,
    run: &Path,
    snapshot: &Value,
    incident: &Value,
    controller: &Value,
    guard: &dyn Fn() -> Result<()>,
) -> Result<Value> {
    let mut runtime = readonly::NativeRuntime::new(backend);
    let manifest = state::manifest_binding(run)?;
    let output = run.join("rustfs");
    let request = read(&output.join("request.json"))?;
    let original = &incident["observation"];
    let review = common::read_bound(backend, &original["review"], "原卷事件审阅")?;
    let service = common::read_bound(backend, &snapshot["seed_manifest"], "原服务清单")?;
    let context = context::load(
        &mut runtime,
        backend,
        Path::new(text(&service["review"], "path")?),
        Path::new(text(&service["bootstrap"], "path")?),
    )?;
    let context = Context::load(backend, context)?;
    check(context.run == seed, "原环境未指向原服务目录")?;
    let observe = |runtime: &mut dyn Runtime| -> Result<Value> {
        guard()?;
        context.guard(None)?;
        let retained = projection::export_incident::retained(
            runtime,
            backend,
            seed,
            snapshot,
            &review["events"],
            &original["services"],
        )?;
        check(retained["request"] == request, "原首代 RustFS 请求发生改变")?;
        Ok(retained["redis"].clone())
    };
    let redis = observe(&mut runtime)?;
    observation::closed(&request)?;
    let storage = storage::start(
        storage::Start {
            backend,
            request: &request,
            private: &context.value["private"],
            output: &output,
            manifest: &manifest,
            controller,
            number: 1,
        },
        || {
            guard()?;
            context.guard(None)
        },
    )?;
    check(
        observe(&mut runtime)? == redis,
        "启动前后原 Redis 观察不一致",
    )?;
    verify_live(backend, &request, &storage)?;
    Ok(
        json!({"kind":"candidate-export-rustfs-started","storage":storage,"redis":redis,
        "ready":binding(&output.join("ready.json"))?,"manifest":manifest,"controller":controller}),
    )
}

fn verify_live(backend: &Path, request: &Value, storage: &Value) -> Result<()> {
    let tree = common::read_bound(backend, &storage["tree"], "后继监督树")?;
    verify_running(backend, request, storage, &tree)
}

pub(super) fn verify_running(
    backend: &Path,
    request: &Value,
    storage: &Value,
    tree: &Value,
) -> Result<()> {
    let mut runtime = readonly::NativeRuntime::new(backend);
    let identities = observation::identities(&mut runtime, tree)?;
    observation::no_close_receipts(tree)?;
    check(
        ["supervisor", "monitor", "process"]
            .iter()
            .all(|role| identities[*role] == "running")
            && tree["process"] == storage["identity"]
            && storage["sha256"] == request["executable"]["sha256"]
            && runtime.call(
                "storage-running",
                json!({"identity":tree["process"],"request":request}),
            )? == true,
        "后继树、精确进程或双端口监听不一致",
    )
}

pub(in crate::recovery) fn verify_export_storage(
    backend: &Path,
    run: &Path,
    result: &Value,
) -> Result<()> {
    let current = state::load(run, true)?;
    let [attempt] = state::attempts(&current)? else {
        return Err("后继必须只有一条启动记录".into());
    };
    let request = common::read_bound(backend, &attempt["sources"]["request"], "后继请求")?;
    let ready = common::read_bound(backend, &result["ready"], "后继就绪")?;
    check(
        attempt["status"] == "passed"
            && result["kind"] == "candidate-export-rustfs-started"
            && result["manifest"] == state::manifest_binding(run)?
            && result["controller"] == common::binding(&state::controller_path(run, 1))?
            && result["ready"] == binding(&run.join("rustfs").join("ready.json"))?
            && ready
                == json!({"storage":result["storage"],"request":result["manifest"],"controller":result["controller"],
                        "attempt":1,"listeners":[request["api_url"],request["console_url"]]}),
        "后继就绪与控制器不一致",
    )?;
    storage::records::load(backend, run, attempt)?;
    verify_live(backend, &request, &result["storage"])
}
