//! 来源生产者仅继承操作系统运行环境；应用配置来自唯一 config/app.toml。
use std::collections::{BTreeMap, BTreeSet};

use serde_json::Value;

use crate::Result;

const SYSTEM: &[&str] = &[
    "APPDATA",
    "COMMONPROGRAMFILES",
    "COMMONPROGRAMFILES(X86)",
    "COMMONPROGRAMW6432",
    "COMSPEC",
    "HOME",
    "HOMEDRIVE",
    "HOMEPATH",
    "LANG",
    "LOCALAPPDATA",
    "NUMBER_OF_PROCESSORS",
    "OS",
    "PATH",
    "PATHEXT",
    "PROGRAMDATA",
    "PROGRAMFILES",
    "PROGRAMFILES(X86)",
    "PROGRAMW6432",
    "SHELL",
    "SYSTEMDRIVE",
    "SYSTEMROOT",
    "TEMP",
    "TMP",
    "TMPDIR",
    "USER",
    "USERPROFILE",
    "WINDIR",
];

pub(in crate::recovery) fn validate_private(
    private: &BTreeMap<String, String>,
) -> Result<BTreeSet<String>> {
    let mut names = BTreeSet::new();
    for (name, value) in private {
        let name = name.to_ascii_uppercase();
        if !matches!(name.as_str(), "TEMP" | "TMP")
            || !names.insert(name)
            || value.is_empty()
            || value.contains('\0')
        {
            return Err(
                "来源私有运行环境只允许 TEMP、TMP 文本字段；应用配置和凭据必须写入 config/app.toml"
                    .into(),
            );
        }
    }
    Ok(names)
}

pub(super) fn configured(private: &BTreeMap<String, String>) -> Result<BTreeMap<String, String>> {
    let names = validate_private(private)?;
    let mut values = std::env::vars()
        .filter(|(name, _)| {
            let name = name.to_ascii_uppercase();
            !names.contains(&name)
                && (SYSTEM.contains(&name.as_str())
                    || name.starts_with("PROCESSOR_")
                    || name.starts_with("LC_"))
        })
        .collect::<BTreeMap<_, _>>();
    values.extend(private.clone());
    Ok(values)
}

const COPY_API_ADVICE: &str = "已冻结的 OS TEMP/TMP 必须原样保留，不能新增、删除或改值；应用配置和凭据使用唯一 config/app.toml，不回显私有值";

pub(super) fn copy_api(args: &Value) -> Result<Value> {
    super::documents::exact(args, &["initial", "api"], "复制后 API 环境参数")
        .map_err(|_| api_diagnostic("arguments", "参数必须仅含 initial 和 api"))?;
    let initial: BTreeMap<String, String> = serde_json::from_value(args["initial"].clone())
        .map_err(|_| api_diagnostic("initial_map", "初始环境必须是文本键值映射"))?;
    let api: BTreeMap<String, String> = serde_json::from_value(args["api"].clone())
        .map_err(|_| api_diagnostic("api_map", "目标 API 环境必须是文本键值映射"))?;
    validate_private(&initial)
        .map_err(|_| api_diagnostic("initial_private", "初始环境未通过 TEMP/TMP 私有字段规则"))?;
    validate_private(&api)
        .map_err(|_| api_diagnostic("api_private", "目标 API 环境未通过 TEMP/TMP 私有字段规则"))?;
    if initial != api {
        return Err(api_diagnostic(
            "frozen_context_changed",
            "初始与目标 API 环境映射不完全一致",
        )
        .into());
    }
    Ok(Value::Null)
}

fn api_diagnostic(stage: &'static str, reason: &'static str) -> String {
    format!("复制后 API 环境绑定无效：stage={stage}；原因={reason}。{COPY_API_ADVICE}")
}
