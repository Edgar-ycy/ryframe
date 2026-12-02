//! h 第 97 代重启收口的原账本和只读证据登记。
use std::{collections::BTreeSet, fmt::Write, fs, path::Path};

use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::{
    Result,
    recovery::{
        clone::native::{
            digest, json as document, lifecycle::state, resources::common, target_verify::authority,
        },
        fixture_control::artifact::runtime,
    },
};

use super::super::{reboot_process_exited, running::roles};

pub(super) const RUN: &str = r"D:\project\rustProject\ryframe\.local-tests\worker-source-20261101\backend\.local-tests\c-wkc61101\wkc61111h-p2-r1-continuous-20261111-r1\clone-run";
const STATE_SHA: &str = "981139260bb99bf48fbdddbd4930d43d4f07d00e332d3fc8cf9c08027a18fe8d";
const MANIFEST_SHA: &str = "b1d42e24e75cc5b1f80f402c8df6392cc853e2dc0635f8de66ec42946af0d338";
const START_SHA: &str = "050860e4ce8c88756b45e9d129a41df31d8903ddea7b1ef6ac6bb67c1f753acc";
const DATABASES_SHA: &str = "367fc6dce1f8afb418ad4b9ee499631941f4fa07c642d42389fe782f6d5b813a";
const OPEN_OUTPUT: &str = "mysql-identity-56036f6fae684dc2bc1c713fcb6b5691.stdout";

pub(super) struct Ledger {
    pub(super) state: Value,
    pub(super) manifest: Value,
    pub(super) start: Value,
}

impl Ledger {
    pub(super) fn capture(backend: &Path, run: &Path, selected: &Path) -> Result<Self> {
        let expected_start = state::result_path(run, 97);
        if run != Path::new(RUN) || selected != expected_start {
            return Err("第 97 代收口要求原 h 账本和原 START 文件".into());
        }
        common::local_directory(backend, run, "第 97 代原账本")?;
        let ledger = Self {
            state: fixed(backend, &run.join("state.json"), STATE_SHA)?,
            manifest: fixed(backend, &run.join("manifest.json"), MANIFEST_SHA)?,
            start: fixed(backend, selected, START_SHA)?,
        };
        let state = state::load(run, false)?;
        let last = state::attempts(&state)?.last().ok_or("原账本没有 START")?;
        if last["number"] != 97
            || last["stage"] != "seed-runtime"
            || last["mode"] != "source-generation-start"
            || last["status"] != "passed"
            || last["result"] != ledger.start
            || !last["error_type"].is_null()
            || state::running_attempt(&state)?.is_some()
        {
            return Err("原账本尾部与已登记的第 97 代 START 不同".into());
        }
        ledger.check(backend)?;
        Ok(ledger)
    }

    pub(super) fn check(&self, backend: &Path) -> Result<()> {
        for descriptor in [&self.state, &self.manifest, &self.start] {
            common::bound_file(backend, descriptor, "第 97 代原账本")?;
        }
        Ok(())
    }

    pub(super) fn roles(&self, backend: &Path, generation: &Path, boot: u64) -> Result<Value> {
        let start = common::read_bound(backend, &self.start, "第 97 代原 START")?;
        let evidence = common::read_bound(backend, &start["runtime_evidence"], "原角色证据")?;
        let intent = common::read_bound(backend, &start["intent"], "原角色启动意图")?;
        let request = common::read_bound(backend, &start["request"], "原角色启动请求")?;
        let execution = Path::new(document::text(
            &request["execution_backend"],
            "原角色执行根",
        )?);
        let directory = generation.join("runtime");
        let scope = json!("fixture-seed-wkc61111h");
        roles::directory(&directory, &intent["operations"])?;
        let contract = runtime::verify_configuration(execution, &directory)?;
        if common::bound_file(backend, &evidence["runtime"], "原角色运行配置")?
            != directory.join("runtime.json")
            || contract.receipt["scope_id"] != scope
        {
            return Err("原角色运行配置与同代 START 不同".into());
        }
        let endpoints = super::super::reboot_role_endpoints(&contract)?;
        let mut pids = BTreeSet::new();
        let mut results = serde_json::Map::new();
        for role in ["api", "worker"] {
            let saved = &evidence["roles"][role];
            if saved["ready"] != true
                || common::bound_file(backend, &saved["process"], "原角色进程")?
                    != directory.join(format!("{role}.json"))
                || common::bound_file(backend, &saved["tree"], "原角色进程树")?
                    != directory.join(format!("{role}-tree.json"))
            {
                return Err("角色原进程和进程树未绑定到同一代次".into());
            }
            let tree = roles::tree(&directory, role, &scope)?;
            if tree["process"] != roles::process(&directory, role, &scope)?
                || tree["operation_id"] != intent["operations"][role]
            {
                return Err("角色进程树与原启动身份不同".into());
            }
            let url = document::text(&endpoints[role], "原角色端点")?;
            authority::require_closed(url)?;
            let mut members = serde_json::Map::new();
            for member in ["process", "supervisor", "monitor"] {
                let identity = &tree[member];
                let pid = u32::try_from(identity["pid"].as_u64().ok_or("原成员 PID 无效")?)?;
                if !pids.insert(pid)
                    || !reboot_process_exited(identity, boot)?
                    || common::process_identity(pid)?.is_some()
                {
                    return Err("原角色成员退出无法确认，保留原控制锁".into());
                }
                members.insert(member.to_owned(), identity.clone());
            }
            results.insert(
                role.to_owned(),
                json!({"evidence":saved,"closed_endpoint":url,
                "operation_id":tree["operation_id"],"members":members}),
            );
        }
        Ok(json!({"runtime_evidence":start["runtime_evidence"],"roles":results}))
    }
}

pub(super) fn database_prefix(backend: &Path, directory: &Path) -> Result<Value> {
    common::local_directory(backend, directory, "第 97 代原数据库前像目录")?;
    let identity = directory_id(directory)?;
    let mut digest_rows = String::new();
    let mut sealed = 0;
    let mut names = member_names(directory)?;
    names.sort_unstable();
    for name in &names {
        let path = directory.join(name);
        common::common_file(backend, &path, "原数据库前像文件")?;
        let metadata = fs::symlink_metadata(&path)?;
        if common::link_count_for(&path, &metadata)? != 1 {
            return Err("原数据库前像文件出现共享链接".into());
        }
        let digest = digest::file(&path)?;
        if name.starts_with("command-") && name.ends_with(".json") {
            sealed += 1;
        }
        if name == OPEN_OUTPUT && digest.bytes != 0 {
            return Err("原未完成 SQL 输出发生变化".into());
        }
        writeln!(
            &mut digest_rows,
            "{} {} {}",
            digest.bytes, digest.sha256, name
        )?;
    }
    let sha = hex::encode(Sha256::digest(digest_rows));
    if sha != DATABASES_SHA || sealed != 18 || directory_id(directory)? != identity {
        return Err("第 97 代数据库原件或封口命令集合发生变化".into());
    }
    Ok(
        json!({"directory":directory,"directory_identity":identity,"files":names.len(),
        "sha256":sha,"sealed_commands":sealed,"unsealed_output":OPEN_OUTPUT}),
    )
}

pub(super) fn directory_id(path: &Path) -> Result<(u64, u64)> {
    let metadata = fs::symlink_metadata(path)?;
    if !metadata.is_dir() || digest::linked(&metadata) {
        return Err("第 97 代证据目录必须是真实普通目录".into());
    }
    common::device_inode_for(path, &metadata)
}

fn member_names(directory: &Path) -> Result<Vec<String>> {
    let names = fs::read_dir(directory)?
        .take(53)
        .map(|entry| {
            entry?
                .file_name()
                .into_string()
                .map_err(|_| "数据库证据文件名必须是 UTF-8".into())
        })
        .collect::<Result<Vec<_>>>()?;
    if names.len() != 52 {
        return Err("第 97 代数据库前像必须保留原 52 份文件".into());
    }
    Ok(names)
}

fn fixed(backend: &Path, path: &Path, sha: &str) -> Result<Value> {
    common::common_file(backend, path, "第 97 代原账本文件")?;
    let binding = common::binding(path)?;
    if binding["sha256"] != sha {
        return Err("第 97 代原账本文件摘要不同".into());
    }
    Ok(binding)
}
