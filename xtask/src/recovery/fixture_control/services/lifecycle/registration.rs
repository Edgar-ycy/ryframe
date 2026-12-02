//! 按冻结首代和追加代次核对服务归属，不依据当前进程补造历史。
use super::*;
use crate::recovery::{
    clone::native::resources::{common, storage},
    runtime::dataset_authority::reads::history as history_reads,
};

pub(super) fn load(
    runtime: &mut dyn Runtime,
    backend: &Path,
    value: &Value,
    settled: bool,
) -> Result<Value> {
    let context = context(backend, value)?;
    let history = context.history(settled)?;
    let Services {
        mut requests,
        mut storage,
        mut cache,
        mut tree_binding,
        mut tree,
        mut observed,
        origin: initial,
    } = initial(runtime, &context)?;
    if history["active_generation"]["kind"] != "initial" {
        let outer = common::read_bound(backend, &history["active_generation"], "当前服务结果")?;
        let generation = common::read_bound(backend, &outer["generation"], "当前服务代次")?;
        for role in ["rustfs", "redis"] {
            requests[role] =
                common::read_bound(backend, &generation[role]["request"], "重启服务请求")?;
        }
        storage = generation["rustfs"]["storage"].clone();
        cache = json!({"runtime":generation["redis"]["runtime"]});
        tree_binding = storage["tree"].clone();
        let path = common::bound_file(backend, &tree_binding, "重启进程树")?;
        let output = path.parent().ok_or("进程树缺少父目录")?;
        tree = self::tree(runtime, output, &requests["rustfs"])?;
        let inherited = inherited_rustfs(&context.run, &context.value["state"], &generation)?;
        let rustfs_origin = inherited.as_ref().unwrap_or(&generation);
        observed = inspect(
            backend,
            output,
            &value["sources"]["manifest"],
            &rustfs_origin["controller"],
            rustfs_origin["attempt"].as_u64().ok_or("重启编号无效")?,
            &rustfs_origin["rustfs"]["request"],
        )?;
        validate_storage(&storage, &observed, &requests["rustfs"], &tree)?;
    }
    if !history["retained_redis_successor"].is_null() {
        let current =
            history::retained_redis::runtime(&context.run, &history["retained_redis_successor"])?;
        let path = Path::new(text(&current, "output")?).join("request.json");
        requests["redis"] = read(&path)?;
        cache = json!({"runtime":current});
    }
    let runtime_path = if history["active_generation"]["kind"] == "initial" {
        context.run.join("redis").join("runtime.json")
    } else {
        Path::new(text(&cache["runtime"], "output")?).join("runtime.json")
    };
    check(
        read(&runtime_path)? == cache["runtime"],
        "Redis 当前重启运行收据变化",
    )?;
    Ok(
        json!({"requests":requests,"tree":tree,"runtime":cache["runtime"],"storage":storage,
        "cache_effective":effective(&context, &requests["redis"])?,"storage_observation":observed,
        "origin":initial,"evidence":{"rustfs_tree":tree_binding,"redis_runtime":binding(&runtime_path)?}}),
    )
}

pub(super) fn inherited_rustfs(
    run: &Path,
    state: &Value,
    generation: &Value,
) -> Result<Option<Value>> {
    if generation["kind"] != "reference-fixture-redis-generation" {
        return Ok(None);
    }
    let mut previous = generation["previous_generation"].clone();
    let mut before = generation["attempt"].as_u64().ok_or("Redis 代次缺少编号")?;
    // 只从已验证的账本向前走；任何回边或漏掉的前驱都无法再次命中。
    for item in state::attempts(state)?.iter().rev() {
        if item["result"] != previous {
            continue;
        }
        let number = item["number"].as_u64().ok_or("服务前代缺少编号")?;
        check(
            number < before && history::is_published_generation(item) && item["status"] == "passed",
            "Redis 单独接续前驱不是更早的已发布账本代次",
        )?;
        let prior = history::evidence::restart_generation(run, &previous)?;
        check(
            prior["attempt"] == number && prior["rustfs"] == generation["rustfs"],
            "Redis 单独接续未继承原 RustFS 请求与完整进程树",
        )?;
        if prior["kind"] == "reference-fixture-service-generation" {
            check(item["mode"] == "restart", "RustFS 锚点不是普通重启")?;
            return Ok(Some(prior));
        }
        check(
            item["mode"] == "restart-redis"
                && item["sources"]["previous_generation"] == prior["previous_generation"],
            "Redis 单独接续前驱未绑定原账本",
        )?;
        previous = prior["previous_generation"].clone();
        before = number;
    }
    Err("Redis 单独接续前驱缺失、成环或没有已登记的普通 RustFS 锚点".into())
}

fn context(backend: &Path, value: &Value) -> Result<Context> {
    check(
        Path::new(text(value, "backend")?) == backend,
        "服务上下文属于其他后端",
    )?;
    let run = crate::local_test_path::validate_local_test_path(
        Path::new(text(value, "run")?),
        backend,
        crate::local_test_path::LocalTestPathKind::ExistingDirectory,
    )?;
    // 执行中的调用方持有旧状态快照；运行代次由外层 guard 单独核对，不能误读新账本。
    Ok(Context {
        backend: backend.to_path_buf(),
        run,
        value: value.clone(),
    })
}

struct Services {
    requests: Value,
    storage: Value,
    cache: Value,
    tree_binding: Value,
    tree: Value,
    observed: Value,
    origin: Value,
}

fn initial(runtime: &mut dyn Runtime, context: &Context) -> Result<Services> {
    let backend = &context.backend;
    let value = &context.value;
    let attempts = state::attempts(&value["state"])?;
    let mut requests = json!({});
    for (role, attempt) in ["rustfs", "redis"].into_iter().zip(attempts) {
        let descriptor = &attempt["sources"]["request"];
        check(
            descriptor.is_object(),
            "历史首代缺少冻结服务请求，不能补造完整生命周期证据",
        )?;
        let path = common::bound_file(backend, descriptor, "冻结服务请求")?;
        check(
            path == context.run.join(role).join("request.json"),
            "冻结服务请求不属于原启动目录",
        )?;
        requests[role] = read(&path)?;
    }
    let data = &requests["rustfs"]["data_directory"];
    let directory = common::directory_identity(backend, data)?;
    if history_reads::directory(&directory)? {
        common::directory_identity(backend, data)?;
    }
    let storage = common::read_bound(backend, &attempts[0]["result"], "RustFS 首代结果")?;
    let tree_binding = storage["tree"].clone();
    check(
        tree_binding.is_object()
            && common::bound_file(backend, &tree_binding, "RustFS 首代进程树")?
                == context.run.join("rustfs/rustfs-tree.json"),
        "历史首代缺少启动前进程树归属，不能宣称完整后代可回收",
    )?;
    let tree = tree(runtime, &context.run.join("rustfs"), &requests["rustfs"])?;
    check(
        tree["process"] == storage["identity"],
        "RustFS 进程树与首代真实创建身份不同",
    )?;
    let observed = inspect(
        backend,
        &context.run.join("rustfs"),
        &value["sources"]["manifest"],
        &binding(&context.run.join("controller-0001.json"))?,
        1,
        &attempts[0]["sources"]["request"],
    )?;
    validate_storage(&storage, &observed, &requests["rustfs"], &tree)?;
    let cache = common::read_bound(backend, &attempts[1]["result"], "Redis 首代结果")?;
    check(
        cache["service"] == "redis"
            && cache["runtime"].is_object()
            && read(&context.run.join("redis/runtime.json"))? == cache["runtime"],
        "Redis 首代缺少冻结运行收据",
    )?;
    let initial = json!({"storage":{"identity":storage["identity"],"sha256":storage["sha256"],
        "process_receipt":storage["process_receipt"],"launch_receipt":storage["launch_receipt"]},
        "redis":cache["runtime"]["redis"]});
    Ok(Services {
        requests,
        storage,
        cache,
        tree_binding,
        tree,
        observed,
        origin: initial,
    })
}

fn tree(runtime: &mut dyn Runtime, output: &Path, request: &Value) -> Result<Value> {
    runtime.call(
        "tree-read",
        json!({"output":output,"scope_id":request["scope_id"]}),
    )
}

fn validate_storage(
    storage: &Value,
    observed: &Value,
    request: &Value,
    tree: &Value,
) -> Result<()> {
    check(
        observed["state"] == "recorded"
            && observed["identity"] == tree["process"]
            && ["identity", "process_receipt", "launch_receipt"]
                .iter()
                .all(|key| storage[*key] == observed[*key])
            && storage["sha256"] == request["executable"]["sha256"],
        "RustFS 意图、进程、成功结果与冻结启动来源不同",
    )
}

pub(super) fn inspect(
    backend: &Path,
    output: &Path,
    registration: &Value,
    controller: &Value,
    number: u64,
    descriptor: &Value,
) -> Result<Value> {
    check(
        common::bound_file(backend, descriptor, "嵌入服务请求")? == output.join("request.json"),
        "服务账本嵌入请求必须位于原始启动目录",
    )?;
    let request = common::read_bound(backend, descriptor, "嵌入服务请求")?;
    common::bound_file(backend, controller, "服务控制器")?;
    let intent_path = output.join("intent.json");
    let intent = read(&intent_path)?;
    check(
        intent
            == json!({"format_version":1,"kind":"devex-clone-storage-intent",
        "request":registration,"controller":controller,"attempt":number,
        "arguments":storage::model::arguments(&request)?}),
        "存储意图不属于原注册与对应控制阶段",
    )?;
    let receipt_path = output.join("process.json");
    let receipt = read(&receipt_path)?;
    let identity = common::validate_process_identity(&receipt["identity"])?;
    let expected = json!({"format_version":1,"role":"rustfs","scope_id":request["scope_id"],
        "lifecycle":"running","identity":identity,"api_url":request["api_url"],"console_url":request["console_url"],
        "data_dir":request["data_directory"]["path"],"intent":binding(&intent_path)?});
    for (field, reason) in [
        (
            "format_version",
            "存储进程收据版本不符；保留现场并核对原启动工具",
        ),
        ("role", "存储进程收据角色不符；保留现场并核对原请求"),
        ("scope_id", "存储进程收据 scope 不符；保留现场并核对原请求"),
        (
            "lifecycle",
            "存储进程收据生命周期不符；保留现场核对启动结果",
        ),
        ("identity", "存储进程收据身份不符；禁止操作未确认进程"),
        (
            "api_url",
            "存储进程收据 API 端点不符；核对冻结请求，不改写原收据",
        ),
        (
            "console_url",
            "存储进程收据控制台端点不符；核对冻结请求，不改写原收据",
        ),
        (
            "data_dir",
            "存储进程收据数据目录不符；核对冻结请求，不改写原收据",
        ),
        (
            "intent",
            "存储进程收据意图绑定不符；核对原 intent 文件完整字节，不重新签发",
        ),
    ] {
        check(receipt[field] == expected[field], reason)?;
    }
    check(
        receipt == expected,
        "存储进程收据字段集合不符；保留原文件核对未知字段",
    )?;
    check(
        identity["executable"] == request["executable"]["path"],
        "存储进程可执行文件不符；核对原请求，禁止操作其他程序",
    )?;
    let launch_path = output.join("launch.json");
    let launch = if history_reads::exists(&launch_path)? {
        check(
            read(&launch_path)?
                == json!({"format_version":1,"scope_id":request["scope_id"],
            "identity":identity,"arguments":storage::model::arguments(&request)?,
            "credential_files":request["credential_files"]}),
            "存储启动参数收据变化",
        )?;
        binding(&launch_path)?
    } else {
        Value::Null
    };
    Ok(
        json!({"state":"recorded","identity":identity,"process_receipt":binding(&receipt_path)?,
        "launch_receipt":launch,"intent":binding(&intent_path)?}),
    )
}

fn effective(context: &Context, original: &Value) -> Result<Value> {
    if context.value["manifest"]["review"] == context.value["sources"]["review"] {
        return Ok(Value::Null);
    }
    let tools = &context.value["documents"]["review"]["tools"];
    if original["format_version"] == 3 {
        crate::recovery::clone::native::cache::windows_tool::validate(&tools["redis_server"])?;
        check(
            tools["redis_server"] == original["tool"]
                && ["wsl", "native_tool", "redis_python"]
                    .iter()
                    .all(|key| tools.get(*key).is_none()),
            "Windows Redis 工具续签必须复用原登记工具及运行库",
        )?;
        return Ok(Value::Null);
    }
    if original["format_version"] == 2 {
        let effective =
            crate::recovery::clone::native::cache::native_tool_successor(original, tools)?;
        return Ok(if effective == *original {
            Value::Null
        } else {
            effective
        });
    }
    let redis = &tools["redis_server"];
    let python = &tools["redis_python"];
    check(
        redis["distribution"] == original["distribution"]
            && redis["resolved_path"] == original["executable"]
            && redis["sha256"] == original["sha256"]
            && python["distribution"] == original["distribution"]
            && python["path"] == original["python"]["path"]
            && python["resolved_path"] == original["python"]["executable"],
        "夹具工具续签只能替换 WSL 或同一 Python 入口的字节代次",
    )?;
    let mut effective = original.clone();
    effective["wsl"] = tools["wsl"].clone();
    effective["python"] = json!({"path":python["path"],"executable":python["resolved_path"],"sha256":python["sha256"]});
    Ok(if effective == *original {
        Value::Null
    } else {
        effective
    })
}
