use std::collections::BTreeSet;

use super::{
    FieldIr, ResourceError, ResourceSpec, StorageKind, ValueType, ensure_field_reference,
    field_error,
};

pub(super) fn validate_storage(
    resource: &str,
    source_path: &str,
    spec: &ResourceSpec,
    fields: &BTreeSet<String>,
) -> Result<(), ResourceError> {
    match spec.storage.kind {
        StorageKind::TenantData => {
            let tenant_field = spec.storage.tenant_field.as_deref().ok_or_else(|| {
                ResourceError::new(
                    "tenant_data 缺少 tenant_field",
                    "将租户字段（通常为 tenant_id）写入 storage.tenant_field",
                )
                .with_resource(resource)
                .with_file(source_path)
            })?;
            ensure_field_reference(resource, source_path, fields, tenant_field, "租户隔离")?;
            if spec.database.primary_key.first().map(String::as_str) != Some(tenant_field) {
                return Err(field_error(
                    resource,
                    tenant_field,
                    source_path,
                    "tenant_data 的主键没有以租户字段开头",
                    "把 tenant_field 放到 database.primary_key 第一位",
                ));
            }
            for index in spec.database.indexes.iter().filter(|index| index.unique) {
                if !index.fields.iter().any(|field| field == tenant_field) {
                    return Err(ResourceError::new(
                        format!("唯一索引 `{}` 未包含租户字段", index.name),
                        format!("将 `{tenant_field}` 加入该唯一索引"),
                    )
                    .with_resource(resource)
                    .with_file(source_path));
                }
            }
        }
        StorageKind::ControlRow => {
            if spec.storage.tenant_field.is_some() {
                return Err(ResourceError::new(
                    "control_row 不应声明 tenant_field",
                    "删除 storage.tenant_field；租户数据请改用 tenant_data",
                )
                .with_resource(resource)
                .with_file(source_path));
            }
        }
    }
    Ok(())
}

pub(super) fn validate_generation_contract(
    resource: &str,
    source_path: &str,
    spec: &ResourceSpec,
    fields: &[FieldIr],
) -> Result<(), ResourceError> {
    validate_api_identity(resource, source_path, spec)?;
    validate_tenant_identity(resource, source_path, spec, fields)?;
    validate_managed_fields(resource, source_path, spec, fields)?;
    validate_default_sort(resource, source_path, fields)?;
    validate_id_generation(resource, source_path, spec, fields)?;
    Ok(())
}

fn validate_id_generation(
    resource: &str,
    source_path: &str,
    spec: &ResourceSpec,
    fields: &[FieldIr],
) -> Result<(), ResourceError> {
    if spec.database.id_generation == super::IdGeneration::Snowflake {
        return Ok(());
    }
    let id = fields
        .iter()
        .find(|field| field.name == "id")
        .expect("ID 已校验");
    if id.default.is_some() || id.usage.create || id.usage.update {
        return Err(field_error(
            resource,
            "id",
            source_path,
            "自增 ID 不能由表单或默认值写入",
            "将 id 设为服务管理字段，删除 default 与 create/update 用途",
        ));
    }
    let first_id_key = spec
        .database
        .primary_key
        .first()
        .is_some_and(|field| field == "id")
        || spec
            .database
            .indexes
            .iter()
            .any(|index| index.fields.first().is_some_and(|field| field == "id"));
    if !first_id_key {
        return Err(field_error(
            resource,
            "id",
            source_path,
            "MySQL 自增列必须是某个索引的首列",
            "显式增加以 id 开头的非唯一索引，保留 tenant_id 作为租户复合主键首列",
        ));
    }
    Ok(())
}

fn validate_api_identity(
    resource: &str,
    source_path: &str,
    spec: &ResourceSpec,
) -> Result<(), ResourceError> {
    let error = |message: &str, suggestion: &str| {
        ResourceError::new(message, suggestion)
            .with_resource(resource)
            .with_file(source_path)
    };
    if !matches!(spec.resource.module.as_str(), "system" | "business") {
        return Err(error(
            "flat_crud 仅支持 system 或 business 模块",
            "将业务资源放入 business 模块，并补齐真实 Workspace 编译验证",
        ));
    }
    if spec.resource.module == "business"
        && spec.storage.kind != StorageKind::TenantData
        && !spec.access.system_tenant_only
    {
        return Err(error(
            "控制库全局业务必须显式限制为系统租户",
            "全局资源设置 access.system_tenant_only=true；租户业务使用 tenant_data 和 [tenant_id, id] 主键",
        ));
    }
    let path_prefix = format!("/api/v1/{}/", spec.resource.module);
    if !spec.api.path.starts_with(&path_prefix)
        || spec.api.path.ends_with('/')
        || spec.api.path.contains("//")
        || spec.api.path.contains('{')
        || spec.api.path.contains('}')
    {
        return Err(error(
            "flat_crud API 路径必须使用资源模块且不含占位符",
            "使用 /api/v1/system/<resources> 或 /api/v1/business/<resources>，不要添加尾斜杠或路径参数",
        ));
    }

    Ok(())
}

fn validate_tenant_identity(
    resource: &str,
    source_path: &str,
    spec: &ResourceSpec,
    fields: &[FieldIr],
) -> Result<(), ResourceError> {
    let error = |message: &str, suggestion: &str| {
        ResourceError::new(message, suggestion)
            .with_resource(resource)
            .with_file(source_path)
    };
    let id = fields
        .iter()
        .find(|field| field.name == "id")
        .ok_or_else(|| {
            error(
                "flat_crud 缺少 id 字段",
                "声明非空 value_type=i64 或 u64 的 id",
            )
        })?;
    if !matches!(id.value_type, ValueType::I64 | ValueType::U64) || id.nullable {
        return Err(field_error(
            resource,
            "id",
            source_path,
            "flat_crud id 必须是非空 i64 或 u64",
            "将 id 设置为 value_type=i64 或 u64、nullable=false，使用字符串传输",
        ));
    }
    let expected_key: &[&str] = match spec.storage.kind {
        StorageKind::ControlRow => &["id"],
        StorageKind::TenantData => &["tenant_id", "id"],
    };
    if spec
        .database
        .primary_key
        .iter()
        .map(String::as_str)
        .ne(expected_key.iter().copied())
    {
        return Err(error(
            "flat_crud 主键超出 v1 安全生成范围",
            "control_row 使用 [id]；tenant_data 使用 [tenant_id, id]",
        ));
    }
    if spec.storage.kind == StorageKind::TenantData
        && spec.storage.tenant_field.as_deref() != Some("tenant_id")
    {
        return Err(error(
            "tenant_data 的 tenant_field 必须是 tenant_id",
            "设置 storage.tenant_field = \"tenant_id\" 并将其放在复合主键第一位",
        ));
    }
    if spec.access.system_tenant_only {
        if spec.storage.kind != StorageKind::ControlRow
            || spec.storage.configuration_versioned
            || fields.iter().any(|field| field.name == "tenant_id")
        {
            return Err(error(
                "全局资源必须是无 tenant_id 的控制库业务，不能启用租户配置版本",
                "租户业务使用 tenant_data；全局业务保留原表结构并关闭 configuration_versioned",
            ));
        }
        return Ok(());
    }
    let tenant = fields
        .iter()
        .find(|field| field.name == "tenant_id")
        .ok_or_else(|| {
            error(
                "flat_crud 缺少 tenant_id 字段",
                "声明非空 string tenant_id；该字段由服务管理",
            )
        })?;
    if tenant.value_type != ValueType::String || tenant.nullable {
        return Err(field_error(
            resource,
            "tenant_id",
            source_path,
            "tenant_id 必须是非空 string",
            "将 tenant_id 设置为 value_type=string、nullable=false",
        ));
    }
    for index in spec.database.indexes.iter().filter(|index| index.unique) {
        if !index.fields.iter().any(|field| field == "tenant_id") {
            return Err(error(
                &format!("唯一业务索引 `{}` 未包含 tenant_id", index.name),
                "把 tenant_id 加入唯一索引，避免跨租户冲突",
            ));
        }
        if index.fields.iter().all(|field| field == "tenant_id") {
            return Err(error(
                &format!("唯一索引 `{}` 没有业务字段", index.name),
                "唯一业务索引除 tenant_id 外至少声明一个业务字段",
            ));
        }
    }

    Ok(())
}

fn validate_managed_fields(
    resource: &str,
    source_path: &str,
    spec: &ResourceSpec,
    fields: &[FieldIr],
) -> Result<(), ResourceError> {
    let service_managed = managed_fields(resource, source_path, spec, fields)?;
    if let Some(owner) = &spec.access.owner_field {
        if spec.database.primary_key.contains(owner) {
            return Err(field_error(
                resource,
                owner,
                source_path,
                "owner_field 不能指向主键字段",
                "使用独立于主键的用户 ID 字段保存归属",
            ));
        }
        if spec
            .database
            .audit
            .as_ref()
            .is_some_and(|audit| audit.updated_by.as_ref() == Some(owner))
        {
            return Err(field_error(
                resource,
                owner,
                source_path,
                "owner_field 不能与 audit.updated_by 共用字段",
                "分别保存归属用户和最后修改人，避免编辑记录时转移归属",
            ));
        }
    }
    validate_revision_field(resource, source_path, spec, fields, &service_managed)?;
    for field in fields {
        let editable = field.usage.create || field.usage.update;
        if service_managed.contains(&field.name) && editable {
            return Err(field_error(
                resource,
                &field.name,
                source_path,
                "服务管理字段禁止 create/update",
                "关闭 usage.create/update，由 Service 写入租户、主键、软删和审计值",
            ));
        }
        if editable && !(field.usage.read || field.usage.list) {
            return Err(field_error(
                resource,
                &field.name,
                source_path,
                "表单字段未出现在 read/list 视图",
                "至少启用 usage.read 或 usage.list，确保编辑表单取得强类型原值",
            ));
        }
        if !field.nullable && field.usage.create_optional && field.default.is_none() {
            return Err(field_error(
                resource,
                &field.name,
                source_path,
                "非空 create_optional 字段缺少默认值",
                "声明类型正确且满足校验的 default，或取消 create_optional",
            ));
        }
        if !field.nullable
            && !field.usage.create
            && (!service_managed.contains(&field.name) || field.database_clock())
            && field.default.is_none()
            && !field.database_default()
        {
            return Err(field_error(
                resource,
                &field.name,
                source_path,
                "非空字段既不从 create 输入，也没有稳定默认值",
                "启用 usage.create、声明类型正确的 default 或受支持的 sql_default，或移入强类型 Service 扩展",
            ));
        }
    }
    Ok(())
}

fn validate_revision_field(
    resource: &str,
    source_path: &str,
    spec: &ResourceSpec,
    fields: &[FieldIr],
    service_managed: &BTreeSet<String>,
) -> Result<(), ResourceError> {
    let Some(name) = &spec.database.revision_field else {
        return Ok(());
    };
    let error = |field: &str, message: &str, suggestion: &str| {
        field_error(resource, field, source_path, message, suggestion)
    };
    if name != "revision" {
        return Err(error(
            name,
            "database.revision_field 只支持 revision",
            "将版本字段命名为 revision，并在 database.revision_field 中引用",
        ));
    }
    if spec.storage.kind != StorageKind::ControlRow
        || spec.access.system_tenant_only
        || spec.access.owner_field.is_none()
    {
        return Err(error(
            name,
            "database.revision_field 要求具备租户和归属行锁的控制库资源",
            "使用带 tenant_id 和 access.owner_field 的 control_row 资源",
        ));
    }
    if fields.iter().any(|field| field.name == "expected_revision") {
        return Err(error(
            "expected_revision",
            "expected_revision 已保留给版本保护的更新请求",
            "为业务字段选择其他名称",
        ));
    }
    if service_managed.contains(name) || spec.access.owner_field.as_ref() == Some(name) {
        return Err(error(
            name,
            "database.revision_field 引用了具有其他职责的字段",
            "声明独立的版本字段",
        ));
    }
    let field = fields.iter().find(|field| field.name == *name);
    if !field.is_some_and(|field| {
        field.value_type == ValueType::U64
            && field.wire_type == ValueType::String
            && !field.nullable
            && !field.usage.create
            && !field.usage.update
            && field.usage.read
            && field.usage.list
            && field.default.as_ref().and_then(toml::Value::as_integer) == Some(1)
    }) {
        return Err(error(
            name,
            "database.revision_field 必须引用默认值为 1 的非空只读 u64 字段",
            "声明 u64 字符串字段，设置 default = 1 与 read/list，关闭 create/update",
        ));
    }
    Ok(())
}

fn validate_default_sort(
    resource: &str,
    source_path: &str,
    fields: &[FieldIr],
) -> Result<(), ResourceError> {
    let default_sort = fields
        .iter()
        .filter(|field| field.usage.sort)
        .collect::<Vec<_>>();
    if default_sort.len() > 1 {
        let names = default_sort
            .iter()
            .map(|field| field.name.as_str())
            .collect::<Vec<_>>()
            .join("、");
        return Err(field_error(
            resource,
            &default_sort[1].name,
            source_path,
            format!("flat_crud v1 只能声明一个默认排序字段，当前为 {names}"),
            "只为一个字段保留 usage.sort=true；稳定次级 id 排序由 repository 自动追加",
        ));
    }
    Ok(())
}

fn managed_fields(
    resource: &str,
    source_path: &str,
    spec: &ResourceSpec,
    fields: &[FieldIr],
) -> Result<BTreeSet<String>, ResourceError> {
    let mut service_managed = BTreeSet::from(["id".to_owned(), "tenant_id".to_owned()]);
    if let Some(soft_delete) = &spec.database.soft_delete {
        service_managed.insert(soft_delete.field.clone());
    }
    let Some(audit) = &spec.database.audit else {
        return Ok(service_managed);
    };
    for audit_field in [&audit.created_at, &audit.updated_at] {
        let field = fields
            .iter()
            .find(|field| field.name == *audit_field)
            .expect("审计字段引用已校验");
        if field.value_type != ValueType::DateTime {
            return Err(field_error(
                resource,
                audit_field,
                source_path,
                "审计时间字段必须是 date_time",
                "将 created_at/updated_at 的 value_type 改为 date_time",
            ));
        }
    }
    for audit_field in [&audit.created_by, &audit.updated_by].into_iter().flatten() {
        let field = fields
            .iter()
            .find(|field| field.name == **audit_field)
            .expect("操作者审计字段引用已校验");
        if field.value_type != ValueType::I64 {
            return Err(field_error(
                resource,
                audit_field,
                source_path,
                "操作者审计字段必须是 i64",
                "将 created_by/updated_by 指向保存用户 ID 的 i64 字段",
            ));
        }
    }

    service_managed.extend([audit.created_at.clone(), audit.updated_at.clone()]);
    service_managed.extend(audit.created_by.iter().cloned());
    service_managed.extend(audit.updated_by.iter().cloned());
    Ok(service_managed)
}
