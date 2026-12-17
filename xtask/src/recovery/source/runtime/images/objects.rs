//! 完整像只重读既有对象证据；不向 S3 请求，不赋予当前资源或复制成功资格。
use std::{
    collections::BTreeMap,
    fs,
    io::ErrorKind,
    path::{Path, PathBuf},
};

use serde_json::{Value, json};

use crate::{
    Result,
    recovery::clone::native::{
        digest,
        export::frozen::HeldPayloads,
        input::BUCKETS,
        json as document, metadata,
        resources::common,
        s3::{app_configuration, protocol::validate_key},
        target_verify::guard::Inputs,
    },
};

const COPY: &[&str] = &[
    "CacheControl",
    "ContentDisposition",
    "ContentEncoding",
    "ContentLanguage",
    "ContentType",
    "Expires",
    "Metadata",
    "WebsiteRedirectLocation",
];
const OBSERVED: &[&str] = &[
    "AcceptRanges",
    "ContentLength",
    "ETag",
    "LastModified",
    "VersionId",
    "StorageClass",
    "MissingMeta",
    "TagCount",
    "PartsCount",
    "ChecksumCRC32",
    "ChecksumCRC32C",
    "ChecksumCRC64NVME",
    "ChecksumSHA1",
    "ChecksumSHA256",
    "ChecksumType",
];

#[path = "objects/capture.rs"]
pub(super) mod capture;
#[path = "objects/saved.rs"]
pub(super) mod saved;

pub(super) fn owner(
    backend: &Path,
    directory: &Path,
    phase: &str,
    bucket: &str,
    scope: &str,
) -> Result<Value> {
    let filename = format!("{phase}-{bucket}.bin");
    let path = common::common_file(
        backend,
        &directory.join(&filename),
        "对象 ownership 原始字节",
    )?;
    let expected = format!("ryframe-owner:v1:{scope}:object-storage:{bucket}");
    if fs::metadata(&path)?.len() != expected.len() as u64
        || fs::read(&path)? != expected.as_bytes()
    {
        return Err("对象 ownership 不属于明确计划 scope".into());
    }
    let actual = digest::file(&path)?;
    Ok(
        json!({"bucket":bucket,"key":format!("{scope}/.ryframe-owner"),"file":filename,
        "bytes":actual.bytes,"sha256":actual.sha256}),
    )
}

pub(in crate::recovery) fn verify(
    backend: &Path,
    selected: &Value,
    directory: &Path,
    expected: &Value,
    max_bytes: u64,
) -> Result<Value> {
    verify_evidence(
        backend,
        selected,
        directory,
        expected,
        max_bytes,
        None,
        BodyEvidence::File,
    )
}

#[cfg(windows)]
pub(super) fn verify_held(
    backend: &Path,
    selected: &Value,
    directory: &Path,
    expected: &Value,
    max_bytes: u64,
    image: &super::held::Image,
) -> Result<Value> {
    verify_evidence(
        backend,
        selected,
        directory,
        expected,
        max_bytes,
        None,
        BodyEvidence::Image(image),
    )
}

#[derive(Clone, Copy)]
enum BodyEvidence<'a> {
    File,
    Export(&'a HeldPayloads),
    #[cfg(windows)]
    Rebuild(&'a crate::recovery::clone::native::export::frozen::CaptureProofs<'a>),
    #[cfg(windows)]
    Image(&'a super::held::Image),
}

fn verify_evidence(
    backend: &Path,
    selected: &Value,
    directory: &Path,
    expected: &Value,
    max_bytes: u64,
    proofs: Option<&mut saved::ProofDigest>,
    body_evidence: BodyEvidence<'_>,
) -> Result<Value> {
    common::local_directory(backend, directory, "完整像对象证据")?;
    reject_failure(directory)?;
    let value = document::read(&common::common_file(
        backend,
        &directory.join("capture.json"),
        "对象采集收据",
    )?)?;
    let bucket = document::text(&value["bucket"], "对象桶")?;
    let key = document::text(&value["key"], "对象键")?;
    let scope = document::text(&selected["scope_id"], "对象 scope")?;
    if !BUCKETS.contains(&bucket) {
        return Err("对象证据不属于明确五桶和来源 scope".into());
    }
    common::scope_id(scope)?;
    validate_key(scope, key, false)?;
    let bytes = expected["bytes"]
        .as_u64()
        .filter(|bytes| *bytes <= max_bytes)
        .ok_or("对象大小超过已登记上限")?;
    let body = object_body_path(backend, directory, body_evidence, bytes)?;
    let mut files = evidence_names();
    let guard_body = matches!(body_evidence, BodyEvidence::File);
    let receipt_paths = || {
        files
            .iter()
            .filter(|name| guard_body || name.as_str() != "object.bin")
            .map(|name| directory.join(name))
    };
    #[cfg(windows)]
    let reuse_receipts = match body_evidence {
        BodyEvidence::Image(image) => image.reuse_receipts(receipt_paths())?,
        BodyEvidence::Rebuild(proofs) => {
            // 正文也要受保护。这里只省重复打开的 Inputs，后续正文和证明摘要均重算。
            proofs.require_files(files.iter().map(|name| directory.join(name)))?;
            true
        }
        _ => false,
    };
    #[cfg(not(windows))]
    let reuse_receipts = false;
    let held = (!reuse_receipts)
        .then(|| Inputs::open(receipt_paths()))
        .transpose()?;
    reject_failure(directory)?;
    let configuration = &selected["s3"]["configuration"];
    let objects = app_configuration::public_configuration(backend, configuration)?;
    let request = json!({"format_version":1,"kind":"devex-clone-object-capture","side":"source",
        "scope_id":scope,"endpoint":objects["endpoint"],"region":objects["region"],"bucket":bucket,
        "key":key,"expected":expected,"max_bytes":max_bytes,"transport":"rust-s3-sigv4","clone_verified":false});
    if document::read(&directory.join("intent.json"))? != request {
        return Err("对象采集 intent 与明确请求、文件配置或目标不同".into());
    }
    let (before, after) = owners(backend, directory, scope)?;
    let head = document::read(&directory.join("head-before.json"))?;
    let get = document::read(&directory.join("get.json"))?;
    let repeated = document::read(&directory.join("head-after.json"))?;
    let actual = match body_evidence {
        #[cfg(not(windows))]
        BodyEvidence::File => digest::file(&body)?,
        #[cfg(windows)]
        BodyEvidence::File | BodyEvidence::Rebuild(_) => digest::file(&body)?,
        BodyEvidence::Export(held) => held.body_digest(&body)?,
        #[cfg(windows)]
        BodyEvidence::Image(image) => image.object_body(&body, bytes)?,
    };
    let calculated = result(
        &request,
        &head,
        &get,
        &repeated,
        &json!({"bytes":actual.bytes,"sha256":actual.sha256}),
        before,
        after,
    )?;
    if value != calculated {
        return Err("对象采集结果与原始 HEAD、GET、owner 或实际文件重算不符".into());
    }
    if let Some(proofs) = proofs {
        files.sort_unstable();
        for name in files.iter().filter(|name| name.as_str() != "object.bin") {
            proofs.record(name, &digest::file(&directory.join(name))?);
        }
    }
    if let Some(held) = held {
        held.check()?;
    }
    app_configuration::public_configuration(backend, configuration)?;
    reject_failure(directory)?;
    Ok(calculated)
}

fn object_body_path(
    backend: &Path,
    directory: &Path,
    body_evidence: BodyEvidence<'_>,
    bytes: u64,
) -> Result<PathBuf> {
    let body = directory.join("object.bin");
    let body = match body_evidence {
        BodyEvidence::Export(_) => crate::local_test_path::validate_local_test_path(
            &body,
            backend,
            crate::local_test_path::LocalTestPathKind::ExistingFile,
        )?,
        _ => common::common_file(backend, &body, "对象采集载荷")?,
    };
    if fs::metadata(&body)?.len() != bytes {
        return Err("对象实际载荷大小不等于已登记大小".into());
    }
    Ok(body)
}

fn evidence_names() -> Vec<String> {
    let mut names = vec![
        "intent.json".into(),
        "object.bin".into(),
        "capture.json".into(),
    ];
    for stage in ["head-before", "get", "head-after"]
        .into_iter()
        .map(str::to_owned)
        .chain(
            ["owner-before", "owner-after"]
                .into_iter()
                .flat_map(|phase| {
                    BUCKETS
                        .iter()
                        .map(move |bucket| format!("{phase}-{bucket}"))
                }),
        )
    {
        names.push(format!("{stage}.json"));
        names.push(format!("{stage}.diagnostic.json"));
        if stage.starts_with("owner-") {
            names.push(format!("{stage}.bin"));
        }
    }
    names
}

fn owners(backend: &Path, directory: &Path, scope: &str) -> Result<(Vec<Value>, Vec<Value>)> {
    let mut stages = BTreeMap::from([
        ("head-before".to_owned(), "head-object"),
        ("get".to_owned(), "get-object"),
        ("head-after".to_owned(), "head-object"),
    ]);
    let mut rows = Vec::new();
    let mut buckets = BUCKETS.to_vec();
    buckets.sort_unstable();
    for phase in ["owner-before", "owner-after"] {
        let mut owners = Vec::new();
        for bucket in &buckets {
            owners.push(owner(backend, directory, phase, bucket, scope)?);
            stages.insert(format!("{phase}-{bucket}"), "get-object");
        }
        rows.push(owners);
    }
    for (stage, operation) in stages {
        let diagnostic = document::read(&directory.join(format!("{stage}.diagnostic.json")))?;
        document::exact(
            &diagnostic,
            &["operation", "returncode", "error_type", "stderr"],
            "对象只读请求诊断",
        )?;
        if diagnostic["operation"] != operation
            || diagnostic["returncode"].as_i64() != Some(0)
            || !diagnostic["error_type"].is_null()
            || !diagnostic["stderr"].is_string()
        {
            return Err("对象只读请求诊断不完整或包含失败".into());
        }
        document::object(
            &document::read(&directory.join(format!("{stage}.json")))?,
            "对象原始响应",
        )?;
    }
    let after = rows.pop().ok_or("对象后 ownership 缺失")?;
    let before = rows.pop().ok_or("对象前 ownership 缺失")?;
    Ok((before, after))
}

pub(in crate::recovery) fn inspect(value: &Value) -> Result<Value> {
    let fields = document::object(value, "对象响应")?;
    if fields
        .keys()
        .any(|name| !COPY.contains(&name.as_str()) && !OBSERVED.contains(&name.as_str()))
        || !fields.contains_key("ContentType")
        || !fields.contains_key("Metadata")
        || fields
            .get("MissingMeta")
            .is_some_and(|v| v.as_u64() != Some(0))
        || fields
            .get("TagCount")
            .is_some_and(|v| v.as_u64() != Some(0))
        || fields.get("StorageClass").is_some_and(|v| v != "STANDARD")
        || fields.get("AcceptRanges").is_some_and(|v| v != "bytes")
        || value["ContentLength"].as_u64().is_none()
    {
        return Err("对象响应元数据缺失、截断或含不支持策略".into());
    }
    let etag = document::text(&value["ETag"], "对象 ETag")?;
    let body = etag
        .strip_prefix('"')
        .and_then(|s| s.strip_suffix('"'))
        .filter(|s| !s.is_empty())
        .ok_or("对象 ETag 无效")?;
    if !body
        .bytes()
        .all(|byte| (0x21..=0x7e).contains(&byte) && byte != b'"')
    {
        return Err("对象 ETag 无效".into());
    }
    if let Some(version) = fields.get("VersionId") {
        let text = document::text(version, "对象版本")?;
        if text.is_empty() || text.chars().any(|character| (character as u32) < 32) {
            return Err("对象版本标识无效".into());
        }
    }
    let modified = crate::utc_timestamp::normalize_rfc3339_seconds_or_micros(document::text(
        &value["LastModified"],
        "对象修改时间",
    )?)
    .map_err(|_| "对象修改时间必须带明确时区")?;
    let copy = COPY
        .iter()
        .map(|name| ((*name).to_owned(), value[*name].clone()))
        .collect();
    Ok(
        json!({"metadata":metadata::copy(&Value::Object(copy))?,"identity":{
        "ContentLength":value["ContentLength"],"ETag":etag,"LastModified":modified,
        "VersionId":value.get("VersionId").cloned().unwrap_or(Value::Null)}}),
    )
}

pub(in crate::recovery) fn result(
    request: &Value,
    head: &Value,
    get: &Value,
    repeated: &Value,
    actual: &Value,
    before: Vec<Value>,
    after: Vec<Value>,
) -> Result<Value> {
    let first = inspect(head)?;
    let downloaded = inspect(get)?;
    let last = inspect(repeated)?;
    if first["identity"] != downloaded["identity"]
        || *actual != request["expected"]
        || actual["bytes"] != first["identity"]["ContentLength"]
        || actual["bytes"]
            .as_u64()
            .zip(request["max_bytes"].as_u64())
            .is_none_or(|(bytes, max)| bytes > max)
        || first != last
        || head != repeated
    {
        return Err("对象身份、完整字节、摘要或采集前后 HEAD 不同".into());
    }
    let differences = COPY.iter().filter(|field| head.get(**field) != get.get(**field))
        .map(|field| json!({"field":field,"head_present":head.get(*field).is_some(),"head_value":head[*field],
            "get_present":get.get(*field).is_some(),"get_value":get[*field]})).collect::<Vec<_>>();
    let mut value = request.clone();
    let fields = json!({"status":"captured","stored_metadata_verified":true,"bytes_verified":true,
        "get_header_consistent":differences.is_empty(),"get_header_differences":differences,
        "metadata":first["metadata"],"identity":first["identity"],"response_sha256":{
            "head_before":digest::plan_hash(head)?,"get":digest::plan_hash(get)?,"head_after":digest::plan_hash(repeated)?},
        "artifact":{"file":"object.bin","bytes":actual["bytes"],"sha256":actual["sha256"]},
        "ownership_before":before,"ownership_after":after,"request_sha256":digest::plan_hash(request)?,
        "live_preconditions":"仅证明本次精确对象观察；源停止、完整清单和实际复制仍须上层独立验证"});
    value
        .as_object_mut()
        .ok_or("对象请求必须是对象")?
        .extend(document::object(&fields, "对象采集结果")?.clone());
    Ok(value)
}

fn reject_failure(directory: &Path) -> Result<()> {
    match fs::symlink_metadata(directory.join("failure.json")) {
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error.into()),
        Ok(_) => Err("对象采集目录有失败证据，不能使用残留成功文件".into()),
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn saved_object_rejects_dangling_failure_marker() {
        let root = tempfile::tempdir_in(crate::workspace::root_dir()).unwrap();
        assert!(reject_failure(root.path()).is_ok());
        let marker = root.path().join("failure.json");
        std::os::unix::fs::symlink(root.path().join("missing.json"), &marker).unwrap();
        assert!(!marker.exists());
        assert!(
            reject_failure(root.path())
                .unwrap_err()
                .to_string()
                .contains("失败证据")
        );
    }
}
