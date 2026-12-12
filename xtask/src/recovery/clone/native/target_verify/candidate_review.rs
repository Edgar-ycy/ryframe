//! 核对正式候选审阅的成对资源和服务归属。
use super::{KEYS, Result, Value, endpoint, json_io, text};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Component, Path},
};

pub(super) fn validate(review: &Value) -> Result<()> {
    if review["sources"].get("reconciled_seed").is_some() {
        return Err("正式候选审阅必须使用本次独立服务，不能接管原 seed 服务".into());
    }
    let root = Path::new(text(&review["future_root"], "正式候选运行根")?);
    let seed = &review["scopes"]["seed"];
    let candidate = &review["scopes"]["candidate"];
    let backend = Path::new(text(&seed["backend_dir"], "正式候选后端")?);
    if !controlled_path(root)
        || !controlled_path(backend)
        || root.parent() != Some(backend.join(".local-tests/reference-fixture").as_path())
        || seed["backend_dir"] != candidate["backend_dir"]
    {
        return Err("正式候选运行根须归属于同一已登记后端".into());
    }
    let services = &review["services"];
    let redis = text(&services["redis"]["endpoint"], "正式候选 Redis 端点")?;
    let rustfs = text(&services["rustfs"]["api"], "正式候选 RustFS 端点")?;
    require_child(root, &services["rustfs"]["data_dir"], "rustfs")?;
    require_child(root, &services["redis"]["directory"], "redis")?;
    let mut ports = BTreeSet::new();
    for address in [
        rustfs,
        text(&services["rustfs"]["console"], "正式候选 RustFS 控制台")?,
        &format!("http://{redis}"),
    ] {
        insert_port(&mut ports, address)?;
    }
    let mut scopes = BTreeSet::new();
    for (side, selected) in [("seed", seed), ("candidate", candidate)] {
        validate_side(root, side, selected, redis, rustfs, &mut ports)?;
        let scope = text(&selected["scope_id"], "正式候选 scope")?;
        if !scopes.insert(scope)
            || ["source", "protected_target"]
                .iter()
                .any(|role| review["reference"][*role]["scope_id"] == scope)
        {
            return Err("正式候选 scope 相互重叠或碰到参考资源".into());
        }
    }
    validate_routes([seed, candidate], &ports)
}

fn validate_side(
    root: &Path,
    side: &str,
    selected: &Value,
    redis: &str,
    rustfs: &str,
    ports: &mut BTreeSet<u16>,
) -> Result<()> {
    require_child(root, &selected["runtime_dir"], &format!("runtime-{side}"))?;
    require_child(
        root,
        &selected["identity_ledger"],
        &format!("identities-{side}"),
    )?;
    let worker = text(&selected["worker_ready_url"], "正式候选 Worker 就绪地址")?
        .strip_suffix("/readyz")
        .ok_or("正式候选 Worker 必须登记 /readyz")?;
    for address in [
        text(&selected["api_url"], "正式候选 API 地址")?,
        worker,
        text(&selected["frontend_url"], "正式候选前端地址")?,
    ] {
        insert_port(ports, address)?;
    }
    let scope = text(&selected["scope_id"], "正式候选 scope")?;
    let namespace = format!("ryframe:{{{scope}}}:");
    if selected["objects"]["endpoint"] != rustfs
        || selected["redis"]["url"] != format!("redis://{redis}/0")
        || selected["redis"]["namespace"] != namespace
        || selected["redis"]["ownership_key"] != format!("{namespace}.ryframe-owner")
        || selected["redis"]["ownership_value"] != format!("ryframe-owner:v1:{scope}:redis")
    {
        return Err("正式候选对象或 Redis 必须绑定本次服务和各侧归属".into());
    }
    Ok(())
}

fn validate_routes(sides: [&Value; 2], ports: &BTreeSet<u16>) -> Result<()> {
    let mut endpoints = BTreeMap::new();
    for side in sides {
        for database in json_io::array(&side["databases"], "正式候选四库")? {
            let host = text(&database["host"], "正式候选 MySQL 主机")?;
            let port = database["port"]
                .as_u64()
                .and_then(|port| u16::try_from(port).ok())
                .filter(|port| *port != 0)
                .ok_or("正式候选 MySQL 端口无效")?;
            let uuid = uuid::Uuid::parse_str(text(
                &database["expected_server_uuid"],
                "正式候选 MySQL UUID",
            )?)?;
            let key = text(&database["key"], "正式候选数据库键")?;
            let mode = KEYS
                .iter()
                .find(|(known, _, _)| *known == key)
                .map(|(_, _, mode)| *mode)
                .ok_or("正式候选数据库键无效")?;
            let defaults = Path::new(text(&database["connection_file"], "正式候选 MySQL 凭据")?);
            if database["mode"] != mode || !controlled_path(defaults) {
                return Err("正式候选数据库模式或 MySQL 凭据路径不符".into());
            }
            if !matches!(host, "127.0.0.1" | "::1")
                || ports.contains(&port)
                || endpoints
                    .insert((host.to_ascii_lowercase(), port), uuid)
                    .is_some_and(|old| old != uuid)
            {
                return Err("正式候选 MySQL 路由与本地服务冲突或服务器身份不一致".into());
            }
        }
    }
    Ok(())
}

fn controlled_path(path: &Path) -> bool {
    path.is_absolute()
        && !path
            .components()
            .any(|part| matches!(part, Component::ParentDir | Component::CurDir))
}

fn require_child(root: &Path, value: &Value, child: &str) -> Result<()> {
    if Path::new(text(value, "正式候选资源路径")?) != root.join(child) {
        return Err("正式候选各侧运行及服务路径必须使用指定的独立子目录".into());
    }
    Ok(())
}

fn insert_port(ports: &mut BTreeSet<u16>, address: &str) -> Result<()> {
    let port = endpoint(address)?.0;
    if port < 1024 || !ports.insert(port) {
        return Err("正式候选各侧运行及服务端口不得重叠".into());
    }
    Ok(())
}
