use super::{
    artifacts, configuration,
    failure::{Failure, NativeResult},
    process::Cancellation,
};
use crate::devex::import_samples::{self, ImportSampleManifest, PerformanceRequest};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    time::Instant,
};

pub(crate) struct Samples {
    directory: PathBuf,
    files: BTreeMap<String, (String, String)>,
}
impl Samples {
    pub(crate) fn verify<Paths, Hashes: PartialEq>(
        directory: &Path,
        manifest: &ImportSampleManifest<Hashes>,
        request: &PerformanceRequest<Paths, Hashes>,
    ) -> NativeResult<Self> {
        if manifest.format_version != 1
            || manifest.namespace != request.namespace
            || manifest.template_sha256 != request.template_sha256
            || manifest.model_sha256 != request.model_sha256
            || configuration::hash(&json!(manifest.model))? != request.model_sha256
            || manifest.concurrency != request.concurrency
            || manifest.cycles != request.cycles
            || manifest.files.len()
                != usize::from(request.concurrency) * usize::from(request.cycles)
        {
            return Err(Failure::new("import_manifest_binding"));
        }
        artifacts::parents(directory)?;
        let root = directory
            .canonicalize()
            .map_err(|_| Failure::new("import_directory"))?;
        let mut files = BTreeMap::new();
        for file in &manifest.files {
            let (worker, cycle) = file
                .sample
                .split_once(':')
                .ok_or_else(|| Failure::new("import_sample_binding"))?;
            let worker: u16 = worker
                .parse()
                .map_err(|_| Failure::new("import_sample_binding"))?;
            let cycle: u16 = cycle
                .parse()
                .map_err(|_| Failure::new("import_sample_binding"))?;
            if worker >= request.concurrency
                || cycle >= request.cycles
                || file.sample != format!("{worker}:{cycle}")
                || file.filename != format!("{worker}-{cycle}.xlsx")
                || file.username
                    != import_samples::performance_username(&request.namespace, worker, cycle)
                || !configuration::digest(&file.sha256)
                || files
                    .insert(
                        file.sample.clone(),
                        (file.filename.clone(), file.sha256.clone()),
                    )
                    .is_some()
            {
                return Err(Failure::new("import_sample_binding"));
            }
        }
        let samples = Self {
            directory: root,
            files,
        };
        for key in samples.files.keys() {
            samples.read(key)?;
        }
        Ok(samples)
    }
    pub(crate) fn read(&self, sample: &str) -> NativeResult<Vec<u8>> {
        let (filename, digest) = self
            .files
            .get(sample)
            .ok_or_else(|| Failure::new("import_unknown_sample"))?;
        let path = self.directory.join(filename);
        if path
            .canonicalize()
            .map_err(|_| Failure::new("import_sample_path"))?
            != path
        {
            return Err(Failure::new("import_sample_path"));
        }
        let bytes = artifacts::read(&path, 16 * 1024 * 1024)?;
        if artifacts::sha(&bytes) != *digest {
            return Err(Failure::new("import_sample_changed"));
        }
        Ok(bytes)
    }
}

type TemplateHashes = BTreeMap<String, String>;
type TenantRequest = PerformanceRequest<BTreeMap<String, PathBuf>, TemplateHashes>;

fn worker_slots(config: &Value, concurrency: u64) -> NativeResult<Vec<String>> {
    let selection =
        crate::devex::runtime_selection::workload(config, "jobs", "import", concurrency)
            .map_err(|_| Failure::new("identity_selection"))?;
    let evidence = &selection["evidence"];
    if evidence["identity_pool"] != "tenants" {
        return Err(Failure::new("identity_selection"));
    }
    evidence["slots"]
        .as_array()
        .ok_or_else(|| Failure::new("identity_selection"))?
        .iter()
        .map(|row| {
            row["tenant_slot"]
                .as_str()
                .map(str::to_owned)
                .ok_or_else(|| Failure::new("identity_selection"))
        })
        .collect()
}

fn tenant_request(
    config: &Value,
    namespace: &str,
    output: PathBuf,
    concurrency: u64,
) -> NativeResult<TenantRequest> {
    let specification = &config["contract"]["import_samples"];
    Ok(PerformanceRequest {
        namespace: namespace.to_owned(),
        directory: output,
        template: serde_json::from_value(config["bindings"]["import_samples"]["templates"].clone())
            .map_err(|_| Failure::new("import_template"))?,
        template_sha256: serde_json::from_value(specification["template_sha256"].clone())
            .map_err(|_| Failure::new("import_template"))?,
        model_sha256: specification["model_sha256"]
            .as_str()
            .ok_or_else(|| Failure::new("import_model"))?
            .into(),
        concurrency: u16::try_from(concurrency).map_err(|_| Failure::new("import_dimensions"))?,
        cycles: u16::try_from(
            config["contract"]["cycles"]
                .as_u64()
                .ok_or_else(|| Failure::new("import_dimensions"))?,
        )
        .map_err(|_| Failure::new("import_dimensions"))?,
    })
}

pub(crate) fn prepare(
    config: &Value,
    suite: &str,
    concurrency: u64,
    directory: &Path,
    cancel: &Cancellation,
) -> NativeResult<Option<Samples>> {
    if !config["contract"]["workloads"][suite]
        .as_array()
        .is_some_and(|rows| rows.iter().any(|row| row["job"]["kind"] == "import"))
    {
        return Ok(None);
    }
    cancel.check()?;
    let specification = &config["contract"]["import_samples"];
    if specification.as_object().is_none_or(|row| row.len() != 2)
        || specification["model_sha256"].as_str()
            != Some(
                import_samples::model_sha256()
                    .map_err(|_| Failure::new("import_model"))?
                    .as_str(),
            )
        || config["bindings"]["import_samples"]
            .as_object()
            .is_none_or(|row| row.len() != 1)
    {
        return Err(Failure::new("import_specification"));
    }
    let random = uuid::Uuid::new_v4().simple().to_string();
    let namespace = format!("{}{}", &random[..12], &random[24..]);
    let output = directory.join(format!("import-{namespace}"));
    let request = tenant_request(config, &namespace, output.clone(), concurrency);
    let started = Instant::now();
    let mut manifest = None;
    let mut slots = Vec::new();
    let result = request
        .and_then(|request| {
            slots = worker_slots(config, concurrency)?;
            manifest = Some(generate(&request, &slots, cancel)?);
            Ok(request)
        })
        .map_err(|_| Failure::new("import_sample_preparation_failed"))
        .and_then(|request| {
            cancel.check()?;
            Samples::verify(
                &request.directory,
                manifest
                    .as_ref()
                    .ok_or_else(|| Failure::new("import_manifest_binding"))?,
                &request,
            )
        });
    artifacts::write(
        &directory.join("import-preparation.json"),
        &json!({"format_version":1, "namespace":namespace,
        "directory":output, "worker_tenant_slots":slots, "template_sha256":manifest.as_ref().map(|m| &m.template_sha256), "model_sha256":specification["model_sha256"],
        "duration_ms": super::milliseconds(started.elapsed()), "success":result.is_ok(),
        "failure":result.as_ref().err().map(|_| "import_sample_preparation_failed"), "manifest":manifest}),
    )?;
    result.map(Some)
}

fn generate(
    request: &TenantRequest,
    slots: &[String],
    cancel: &Cancellation,
) -> NativeResult<ImportSampleManifest<TemplateHashes>> {
    if !import_samples::valid_namespace(&request.namespace)
        || request.template.len() != 10
        || request.template_sha256.len() != 10
        || slots.len() != usize::from(request.concurrency)
        || request.model_sha256
            != import_samples::model_sha256().map_err(|_| Failure::new("import_model"))?
        || !import_samples::valid_dimensions(request.concurrency, request.cycles)
    {
        return Err(Failure::new("import_dimensions"));
    }
    let started = Instant::now();
    let mut templates = BTreeMap::new();
    for index in 1..=10 {
        cancel.check()?;
        let slot = format!("tenant-{index:02}");
        let path = request
            .template
            .get(&slot)
            .ok_or_else(|| Failure::new("import_template"))?;
        let hash = request
            .template_sha256
            .get(&slot)
            .ok_or_else(|| Failure::new("import_template"))?;
        if !path
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| name.starts_with(&format!("template-{slot}-")))
        {
            return Err(Failure::new("import_template"));
        }
        let content = import_samples::read_template_file(path, hash)
            .map_err(|_| Failure::new("import_template"))?;
        let template = import_samples::inspect_template(&content)
            .map_err(|_| Failure::new("import_template"))?;
        templates.insert(slot, (content, template));
    }
    import_samples::create_new_directory(&request.directory)
        .map_err(|_| Failure::new("import_directory"))?;
    let mut files = Vec::new();
    for worker in 0..request.concurrency {
        let (content, template) = templates
            .get(&slots[usize::from(worker)])
            .ok_or_else(|| Failure::new("import_template"))?;
        for cycle in 0..request.cycles {
            cancel.check()?;
            if started.elapsed() > std::time::Duration::from_secs(300) {
                return Err(Failure::new("import_sample_timeout"));
            }
            let username = import_samples::performance_username(&request.namespace, worker, cycle);
            let rows = [[
                username.clone(),
                "性能导入".into(),
                format!("{username}@example.test"),
                String::new(),
                template.department.clone(),
            ]];
            let bytes = import_samples::render_workbook(content, template, &rows, false)
                .map_err(|_| Failure::new("import_render"))?;
            cancel.check()?;
            let filename = format!("{worker}-{cycle}.xlsx");
            let published = import_samples::publish_new(&request.directory.join(&filename), &bytes)
                .map_err(|_| Failure::new("import_publish_unknown"))?;
            files.push(import_samples::ManifestFile {
                sample: format!("{worker}:{cycle}"),
                filename,
                username,
                sha256: published.sha256,
            });
        }
    }
    Ok(ImportSampleManifest {
        format_version: 1,
        namespace: request.namespace.clone(),
        template_sha256: request.template_sha256.clone(),
        model: import_samples::model(),
        model_sha256: request.model_sha256.clone(),
        concurrency: request.concurrency,
        cycles: request.cycles,
        files,
    })
}

#[cfg(test)]
#[path = "../../../tests/unit/devex/runtime_imports.rs"]
mod tests;
