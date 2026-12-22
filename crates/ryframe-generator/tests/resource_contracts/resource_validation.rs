use std::{fs, path::PathBuf};

use ryframe_generator::{ResourceSpec, normalize_resource, render_resources};

#[test]
fn route_and_menu_keys_must_agree_before_generation() {
    let source = changed(
        &order_source(),
        "[route]\nkey = \"business.order\"",
        "[route]\nkey = \"SystemOrder\"",
    );
    let error = normalize(&source, "order").expect_err("不一致的路由键必须在生成前失败");
    assert!(error.contains("route.key 必须与 menu.key 一致"));
    normalize(&order_source(), "order").expect("使用同一资源键的 Order 清单必须有效");
}

fn fixture(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(name)
}

fn order_source() -> String {
    fs::read_to_string(fixture("tests/fixtures/order.toml")).expect("应读取 Order fixture")
}

fn post_source() -> String {
    fs::read_to_string(fixture("../../catalog/resources/post.toml")).expect("应读取 Post 清单")
}

fn normalize(source: &str, resource: &str) -> Result<ryframe_generator::ResourceIr, String> {
    let path = format!("catalog/resources/{resource}.toml");
    let spec = ResourceSpec::parse(source, &path).map_err(|error| error.to_string())?;
    normalize_resource(spec, path, "test-source-hash").map_err(|error| error.to_string())
}

fn changed(source: &str, from: &str, to: &str) -> String {
    assert!(source.contains(from), "测试替换源不存在：{from}");
    source.replacen(from, to, 1)
}

#[test]
fn string_filter_can_select_exact_matching_explicitly() {
    let source = changed(
        &order_source(),
        "list = true\nfilter = true\n\n[fields.validation]\nrequired = true\nmin_length = 1",
        "list = true\nfilter = true\nfilter_exact = true\n\n[fields.validation]\nrequired = true\nmin_length = 1",
    );
    let order = normalize(&source, "order").expect("字符串字段应支持精确筛选");
    let generated = render_resources(&[order]).expect("精确筛选资源应生成");
    let repository = generated
        .assets
        .iter()
        .find(|asset| asset.path.ends_with("order/repository.rs"))
        .expect("应生成数据库仓储")
        .content
        .as_str();
    assert!(repository.contains("entity::Column::Name.eq(value)"));
    assert!(!repository.contains("entity::Column::Name.contains(value)"));

    let invalid = changed(
        &order_source(),
        "read = true\nlist = true\nsort = true",
        "read = true\nlist = true\nfilter_exact = true\nsort = true",
    );
    let error = normalize(&invalid, "order").expect_err("非筛选字段不得声明精确筛选");
    assert!(error.contains("filter_exact 只能用于筛选字段"));
}

#[test]
fn editable_widgets_must_match_value_types_and_patterns_fail_before_rendering() {
    let source = order_source();
    let textarea = changed(
        &source,
        "name = \"name\"\nvalue_type = \"string\"\norder = 30\nwidget = \"text\"",
        "name = \"name\"\nvalue_type = \"string\"\norder = 30\nwidget = \"textarea\"",
    );
    let order = normalize(&textarea, "order").expect("可编辑 textarea 应生成标准表单");
    let field = order
        .fields
        .iter()
        .find(|field| field.name == "name")
        .unwrap();
    assert!(matches!(
        field.widget,
        ryframe_generator::resource::WidgetIr::Textarea
    ));

    let mismatched = changed(
        &source,
        "name = \"name\"\nvalue_type = \"string\"\norder = 30\nwidget = \"text\"",
        "name = \"name\"\nvalue_type = \"string\"\norder = 30\nwidget = \"switch\"",
    );
    let error = normalize(&mismatched, "order").expect_err("控件与字段类型不匹配必须被拒绝");
    assert!(error.contains("字段 name"));
    assert!(error.contains("控件 Switch 与 value_type=String 不匹配"));

    let pattern = changed(
        &source,
        "min_length = 1\nmax_length = 100",
        "min_length = 1\nmax_length = 100\npattern = \"^[a-z]+$\"",
    );
    let error = normalize(&pattern, "order").expect_err("未生成的 pattern 必须被拒绝");
    assert!(error.contains("validation.pattern"));
    assert!(error.contains("强类型 DTO"));
}

const COMMON_FORM_FIELDS: &str = r#"
[[fields]]
name = "enabled"
value_type = "bool"
order = 35
default = false
widget = "switch"

[fields.usage]
create = true
update = true
read = true
list = true

[fields.labels]
zh_cn = "启用"
en = "Enabled"

[[fields]]
name = "due_on"
value_type = "date"
order = 45
nullable = true
widget = "date"

[fields.usage]
create = true
update = true
read = true
list = true

[fields.labels]
zh_cn = "到期日"
en = "Due on"

[[fields]]
name = "happens_at"
value_type = "date_time"
order = 47
nullable = true
widget = "date_time"

[fields.usage]
create = true
update = true
read = true
list = true

[fields.labels]
zh_cn = "发生时间"
en = "Happens at"

[[fields]]
name = "amount"
value_type = "decimal"
sql_type = "DECIMAL(20,6)"
order = 48
nullable = true
widget = "text"

[fields.usage]
create = true
update = true
read = true
list = true

[fields.labels]
zh_cn = "金额"
en = "Amount"

[[fields]]
name = "metadata"
value_type = "json"
order = 49
nullable = true
widget = "json"

[fields.usage]
create = true
update = true
read = true
list = true

[fields.labels]
zh_cn = "元数据"
en = "Metadata"

[[fields]]
name = "note"
value_type = "string"
order = 51
nullable = true
widget = "textarea"

[fields.usage]
create = true
update = true
read = true
list = true

[fields.labels]
zh_cn = "说明"
en = "Note"

[api]"#;

#[test]
fn common_form_types_validate_widgets_and_reject_json_filters() {
    let fields = COMMON_FORM_FIELDS;
    let source = changed(&order_source(), "[api]", fields);
    let resource = normalize(&source, "order").expect("常见表单类型应通过资源校验");
    let widgets = resource
        .fields
        .iter()
        .map(|field| (field.name.as_str(), field.widget))
        .collect::<std::collections::BTreeMap<_, _>>();
    for (name, expected) in [
        ("enabled", ryframe_generator::resource::WidgetIr::Switch),
        ("due_on", ryframe_generator::resource::WidgetIr::Date),
        (
            "happens_at",
            ryframe_generator::resource::WidgetIr::DateTime,
        ),
        ("amount", ryframe_generator::resource::WidgetIr::Text),
        ("metadata", ryframe_generator::resource::WidgetIr::Json),
        ("note", ryframe_generator::resource::WidgetIr::Textarea),
    ] {
        assert_eq!(widgets[name], expected, "{name}");
    }

    let filtered_json = changed(
        fields,
        "list = true\n\n[fields.labels]\nzh_cn = \"元数据\"",
        "list = true\nfilter = true\n\n[fields.labels]\nzh_cn = \"元数据\"",
    );
    let invalid = changed(&order_source(), "[api]", &filtered_json);
    let error = normalize(&invalid, "order").expect_err("JSON 筛选必须显式拒绝");
    assert!(error.contains("字段 metadata"));
    assert!(error.contains("JSON 字段不支持标准 FlatCrud 查询参数筛选"));
}

#[test]
fn defaults_soft_delete_and_enum_keys_are_strictly_typed() {
    let order = order_source();
    let wrong_default = changed(&order, "default = 1", "default = \"1\"");
    let error = normalize(&wrong_default, "order").expect_err("i32 默认值不得使用字符串");
    assert!(error.contains("字段 status"));
    assert!(error.contains("value_type=I32"));

    let wrong_soft_delete = changed(&order, "active = 0", "active = \"0\"");
    let error = normalize(&wrong_soft_delete, "order").expect_err("软删值必须同字段类型");
    assert!(error.contains("字段 del_flag"));
    assert!(error.contains("soft_delete.active"));

    let wrong_enum_key = changed(
        &order,
        "[fields.enum_values.\"0\"]",
        "[fields.enum_values.\"zero\"]",
    );
    let error = normalize(&wrong_enum_key, "order").expect_err("数字枚举键不得退化成字符串");
    assert!(error.contains("字段 status"));
    assert!(error.contains("枚举键 `zero`"));

    let post = post_source();
    let outside_enum = changed(&post, "default = \"1\"", "default = \"9\"");
    let error = normalize(&outside_enum, "post").expect_err("默认值必须属于有限枚举");
    assert!(error.contains("字段 status"));
    assert!(error.contains("不在 enum_values"));

    let decimal = changed(
        &order,
        "name = \"name\"\nvalue_type = \"string\"",
        "name = \"name\"\nvalue_type = \"decimal\"",
    );
    let error = normalize(&decimal, "order")
        .expect_err("Decimal 缺少明确 SQL 精度必须在 normalize 阶段失败");
    assert!(error.contains("字段 name"));
    assert!(error.contains("DECIMAL(p,s)"));
}

#[test]
fn v1_structural_assumptions_are_manifest_errors_not_renderer_panics() {
    let source = order_source();
    let cases = [
        (
            changed(&source, "module = \"system\"", "module = \"inventory\""),
            "仅支持 system 或 business 模块",
        ),
        (
            changed(
                &source,
                "path = \"/api/v1/system/orders\"",
                "path = \"/api/v1/orders\"",
            ),
            "/api/v1/system/<resources>",
        ),
        (
            changed(
                &source,
                "path = \"/api/v1/system/orders\"",
                "path = \"/api/v1/system/orders/{id}\"",
            ),
            "不含占位符",
        ),
        (
            changed(
                &source,
                "primary_key = [\"tenant_id\", \"id\"]",
                "primary_key = [\"id\", \"tenant_id\"]",
            ),
            "租户字段开头",
        ),
        (
            changed(
                &source,
                "name = \"id\"\nvalue_type = \"i64\"\nwire_type = \"string\"",
                "name = \"id\"\nvalue_type = \"i32\"",
            ),
            "id 必须是非空 i64",
        ),
        (
            changed(
                &source,
                "fields = [\"tenant_id\", \"name\"]",
                "fields = [\"name\"]",
            ),
            "未包含租户字段",
        ),
    ];
    for (invalid, expected) in cases {
        let error = normalize(&invalid, "order").expect_err("结构前提必须在 IR 拒绝");
        assert!(error.contains(expected), "错误未包含 {expected}: {error}");
        assert!(error.contains("catalog/resources/order.toml"));
    }
}

#[test]
fn frontend_extension_page_is_a_safe_static_vue_module() {
    let source = post_source();
    let unsafe_path = changed(
        &source,
        "page = \"@/views/system/post/index.vue\"",
        "page = \"@/views/../secret.vue\"",
    );
    let error = normalize(&unsafe_path, "post").expect_err("页面路径不得逃出 views");
    assert!(error.contains("frontend 扩展页面路径"));
    assert!(error.contains("catalog/resources/post.toml"));

    let non_string = changed(
        &source,
        "page = \"@/views/system/post/index.vue\"",
        "page = true",
    );
    let error = normalize(&non_string, "post").expect_err("页面路径必须是字符串");
    assert!(error.contains("必须是字符串"));
}

#[test]
fn service_managed_and_form_view_contracts_are_explicit() {
    let order = order_source();
    let editable_tenant = changed(
        &order,
        "name = \"tenant_id\"\nvalue_type = \"string\"\norder = 10\nwidget = \"hidden\"\n\n[fields.usage]\nread = true\nfilter = true",
        "name = \"tenant_id\"\nvalue_type = \"string\"\norder = 10\nwidget = \"text\"\n\n[fields.usage]\ncreate = true\nread = true\nfilter = true",
    );
    let error = normalize(&editable_tenant, "order").expect_err("tenant_id 不得来自表单");
    assert!(error.contains("服务管理字段"));
    assert!(error.contains("字段 tenant_id"));

    let wrong_audit_type = changed(
        &order,
        "name = \"created_at\"\nvalue_type = \"date_time\"",
        "name = \"created_at\"\nvalue_type = \"string\"",
    );
    let error = normalize(&wrong_audit_type, "order").expect_err("审计时间类型必须固定");
    assert!(error.contains("字段 created_at"));
    assert!(error.contains("date_time"));

    let created_by = changed(
        &order,
        "created_at = \"created_at\"\nupdated_at = \"updated_at\"",
        "created_at = \"created_at\"\ncreated_by = \"name\"\nupdated_at = \"updated_at\"",
    );
    let error = normalize(&created_by, "order").expect_err("操作者字段必须保存 i64 用户 ID");
    assert!(error.contains("操作者审计字段必须是 i64"));

    let post = post_source();
    let no_default = changed(
        &post,
        "default = \"1\"\nwidget = \"select\"",
        "widget = \"select\"",
    );
    let error = normalize(&no_default, "post").expect_err("非空 update-only 字段需要默认值");
    assert!(error.contains("字段 status"));
    assert!(error.contains("稳定默认值"));

    let no_view = changed(
        &post,
        "create = true\nread = true\nlist = true\nfilter = true",
        "create = true\nfilter = true",
    );
    let error = normalize(&no_view, "post").expect_err("表单字段必须存在于强类型视图");
    assert!(error.contains("字段 code"));
    assert!(error.contains("read/list"));
}

#[test]
fn extended_manifest_contracts_validate_and_render_exact_runtime_behavior() {
    let aliased = changed(
        &order_source(),
        "name = \"name\"\nvalue_type = \"string\"",
        "name = \"name\"\ncolumn = \"order_name\"\nvalue_type = \"string\"",
    );
    let order = normalize(&aliased, "order").expect("安全列别名应通过");
    let original = normalize(&order_source(), "order").expect("原始 Order 应有效");
    assert_ne!(
        order.schema_hash, original.schema_hash,
        "列别名必须进入 schema hash"
    );
    let generated = render_resources(&[order]).expect("列别名资源应生成");
    let content = |suffix: &str| {
        generated
            .assets
            .iter()
            .find(|asset| asset.path.ends_with(suffix))
            .unwrap_or_else(|| panic!("缺少生成资产 {suffix}"))
            .content
            .as_str()
    };
    assert!(content("order/entity.rs").contains("column_name = \"order_name\""));
    assert!(content("order/migration.rs").contains("`order_name` VARCHAR(100)"));
    assert!(content("order/migration.rs").contains("(`tenant_id`, `order_name`)"));

    let duplicate = changed(
        &aliased,
        "name = \"status\"\nvalue_type = \"i32\"",
        "name = \"status\"\ncolumn = \"order_name\"\nvalue_type = \"i32\"",
    );
    assert!(
        normalize(&duplicate, "order")
            .unwrap_err()
            .contains("数据库列名 `order_name` 重复")
    );
    let unsafe_alias = changed(&aliased, "column = \"order_name\"", "column = \"bad-name\"");
    assert!(
        normalize(&unsafe_alias, "order")
            .unwrap_err()
            .contains("不是安全标识符")
    );

    let bytes = changed(
        &post_source(),
        "min_length = 1\nmax_length = 64",
        "min_length = 1\nmax_length = 64\nmin_utf8_bytes = 2\nmax_utf8_bytes = 128",
    );
    let post = normalize(&bytes, "post").expect("UTF-8 字节约束应通过");
    let generated = render_resources(&[post]).expect("UTF-8 字节约束应生成");
    let dto = generated
        .assets
        .iter()
        .find(|asset| asset.path.ends_with("post/dto.rs"))
        .unwrap()
        .content
        .as_str();
    assert!(dto.contains("pub const NAME_MIN_UTF8_BYTES: usize = 2;"));
    assert!(dto.contains("pub const NAME_MAX_UTF8_BYTES: usize = 128;"));
    assert!(dto.contains("value.len()"));
    assert!(dto.contains("custom(function = \"validate_name_utf8_bytes\")"));
    assert!(dto.contains("!(NAME_MIN_UTF8_BYTES..=NAME_MAX_UTF8_BYTES).contains(&bytes)"));
    assert!(dto.contains("#[schema(min_length = 2, max_length = 128)]"));

    let invalid_bytes = changed(&bytes, "min_utf8_bytes = 2", "min_utf8_bytes = 129");
    assert!(
        normalize(&invalid_bytes, "post")
            .unwrap_err()
            .contains("min_utf8_bytes 大于")
    );
    let invalid_sort = changed(&post_source(), "sort = true", "sort_desc = true");
    assert!(
        normalize(&invalid_sort, "post")
            .unwrap_err()
            .contains("sort_desc 只能用于")
    );
}

fn order_with_distinct_owner_and_update_actor() -> String {
    let actor_fields = r#"[[fields]]
name = "created_by"
value_type = "i64"
order = 45
nullable = true
widget = "hidden"

[fields.usage]
read = true
list = true

[fields.labels]
zh_cn = "创建人"
en = "Created by"

[[fields]]
name = "updated_by"
value_type = "i64"
order = 46
nullable = true
widget = "hidden"

[fields.usage]
read = true
list = true

[fields.labels]
zh_cn = "最后修改人"
en = "Updated by"

"#;
    let source = changed(
        &order_source(),
        "created_at = \"created_at\"\nupdated_at = \"updated_at\"",
        "created_at = \"created_at\"\ncreated_by = \"created_by\"\nupdated_at = \"updated_at\"\nupdated_by = \"updated_by\"",
    );
    let source = changed(
        &source,
        "[[fields]]\nname = \"created_at\"",
        &format!("{actor_fields}[[fields]]\nname = \"created_at\""),
    );
    changed(
        &source,
        "capability = \"business.order\"",
        "capability = \"business.order\"\nowner_field = \"created_by\"",
    )
}

#[test]
fn resource_manifest_rejects_an_owner_that_would_be_overwritten() {
    let source = order_with_distinct_owner_and_update_actor();
    let primary = changed(
        &source,
        "owner_field = \"created_by\"",
        "owner_field = \"id\"",
    );
    let editor = changed(
        &source,
        "updated_by = \"updated_by\"",
        "updated_by = \"created_by\"",
    );
    for (manifest, conflict) in [(primary, "主键"), (editor, "audit.updated_by")] {
        let error = normalize(&manifest, "order").unwrap_err();
        assert!(
            error.contains("owner_field") && error.contains(conflict),
            "{error}"
        );
    }
}

#[test]
fn ownership_sort_audit_and_unversioned_control_are_generated_consistently() {
    let source = order_with_distinct_owner_and_update_actor();
    let source = changed(&source, "sort = true", "sort = true\nsort_desc = true");
    let order = normalize(&source, "order").expect("数据范围与操作者审计应通过");
    let generated = render_resources(&[order]).expect("扩展契约应生成");
    let content = |suffix: &str| {
        generated
            .assets
            .iter()
            .find(|asset| asset.path.ends_with(suffix))
            .unwrap()
            .content
            .as_str()
    };
    assert!(content("order/model.rs").contains("pub data_scope: &'a DataScopeContextRef<'a>"));
    assert!(!content("order/model.rs").contains("#[derive(Clone, Copy, Debug, Default)]"));
    assert!(content("order/service.rs").contains("let data_scope = actor.data_scope_context()"));
    assert!(content("order/service.rs").contains("created_by: Some(actor.user_id)"));
    assert!(content("order/service.rs").contains("updated_by: Some(actor.user_id)"));
    assert!(content("order/service.rs").contains("record.updated_by = Some(actor.user_id)"));
    assert!(!content("order/service.rs").contains("record.created_by ="));
    assert!(content("order/repository.rs").contains("owner_id_condition"));
    assert!(content("order/repository.rs").contains("order_by_desc(entity::Column::Id)"));
    assert!(content("order/fake.rs").contains("is_some_and"));
    assert!(content("order/fake.rs").contains("owner_visible"));
    assert!(content("order/fake.rs").contains("filter.data_scope"));
    assert!(content("order/fake.rs").contains("pub fn set_owner_department"));
    assert!(content("order/fake.rs").contains("ancestors.contains(&dept_id)"));
    assert!(content("order/fake.rs").contains("scope.custom_dept_ids.contains(&dept_id)"));
    assert!(content("order/fake.rs").contains("std::cmp::Reverse(record.id)"));

    let unversioned = changed(
        &post_source(),
        "kind = \"control_row\"",
        "kind = \"control_row\"\nconfiguration_versioned = false",
    );
    let post = normalize(&unversioned, "post").expect("控制库资源应允许关闭配置版本");
    let generated = render_resources(&[post]).expect("不参与配置版本的资源应生成");
    for suffix in [
        "post/service.rs",
        "post/port.rs",
        "post/repository.rs",
        "post/fake.rs",
    ] {
        let content = generated
            .assets
            .iter()
            .find(|asset| asset.path.ends_with(suffix))
            .unwrap()
            .content
            .as_str();
        assert!(
            !content.contains("lock_configuration"),
            "{suffix} 不应生成版本锁"
        );
        assert!(
            !content.contains("increment_configuration_version"),
            "{suffix} 不应递增版本"
        );
    }
}

#[test]
fn post_fixture_handles_two_schema_edits_and_repeat_render_without_drift() {
    let original = post_source();
    let added = changed(
        &original,
        "[[fields]]\nname = \"del_flag\"",
        "[[fields]]\nname = \"description\"\nvalue_type = \"string\"\norder = 75\nnullable = true\nwidget = \"hidden\"\n\n[fields.usage]\nread = true\n\n[fields.validation]\nmax_length = 256\n\n[fields.labels]\nzh_cn = \"说明\"\nen = \"Description\"\n\n[[fields]]\nname = \"del_flag\"",
    );
    let added = changed(&added, "order = 80", "order = 81");
    let validation_changed = changed(&added, "max_length = 64", "max_length = 80");
    let first = render_resources(&[normalize(&added, "post").expect("字段增加演练应通过")])
        .expect("字段增加应生成");
    let second =
        render_resources(&[normalize(&validation_changed, "post").expect("校验变化演练应通过")])
            .expect("校验变化应生成");
    let repeated =
        render_resources(&[normalize(&validation_changed, "post").expect("重复演练应通过")])
            .expect("重复生成应成功");
    assert_ne!(first.assets, second.assets, "校验变化必须反映到生成结果");
    assert_eq!(second.assets, repeated.assets, "相同清单重复生成必须零差异");
}

#[test]
fn generated_dto_validates_nonempty_strings_and_finite_enums() {
    let source = changed(
        &post_source(),
        "min_length = 1\nmax_length = 64",
        "max_length = 64",
    );
    let post = normalize(&source, "post").expect("缺省 min_length 的 required String 仍应可生成");
    let generated = render_resources(&[post]).expect("Post 应生成");
    let dto = generated
        .assets
        .iter()
        .find(|asset| asset.path.ends_with("post/dto.rs"))
        .expect("应生成 Post DTO")
        .content
        .as_str();
    assert!(dto.contains("length(min = 1, max = 64)"));
    assert!(dto.contains("fn validate_status_enum(value: &str)"));
    assert!(dto.contains("custom(function = \"validate_status_enum\")"));
    assert!(dto.contains("invalid_status"));
}

#[test]
fn mutable_control_unique_fields_exclude_the_current_record_on_update() {
    let source = changed(
        &post_source(),
        "create = true\nread = true\nlist = true\nfilter = true",
        "create = true\nupdate = true\nread = true\nlist = true\nfilter = true",
    );
    let post = normalize(&source, "post").expect("可变唯一字段清单应有效");
    let generated = render_resources(&[post]).expect("应生成可变唯一字段切片");
    let content = |suffix: &str| {
        generated
            .assets
            .iter()
            .find(|asset| asset.path.ends_with(suffix))
            .unwrap_or_else(|| panic!("缺少生成资产 {suffix}"))
            .content
            .as_str()
    };
    assert!(
        content("post/service.rs")
            .contains("find_by_code_for_update(tenant_id, &record.code, Some(id))")
    );
    assert!(content("post/port.rs").contains("exclude_id: Option<i64>"));
    assert!(
        content("post/repository.rs")
            .contains("select = select.filter(entity::Column::Id.ne(exclude_id))")
    );
}

#[test]
fn access_catalog_contains_lossless_menu_labels_and_named_extension_permissions() {
    let post = normalize(&post_source(), "post").expect("Post 清单应有效");
    let expected_menu_order = i64::from(post.menu.order);
    assert_eq!(
        post.extension_permissions.get("export").map(String::as_str),
        Some("system:post:export")
    );
    let generated = render_resources(&[post]).expect("Post 应生成");
    let access = generated
        .assets
        .iter()
        .find(|asset| asset.path == "catalog/access.generated.toml")
        .expect("应生成权限目录")
        .content
        .as_str();
    let value = toml::from_str::<toml::Value>(access).expect("权限目录应是有效 TOML");
    let post = &value["resources"][0];
    assert_eq!(value["version"].as_integer(), Some(1));
    assert_eq!(post["labels"]["zh_cn"].as_str(), Some("岗位"));
    assert_eq!(post["menu"]["parent"].as_str(), Some("system"));
    assert_eq!(
        post["menu"]["order"].as_integer(),
        Some(expected_menu_order)
    );
    assert_eq!(
        post["extension_permissions"]["export"].as_str(),
        Some("system:post:export")
    );

    let invalid = changed(
        &post_source(),
        "export_permission = \"system:post:export\"",
        "export_permission = 7",
    );
    let error = normalize(&invalid, "post").expect_err("扩展权限必须严格为权限字符串");
    assert!(error.contains("export_permission"));
    assert!(error.contains("必须是字符串"));

    let order = normalize(&order_source(), "order").expect("Order 清单应有效");
    let generated = render_resources(&[order]).expect("Order 应生成");
    let access = generated
        .assets
        .iter()
        .find(|asset| asset.path == "catalog/access.generated.toml")
        .expect("Order 应生成权限目录")
        .content
        .as_str();
    let access = toml::from_str::<toml::Value>(access).expect("权限目录应是有效 TOML");
    assert_eq!(
        access["resources"][0]["menu"]["icon"].as_str(),
        Some("monitor")
    );
    let openapi = generated
        .assets
        .iter()
        .find(|asset| asset.path.ends_with("order/openapi.rs"))
        .expect("应生成 Order OpenAPI")
        .content
        .as_str();
    assert!(openapi.contains("\"extension_permissions\": {}"));
}

#[test]
fn permissions_use_three_strict_kebab_case_segments() {
    let source = order_source()
        .replacen("name = \"order\"", "name = \"work_order\"", 1)
        .replace("system:order:", "system:work-order:");
    normalize(&source, "work_order").expect("snake_case 资源可显式使用 kebab-case 权限段");

    let invalid = source.replace("system:work-order:list", "system:work_order:list");
    let error = normalize(&invalid, "work_order").expect_err("权限值不得包含下划线");
    assert!(error.contains("权限标识格式无效"));
    assert!(error.contains("kebab-case"));
}

#[test]
fn only_one_default_sort_field_is_allowed() {
    let source = changed(
        &order_source(),
        "create = true\nupdate = true\nread = true\nlist = true\nfilter = true",
        "create = true\nupdate = true\nread = true\nlist = true\nfilter = true\nsort = true",
    );
    let error = normalize(&source, "order").expect_err("多个默认排序字段必须在 IR 阶段拒绝");
    assert!(error.contains("资源 order"));
    assert!(error.contains("字段 name"));
    assert!(error.contains("只能声明一个默认排序字段"));
    assert!(error.contains("catalog/resources/order.toml"));
    assert!(error.contains("只为一个字段保留 usage.sort=true"));
}

#[test]
fn schema_revision_uses_the_append_migration_name_format() {
    let source = changed(
        &order_source(),
        "bootstrap_migration = true",
        "bootstrap_migration = true\nschema_revision = \"order_v2\"",
    );
    let error = normalize(&source, "order").expect_err("任意 revision 名不得进入 ownership");
    assert!(error.contains("schema_revision `order_v2`"));
    assert!(error.contains("mYYYYMMDD_HHMMSS_name"));
}
