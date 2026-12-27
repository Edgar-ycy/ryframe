use super::{
    arm::Arm,
    document::{self, Document},
};
use crate::Result;
use crate::recovery::clone::native::{export, s3, target_verify::input::request_configuration};
use serde_json::{Value, json};
use std::{collections::BTreeMap, path::Path};

pub(super) struct SourceProjection {
    pub(super) source: Value,
    pub(super) tools: Value,
    runtime: Document,
    files: BTreeMap<String, Value>,
}

impl SourceProjection {
    pub(super) fn load(backend: &Path, request: &Document) -> Result<Self> {
        let (_, runtime) = document::bound_file(backend, &request.value["runtime"], "源运行收据")?;
        let root = export::input::execution_backend(backend, &request.value)?;
        let (_table, files) =
            s3::app_configuration::runtime_configuration(backend, &root, &runtime.value, "api")?;
        let directory = runtime.value["api_config_dir"]
            .as_str()
            .ok_or("源运行收据缺少 API 配置目录")?;
        let mut source = request.value["source"].clone();
        source["s3"] = source_project(backend, Path::new(directory), &source["s3"])?;
        let tools = reference_tools(&request.value)?;
        runtime.assert_unchanged()?;
        request.assert_unchanged()?;
        Ok(Self {
            source,
            tools,
            runtime,
            files,
        })
    }

    pub(super) fn assert_unchanged(&self, backend: &Path, request: &Document) -> Result<()> {
        self.runtime.assert_unchanged()?;
        let current = Self::load(backend, request)?;
        if self.source != current.source
            || self.tools != current.tools
            || self.files != current.files
        {
            return Err("参考源配置在核验期间变化".into());
        }
        request.assert_unchanged()?;
        Ok(())
    }
}

pub(super) fn reference_tools(request: &Value) -> Result<Value> {
    let tools = document::object(
        request.get("tools").ok_or("共享源请求缺少 tools")?,
        "共享源工具",
    )?;
    Ok(json!({
        "mysql": tools.get("mysql").ok_or("共享源请求缺少 mysql")?,
        "mysqldump": tools.get("mysqldump").ok_or("共享源请求缺少 mysqldump")?,
    }))
}

pub(crate) struct TargetProjection {
    pub(super) target: Value,
    files: BTreeMap<String, Value>,
}

impl TargetProjection {
    pub(crate) fn load(target: &super::target::TargetRequest) -> Result<Self> {
        let request = &target.document.value;
        let (directory, files) =
            request_configuration::fresh_files_single(&target.execution, request)?;
        if request["configuration_sha256"].as_str()
            != Some(request_configuration::configuration_identity(&directory, &files)?.as_str())
        {
            return Err("目标 TOML 配置与请求摘要不同".into());
        }
        let table = crate::rate_limit::load_app_table(&target.execution, Some(&directory))
            .map_err(|_| "目标 TOML 配置无法加载；诊断不回显配置内容")?;
        let mut projected = request["target"].clone();
        projected["s3"] = project(
            &target.execution,
            &directory,
            &serde_json::to_value(table)?,
            &request["target"]["s3"],
        )?;
        if request_configuration::fresh_files_single(&target.execution, request)?
            != (directory, files.clone())
        {
            return Err("目标配置在读取期间变化".into());
        }
        target.document.assert_unchanged()?;
        Ok(Self {
            target: projected,
            files,
        })
    }

    pub(super) fn assert_unchanged(&self, request: &super::target::TargetRequest) -> Result<()> {
        let current = Self::load(request)?;
        if self.target != current.target || self.files != current.files {
            return Err("参考目标配置在核验期间变化".into());
        }
        Ok(())
    }
}

pub(super) struct Projection {
    pub(super) source: SourceProjection,
    pub(super) target: TargetProjection,
}

impl Projection {
    pub(super) fn load(backend: &Path, arm: &Arm) -> Result<Self> {
        let source = SourceProjection::load(backend, &arm.source_request)?;
        let target = TargetProjection::load(&arm.target)?;
        source.assert_unchanged(backend, &arm.source_request)?;
        target.assert_unchanged(&arm.target)?;
        Ok(Self { source, target })
    }

    pub(super) fn assert_unchanged(&self, backend: &Path, arm: &Arm) -> Result<()> {
        self.source.assert_unchanged(backend, &arm.source_request)?;
        self.target.assert_unchanged(&arm.target)
    }
}

fn source_project(root: &Path, directory: &Path, private: &Value) -> Result<Value> {
    super::super::clone::native::json::exact(private, &["configuration"], "来源对象文件绑定")?;
    let binding = s3::app_configuration::configuration_value_single(root, directory)?;
    if private["configuration"] != binding {
        return Err("来源对象配置未绑定实际API运行配置；请重新登记来源".into());
    }
    let mut value = s3::app_configuration::public_configuration(root, &binding)?;
    value["configuration"] = binding;
    Ok(value)
}

fn project(root: &Path, directory: &Path, table: &Value, private: &Value) -> Result<Value> {
    for field in ["endpoint", "region", "access_key", "secret_key"] {
        let actual = table["object_storage"][field]
            .as_str()
            .filter(|value| !value.is_empty());
        if actual.is_none() || actual != private[field].as_str() {
            let reason = if actual.is_none() {
                "缺失"
            } else {
                "与绑定私有请求不一致"
            };
            return Err(format!(
                "配置文件 {} 的 object_storage.{field}{reason}；请核对文件与私有请求并重新审阅来源；当前只读计划未写入，不自动重放",
                directory.join("app.toml").display(),
            ).into());
        }
    }
    let value = json!({"endpoint":private["endpoint"], "region":private["region"],
        "configuration":s3::app_configuration::configuration_value_single(root, directory)?});
    s3::Configuration::read_app_binding(root, &value)?;
    Ok(value)
}
