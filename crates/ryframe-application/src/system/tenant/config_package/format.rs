use ryframe_kernel::{AppError, AppResult};
use serde::de::DeserializeOwned;
use serde_json::Value;

use super::{
    APP_VERSION_MAX_CHARS, CapabilityRequirement, GeneratedTenantConfigPackage, MANIFEST_FILE_NAME,
    MAX_COMPRESSION_RATIO, MAX_JSON_DEPTH, ParsedTenantConfigPackage, RESOURCES_FILE_NAME,
    TENANT_CONFIG_PACKAGE_SCHEMA, TENANT_KEY_MAX_CHARS, TENANT_NAME_MAX_CHARS,
    TenantConfigPackageLimits, TenantConfigPackageManifest, TenantConfigPackageResources,
    TenantConfigPackageSource, required_permission_summary, required_route_summary, sha256_hex,
    validate_required_capabilities,
};

pub(super) fn build_package_blocking(
    archive: &dyn crate::ports::tenant_config::TenantConfigArchivePort,
    mut resources: TenantConfigPackageResources,
    mut required_capabilities: Vec<CapabilityRequirement>,
    source: TenantConfigPackageSource,
    limits: TenantConfigPackageLimits,
) -> AppResult<GeneratedTenantConfigPackage> {
    let TenantConfigPackageSource {
        tenant_key: source_tenant_key,
        tenant_name: source_tenant_name,
        app_version: source_app_version,
        generated_at,
    } = source;
    validate_source_metadata(&source_tenant_key, &source_tenant_name, &source_app_version)?;
    resources.canonicalize();
    resources.validate(limits)?;
    required_capabilities.sort();
    validate_required_capabilities(&required_capabilities, &resources)?;
    let canonical_resources = serde_json::to_vec(&resources)
        .map_err(|error| AppError::Internal(format!("配置资源序列化失败: {error}")))?;
    let counts = resources.counts();
    let item_count = counts.total()?;
    let manifest = TenantConfigPackageManifest {
        schema: TENANT_CONFIG_PACKAGE_SCHEMA.to_owned(),
        source_app_version,
        source_tenant_key,
        source_tenant_name,
        // 归档清单沿用旧的 UTC 编码，清单字节参与整包摘要。
        generated_at: generated_at.into(),
        resource_counts: counts,
        item_count,
        resources_sha256: sha256_hex(&canonical_resources),
        required_capabilities,
        required_permissions: required_permission_summary(&resources),
        required_page_routes: required_route_summary(&resources),
    };
    let manifest_data = serde_json::to_vec(&manifest)
        .map_err(|error| AppError::Internal(format!("配置包清单序列化失败: {error}")))?;
    validate_uncompressed_size(manifest_data.len(), canonical_resources.len(), limits)?;

    let data = archive.build(
        MANIFEST_FILE_NAME,
        &manifest_data,
        RESOURCES_FILE_NAME,
        &canonical_resources,
        limits.max_package_bytes,
    )?;
    let package_sha256 = sha256_hex(&data);
    Ok(GeneratedTenantConfigPackage {
        manifest,
        resources,
        canonical_resources,
        data,
        package_sha256,
    })
}

pub(super) fn parse_package_blocking(
    archive: &dyn crate::ports::tenant_config::TenantConfigArchivePort,
    data: &[u8],
    limits: TenantConfigPackageLimits,
) -> AppResult<ParsedTenantConfigPackage> {
    if data.is_empty() {
        return Err(AppError::Validation("配置包不能为空".into()));
    }
    if data.len() > limits.max_package_bytes {
        return Err(AppError::PayloadTooLarge(format!(
            "配置包超过限制（最大 {} 字节）",
            limits.max_package_bytes
        )));
    }
    let package_sha256 = sha256_hex(data);
    let contents = archive.parse(
        data,
        MANIFEST_FILE_NAME,
        RESOURCES_FILE_NAME,
        limits.max_uncompressed_bytes,
        MAX_COMPRESSION_RATIO,
    )?;
    let manifest_data = contents.manifest;
    let resources_data = contents.resources;
    validate_uncompressed_size(manifest_data.len(), resources_data.len(), limits)?;

    let manifest: TenantConfigPackageManifest = parse_bounded_json(&manifest_data, "配置包清单")?;
    validate_manifest(&manifest, &resources_data, limits)?;
    let mut resources: TenantConfigPackageResources =
        parse_bounded_json(&resources_data, "配置包资源")?;
    resources.validate(limits)?;
    let actual_counts = resources.counts();
    if manifest.resource_counts != actual_counts || manifest.item_count != actual_counts.total()? {
        return Err(AppError::Validation("配置包资源计数与清单不一致".into()));
    }
    if manifest.required_permissions != required_permission_summary(&resources)
        || manifest.required_page_routes != required_route_summary(&resources)
    {
        return Err(AppError::Validation("配置包目录摘要与资源不一致".into()));
    }
    validate_required_capabilities(&manifest.required_capabilities, &resources)?;
    resources.canonicalize();
    let canonical_resources = serde_json::to_vec(&resources)
        .map_err(|error| AppError::Internal(format!("规范化配置资源失败: {error}")))?;
    Ok(ParsedTenantConfigPackage {
        manifest,
        resources,
        canonical_resources,
        package_sha256,
    })
}

fn parse_bounded_json<T: DeserializeOwned>(data: &[u8], label: &str) -> AppResult<T> {
    let value: Value = serde_json::from_slice(data)
        .map_err(|_| AppError::Validation(format!("{label}不是有效 JSON")))?;
    validate_json_depth(&value)?;
    serde_json::from_value(value)
        .map_err(|error| AppError::Validation(format!("{label}结构无效: {error}")))
}

fn validate_json_depth(root: &Value) -> AppResult<()> {
    let mut stack = vec![(root, 1usize)];
    while let Some((value, depth)) = stack.pop() {
        if depth > MAX_JSON_DEPTH {
            return Err(AppError::Validation("配置包 JSON 嵌套层级过深".into()));
        }
        match value {
            Value::Array(values) => {
                stack.extend(values.iter().map(|value| (value, depth + 1)));
            }
            Value::Object(values) => {
                stack.extend(values.values().map(|value| (value, depth + 1)));
            }
            _ => {}
        }
    }
    Ok(())
}

fn validate_manifest(
    manifest: &TenantConfigPackageManifest,
    resources_data: &[u8],
    limits: TenantConfigPackageLimits,
) -> AppResult<()> {
    if manifest.schema != TENANT_CONFIG_PACKAGE_SCHEMA {
        return Err(AppError::Validation("配置包协议版本不受支持".into()));
    }
    validate_source_metadata(
        &manifest.source_tenant_key,
        &manifest.source_tenant_name,
        &manifest.source_app_version,
    )?;
    if manifest.item_count > limits.max_items {
        return Err(AppError::Validation(format!(
            "配置包项目数量超过限制（最大 {} 项）",
            limits.max_items
        )));
    }
    let expected_sha256 = sha256_hex(resources_data);
    if manifest.resources_sha256.len() != 64
        || !manifest
            .resources_sha256
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit())
        || !manifest
            .resources_sha256
            .eq_ignore_ascii_case(&expected_sha256)
    {
        return Err(AppError::Validation("配置包资源完整性校验失败".into()));
    }
    Ok(())
}

fn validate_source_metadata(
    tenant_key: &str,
    tenant_name: &str,
    app_version: &str,
) -> AppResult<()> {
    if ryframe_kernel::TenantId::parse(tenant_key).is_err()
        || tenant_key.len() > TENANT_KEY_MAX_CHARS
        || tenant_name.trim().is_empty()
        || tenant_name.trim() != tenant_name
        || tenant_name.contains('\0')
        || tenant_name.chars().count() > TENANT_NAME_MAX_CHARS
        || app_version.trim().is_empty()
        || app_version.trim() != app_version
        || app_version.len() > APP_VERSION_MAX_CHARS
        || app_version
            .bytes()
            .any(|byte| !(0x21..=0x7e).contains(&byte))
    {
        return Err(AppError::Validation("配置包来源信息不完整".into()));
    }
    Ok(())
}

fn validate_uncompressed_size(
    manifest_size: usize,
    resources_size: usize,
    limits: TenantConfigPackageLimits,
) -> AppResult<()> {
    let total = manifest_size
        .checked_add(resources_size)
        .ok_or_else(|| AppError::PayloadTooLarge("配置包解压大小溢出".into()))?;
    if total > limits.max_uncompressed_bytes {
        return Err(AppError::PayloadTooLarge(format!(
            "配置包解压后超过限制（最大 {} 字节）",
            limits.max_uncompressed_bytes
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ports::tenant_config::{TenantConfigArchiveContents, TenantConfigArchivePort};
    use base64::{Engine as _, engine::general_purpose::STANDARD};
    use time::macros::datetime;

    const GENERATED_AT: &str = "2026-11-06T21:59:59.123400Z";
    const GENERATED_MANIFEST: &str = concat!(
        r#"{"schema":"ryframe.tenant-config/v2","#,
        r#""source_app_version":"0.13.1","source_tenant_key":"tenant-source","#,
        r#""source_tenant_name":"来源租户","generated_at":"2026-11-06T21:59:59.123400Z","#,
        r#""resource_counts":{"departments":0,"posts":0,"dict_types":0,"dict_data":0,"configs":0,"#,
        r#""permissions":0,"menus":0,"roles":0,"role_permissions":0,"role_custom_departments":0},"#,
        r#""item_count":0,"resources_sha256":"075bdca3c8f5f55dbe8380ac21510f8f133df0c4601fb98b3d96ba1966afa70c","#,
        r#""required_capabilities":[],"required_permissions":{"count":0,"#,
        r#""sha256":"e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"},"required_page_routes":{"count":0,"#,
        r#""sha256":"e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"}}"#,
    );
    const RESOURCES: &str = concat!(
        r#"{"departments":[],"posts":[],"dict_types":[],"dict_data":[],"#,
        r#""configs":[],"permissions":[],"menus":[],"roles":[]}"#,
    );
    const LEGACY_GENERATED_AT: &str = "-10000-02-29T08:15:60.123456 +08::00";
    const LEGACY_ARCHIVE_SHA: &str =
        "c1585613c8edd8cd14edd80def87b87b01e5a52d52dd56975147a92d5dc30d8b";
    // 固定 ZIP 依次包含旧 manifest.json 与原 resources.json。
    const LEGACY_ARCHIVE: &str = concat!(
        "UEsDBBQAAAAIAABgfF1pjwDHeQEAAMsCAAANAAAAbWFuaWZlc3QuanNvbrWQS44TMRCGr4JqSyfYbrtj",
        "+xzsRiOr7C5nWkw/sN0jRVH2LLkAYoU4AhIHCtdASbdIBtbs6q+/Hl/VEXJ4oh7BQjrEhD1tCw04lE0Y",
        "h9jt370IqCCPcwrkcJrcC6XcjQNYYFteb/nNXfrcBzqAhXXIYv1TM2BPYOH85dv55+df37+eP/2ACvY0",
        "UMJCrcMCFjacMcY2TGyEec+05co2bMtFLVXz5i3T1jIGFSRaZ4dxHkoGe4SWJkylp6tkFUxjXqO2C8WV",
        "w0R3ssWCV7VcvLZQ6rt8uXTRPQ3zEqXxmW6R+7vwmgxzLmPvXnOcKugK9QvnUruiZ5efUKjm8tSd8m3A",
        "OuioolKtJ11rhkFwxVnUkdd1G1mQDePRG+3r1jQeuWkajLhj4fqQj3OXqHUBJ/Tdc1e6C/DD4531ivoI",
        "N6Q/IFR7FqQURsfAA5cGo48yaGOa6I2QYockOclGGm9qGVAaZQz3O62E10rB6X4d7smlcS4XkP+07vQb",
        "UEsDBBQAAAAIAABgfF2qf7u3SQAAAHAAAAAOAAAAcmVzb3VyY2VzLmpzb26rVkpJLUgsKslNzSspVrKK",
        "jtVRKsgvhjFTMpNL4ksqC1KR+SmJJYkQbnJ+XlpmOkxbalFuZnFxZn4eVCA3Na8UyizKz4EYUQsAUEsB",
        "AhQAFAAAAAgAAGB8XWmPAMd5AQAAywIAAA0AAAAAAAAAAAAAAAAAAAAAAG1hbmlmZXN0Lmpzb25QSwEC",
        "FAAUAAAACAAAYHxdqn+7t0kAAABwAAAADgAAAAAAAAAAAAAAAACkAQAAcmVzb3VyY2VzLmpzb25QSwUG",
        "AAAAAAIAAgB3AAAAGQIAAAAA",
    );

    struct ManifestBytes;

    impl TenantConfigArchivePort for ManifestBytes {
        fn build(
            &self,
            manifest_name: &str,
            manifest: &[u8],
            resources_name: &str,
            _: &[u8],
            _: usize,
        ) -> AppResult<Vec<u8>> {
            assert_eq!(manifest_name, MANIFEST_FILE_NAME);
            assert_eq!(resources_name, RESOURCES_FILE_NAME);
            Ok(manifest.to_vec())
        }

        fn parse(
            &self,
            data: &[u8],
            manifest_name: &str,
            resources_name: &str,
            max_uncompressed_bytes: usize,
            max_compression_ratio: u64,
        ) -> AppResult<TenantConfigArchiveContents> {
            assert_eq!(sha256_hex(data), LEGACY_ARCHIVE_SHA);
            assert_eq!(manifest_name, MANIFEST_FILE_NAME);
            assert_eq!(resources_name, RESOURCES_FILE_NAME);
            assert_eq!(max_uncompressed_bytes, 64 * 1024);
            assert_eq!(max_compression_ratio, MAX_COMPRESSION_RATIO);
            Ok(TenantConfigArchiveContents {
                manifest: GENERATED_MANIFEST
                    .replace(GENERATED_AT, LEGACY_GENERATED_AT)
                    .into_bytes(),
                resources: RESOURCES.as_bytes().to_vec(),
            })
        }
    }

    #[test]
    fn generated_package_keeps_legacy_utc_manifest_bytes_and_digest() {
        let generated = build_package_blocking(
            &ManifestBytes,
            TenantConfigPackageResources::default(),
            Vec::new(),
            TenantConfigPackageSource {
                tenant_key: "tenant-source".into(),
                tenant_name: "来源租户".into(),
                app_version: "0.13.1".into(),
                generated_at: datetime!(2026-11-07 03:29:59.123400 +05:30),
            },
            TenantConfigPackageLimits::new(64 * 1024, 64 * 1024, 16).unwrap(),
        )
        .unwrap();
        assert_eq!(generated.data.as_slice(), GENERATED_MANIFEST.as_bytes());
        assert_eq!(
            generated.package_sha256,
            "44e5b642461eaaa0918396523e0a43c2e5558d1dd5207aceebdb5e2233fdfe3d"
        );
    }

    #[test]
    fn imported_package_keeps_legacy_generated_at_and_original_zip_digest() {
        let data = STANDARD.decode(LEGACY_ARCHIVE).unwrap();
        let parsed = parse_package_blocking(
            &ManifestBytes,
            &data,
            TenantConfigPackageLimits::new(64 * 1024, 64 * 1024, 16).unwrap(),
        )
        .unwrap();
        assert_eq!(parsed.package_sha256, LEGACY_ARCHIVE_SHA);
        assert_eq!(
            serde_json::to_value(parsed.manifest.generated_at).unwrap(),
            "-10000-02-29T00:15:60.123456Z"
        );
    }
}
