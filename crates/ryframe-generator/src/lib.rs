pub mod business;
pub mod command;
pub mod import;
pub mod naming;
pub mod resource;

/// 生成器版本号；生成边界或端口签名变化时递增。
pub const GENERATOR_VERSION: &str = "1.3.0";

pub use resource::{
    AccessSpec, ApiSpec, AssetRoot, AuditSpec, DatabaseSpec, EnumValueSpec, ExplainNode,
    ExtensionSpec, FieldSpec, FieldUsageSpec, ForeignKeySpec, GeneratedAsset, GeneratedCatalog,
    IdGeneration, IndexSpec, LabelsSpec, MenuSpec, OperationSpec, OwnershipEntry,
    OwnershipManifest, PermissionSpec, PlanAction, PlannedAsset, PreparedNamedResource, RelationIr,
    RelationKind, RelationSpec, ResourceAssetPlan, ResourceError, ResourceExplanation,
    ResourceIdentitySpec, ResourceIr, ResourceProfile, ResourceSpec, ResourceWorkspace, RouteSpec,
    SafeWriteReport, SoftDeleteSpec, StorageKind, StorageSpec, ValidationSpec, ValueType,
    WidgetSpec, load_resource, normalize_resource, plan_all_resource_changes, plan_resource_assets,
    plan_resource_changes, render_frontend_assets, render_resources,
    render_resources_with_frontend, write_resource, write_resources,
};
