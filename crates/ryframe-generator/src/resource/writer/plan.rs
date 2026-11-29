use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
};

use super::{
    AssetRoot, GeneratedAsset, GeneratedCatalog, MANIFEST_PATH, OwnershipManifest, PlanAction,
    PlannedAsset, ResourceAssetPlan, ResourceError, ResourceIr, ResourceWorkspace, desired_entries,
    load_manifest, load_manifest_snapshot, manifests_equal, preserve_unrequested_entries, schema,
    scoped_manifest, scoped_workspace, target_path, validate_workspace, verify_no_resource_removal,
    verify_owned_files, verify_unselected_resource_sources,
};

/// 保留由指定工作区完整渲染的目录，供同一次命名预览或检查消费。
pub struct PreparedNamedResource<'a> {
    catalog: GeneratedCatalog,
    resource: &'a str,
    backend_root: PathBuf,
    render_directory: PathBuf,
}

impl<'a> PreparedNamedResource<'a> {
    /// 先完整渲染所有输入清单并校验资产。
    pub fn render(
        resources: &[ResourceIr],
        resource: &'a str,
        workspace: ResourceWorkspace<'_>,
    ) -> Result<Self, ResourceError> {
        let render_directory = current_render_directory()?;
        let backend_root = if workspace.backend_root.is_absolute() {
            workspace.backend_root.to_path_buf()
        } else {
            std::path::absolute(workspace.backend_root).map_err(|error| {
                ResourceError::file(
                    workspace.backend_root,
                    format!("无法解析后端路径：{error}"),
                    "核对后端 Cargo 工作区目录",
                )
            })?
        };
        let catalog = match workspace.frontend_root {
            Some(frontend) => {
                super::super::render_resources_with_frontend(&backend_root, resources, frontend)?
            }
            None => super::super::render_resources(resources)?,
        };
        Ok(Self {
            catalog,
            resource,
            backend_root,
            render_directory,
        })
    }

    /// 生成只读命名计划；受管资源未覆盖全目录时继续渲染实际子集。
    pub fn plan(self) -> Result<ResourceAssetPlan, ResourceError> {
        let Self {
            catalog,
            resource,
            backend_root,
            render_directory,
        } = self;
        if current_render_directory()? != render_directory {
            return Err(ResourceError::new(
                "资源完整渲染后当前目录已变化",
                "在同一当前目录重新准备并生成命名计划",
            ));
        }
        let workspace = scoped_workspace(
            &catalog,
            ResourceWorkspace {
                backend_root: &backend_root,
                frontend_root: catalog.frontend_renderer.as_deref(),
            },
        )?;
        validate_workspace(workspace)?;
        let (full_manifest, manifest_bytes) =
            load_manifest_snapshot(&workspace.backend_root.join(MANIFEST_PATH))?;
        let manifest = scoped_manifest(&catalog, &full_manifest);
        let desired = plan_selected_assets(
            &catalog,
            resource,
            &manifest,
            workspace,
            CatalogAssets::ReuseComplete,
        )?;
        named_change_plan(
            &catalog,
            resource,
            workspace,
            &full_manifest,
            &manifest,
            manifest_bytes,
            desired,
        )
    }
}

fn current_render_directory() -> Result<PathBuf, ResourceError> {
    std::env::current_dir().map_err(|error| {
        ResourceError::new(
            format!("无法读取资源渲染的当前目录：{error}"),
            "进入有效的工作区目录后重新生成命名计划",
        )
    })
}

enum CatalogAssets {
    RenderSelection,
    ReuseComplete,
}

/// 计算单个资源本次会新增或更新的资产。
///
/// 聚合入口只包含 ownership 中已经受管的资源与本次资源；未选择且尚未受管的清单
/// 不会因为生成另一个资源而进入正式代码。
pub fn plan_resource_assets(
    catalog: &GeneratedCatalog,
    resource: &str,
    workspace: ResourceWorkspace<'_>,
) -> Result<Vec<GeneratedAsset>, ResourceError> {
    let workspace = scoped_workspace(catalog, workspace)?;
    validate_workspace(workspace)?;
    let manifest = load_manifest(&workspace.backend_root.join(MANIFEST_PATH))?;
    let manifest = scoped_manifest(catalog, &manifest);
    plan_selected_assets(
        catalog,
        resource,
        &manifest,
        workspace,
        CatalogAssets::RenderSelection,
    )
}

fn plan_selected_assets(
    catalog: &GeneratedCatalog,
    resource: &str,
    manifest: &OwnershipManifest,
    workspace: ResourceWorkspace<'_>,
    selection: CatalogAssets,
) -> Result<Vec<GeneratedAsset>, ResourceError> {
    verify_owned_files(manifest, workspace)?;
    verify_unselected_resource_sources(catalog, resource, manifest)?;
    schema::validate_evolution(catalog, manifest, workspace)?;
    let assets = select_catalog_assets(
        catalog,
        resource,
        manifest,
        workspace.backend_root,
        selection,
    )?;
    schema::preserve_initial_migrations(assets, manifest, workspace, false)
}

/// 计算预览需要展示的新增、更新、删除与未变化资产。
pub fn plan_resource_changes(
    catalog: &GeneratedCatalog,
    resource: &str,
    workspace: ResourceWorkspace<'_>,
) -> Result<ResourceAssetPlan, ResourceError> {
    let workspace = scoped_workspace(catalog, workspace)?;
    let desired = plan_resource_assets(catalog, resource, workspace)?;
    let (full_manifest, manifest_bytes) =
        load_manifest_snapshot(&workspace.backend_root.join(MANIFEST_PATH))?;
    let manifest = scoped_manifest(catalog, &full_manifest);
    named_change_plan(
        catalog,
        resource,
        workspace,
        &full_manifest,
        &manifest,
        manifest_bytes,
        desired,
    )
}

fn named_change_plan(
    catalog: &GeneratedCatalog,
    resource: &str,
    workspace: ResourceWorkspace<'_>,
    full_manifest: &OwnershipManifest,
    manifest: &OwnershipManifest,
    manifest_bytes: Option<Vec<u8>>,
    desired: Vec<GeneratedAsset>,
) -> Result<ResourceAssetPlan, ResourceError> {
    let mut effective = desired.clone();
    include_unselected_assets(&mut effective, resource, manifest, workspace)?;
    effective.sort_by(|left, right| left.root.cmp(&right.root).then(left.path.cmp(&right.path)));
    let old_by_path = manifest
        .entries
        .iter()
        .map(|entry| ((entry.root, entry.path.as_str()), entry))
        .collect::<BTreeMap<_, _>>();
    let desired_paths = desired
        .iter()
        .map(|asset| (asset.root, asset.path.clone()))
        .collect::<BTreeSet<_>>();
    let mut assets = Vec::new();

    for asset in desired {
        let target = target_path(workspace, asset.root, &asset.path)?;
        let before = match old_by_path.get(&(asset.root, asset.path.as_str())) {
            Some(_) => fs::read_to_string(&target).map_err(|error| {
                ResourceError::file(
                    &target,
                    format!("无法读取已有生成文件：{error}"),
                    "从版本控制恢复受管文件后重试",
                )
                .with_resource(&asset.resource)
            })?,
            None if target.exists() => {
                return Err(ResourceError::new(
                    "目标文件已经存在，但不属于当前生成器",
                    "移动该文件，或确认内容后由人工删除；生成器不会覆盖未受管文件",
                )
                .with_resource(&asset.resource)
                .with_file(target.to_string_lossy()));
            }
            None => String::new(),
        };
        let action = if !old_by_path.contains_key(&(asset.root, asset.path.as_str())) {
            PlanAction::Create
        } else if before == asset.content {
            PlanAction::Unchanged
        } else {
            PlanAction::Update
        };
        assets.push(PlannedAsset {
            resource: asset.resource,
            root: asset.root,
            path: asset.path,
            action,
            before,
            after: asset.content,
        });
    }
    for entry in manifest.entries.iter().filter(|entry| {
        (entry.resource == resource || entry.resource == "__catalog__")
            && !desired_paths.contains(&(entry.root, entry.path.clone()))
    }) {
        let target = target_path(workspace, entry.root, &entry.path)?;
        let before = fs::read_to_string(&target).map_err(|error| {
            ResourceError::file(
                &target,
                format!("无法读取待删除生成文件：{error}"),
                "从版本控制恢复受管文件后重试；预览不会隐藏删除",
            )
            .with_resource(&entry.resource)
        })?;
        assets.push(PlannedAsset {
            resource: entry.resource.clone(),
            root: entry.root,
            path: entry.path.clone(),
            action: PlanAction::Delete,
            before,
            after: String::new(),
        });
    }
    append_manifest_change(
        &mut assets,
        &effective,
        catalog,
        full_manifest,
        manifest_bytes,
    )?;
    assets.sort_by(|left, right| left.root.cmp(&right.root).then(left.path.cmp(&right.path)));
    Ok(ResourceAssetPlan { assets })
}

fn include_unselected_assets(
    effective: &mut Vec<GeneratedAsset>,
    resource: &str,
    manifest: &OwnershipManifest,
    workspace: ResourceWorkspace<'_>,
) -> Result<(), ResourceError> {
    for entry in manifest
        .entries
        .iter()
        .filter(|entry| entry.resource != resource && entry.resource != "__catalog__")
    {
        let target = target_path(workspace, entry.root, &entry.path)?;
        let content = fs::read_to_string(&target).map_err(|error| {
            ResourceError::file(
                &target,
                format!("无法读取其他受管资源：{error}"),
                "从版本控制恢复受管文件后重试",
            )
            .with_resource(&entry.resource)
        })?;
        effective.push(GeneratedAsset {
            resource: entry.resource.clone(),
            root: entry.root,
            path: entry.path.clone(),
            content,
        });
    }
    Ok(())
}

/// 计算整个资源目录的新增、更新、删除与未变化资产，但不写入工作区。
///
/// 与 [`write_resources`](super::write_resources) 使用相同的 ownership、迁移冻结和路径
/// 校验；因此适合在自动化门禁中确认生成结果为零差异。
pub fn plan_all_resource_changes(
    catalog: &GeneratedCatalog,
    workspace: ResourceWorkspace<'_>,
) -> Result<ResourceAssetPlan, ResourceError> {
    let workspace = scoped_workspace(catalog, workspace)?;
    validate_workspace(workspace)?;
    let manifest_path = workspace.backend_root.join(MANIFEST_PATH);
    let (full_manifest, manifest_bytes) = load_manifest_snapshot(&manifest_path)?;
    let manifest = scoped_manifest(catalog, &full_manifest);
    verify_owned_files(&manifest, workspace)?;
    verify_no_resource_removal(catalog, &manifest)?;
    schema::validate_evolution(catalog, &manifest, workspace)?;
    let desired =
        schema::preserve_initial_migrations(catalog.assets.clone(), &manifest, workspace, true)?;
    let old_by_path = manifest
        .entries
        .iter()
        .map(|entry| ((entry.root, entry.path.as_str()), entry))
        .collect::<BTreeMap<_, _>>();
    let desired_paths = desired
        .iter()
        .map(|asset| (asset.root, asset.path.clone()))
        .collect::<BTreeSet<_>>();
    let mut assets = Vec::new();

    for asset in &desired {
        let target = target_path(workspace, asset.root, &asset.path)?;
        let before = match old_by_path.get(&(asset.root, asset.path.as_str())) {
            Some(_) => fs::read_to_string(&target).map_err(|error| {
                ResourceError::file(
                    &target,
                    format!("无法读取已有生成文件：{error}"),
                    "从版本控制恢复受管文件后重试",
                )
                .with_resource(&asset.resource)
            })?,
            None if target.exists() => {
                return Err(ResourceError::new(
                    "目标文件已经存在，但不属于当前生成器",
                    "移动该文件，或确认内容后由人工删除；生成器不会覆盖未受管文件",
                )
                .with_resource(&asset.resource)
                .with_file(target.to_string_lossy()));
            }
            None => String::new(),
        };
        let action = if !old_by_path.contains_key(&(asset.root, asset.path.as_str())) {
            PlanAction::Create
        } else if before == asset.content {
            PlanAction::Unchanged
        } else {
            PlanAction::Update
        };
        assets.push(PlannedAsset {
            resource: asset.resource.clone(),
            root: asset.root,
            path: asset.path.clone(),
            action,
            before,
            after: asset.content.clone(),
        });
    }

    for entry in manifest
        .entries
        .iter()
        .filter(|entry| !desired_paths.contains(&(entry.root, entry.path.clone())))
    {
        let target = target_path(workspace, entry.root, &entry.path)?;
        let before = fs::read_to_string(&target).map_err(|error| {
            ResourceError::file(
                &target,
                format!("无法读取待删除生成文件：{error}"),
                "从版本控制恢复受管文件后重试；检查不会隐藏删除",
            )
            .with_resource(&entry.resource)
        })?;
        assets.push(PlannedAsset {
            resource: entry.resource.clone(),
            root: entry.root,
            path: entry.path.clone(),
            action: PlanAction::Delete,
            before,
            after: String::new(),
        });
    }

    append_manifest_change(
        &mut assets,
        &desired,
        catalog,
        &full_manifest,
        manifest_bytes,
    )?;

    assets.sort_by(|left, right| left.root.cmp(&right.root).then(left.path.cmp(&right.path)));
    Ok(ResourceAssetPlan { assets })
}

fn append_manifest_change(
    planned: &mut Vec<PlannedAsset>,
    desired_assets: &[GeneratedAsset],
    catalog: &GeneratedCatalog,
    manifest: &OwnershipManifest,
    manifest_bytes: Option<Vec<u8>>,
) -> Result<(), ResourceError> {
    let entries = preserve_unrequested_entries(
        catalog,
        manifest,
        desired_entries(desired_assets, &catalog.resources),
    );
    if manifests_equal(manifest, &entries) {
        return Ok(());
    }
    let next_manifest = OwnershipManifest {
        format_version: 1,
        generator_version: crate::GENERATOR_VERSION.into(),
        entries,
    };
    let after = toml::to_string_pretty(&next_manifest).map_err(|error| {
        ResourceError::new(
            format!("无法序列化 ownership manifest：{error}"),
            "检查 manifest 数据是否只包含稳定基础类型",
        )
    })?;
    let before = manifest_bytes
        .map(|bytes| String::from_utf8(bytes).expect("manifest UTF-8 已在加载时校验"))
        .unwrap_or_default();
    planned.push(PlannedAsset {
        resource: "__catalog__".into(),
        root: AssetRoot::Backend,
        path: MANIFEST_PATH.into(),
        action: if before.is_empty() {
            PlanAction::Create
        } else {
            PlanAction::Update
        },
        before,
        after,
    });
    Ok(())
}

pub(super) fn selected_assets(
    catalog: &GeneratedCatalog,
    resource: &str,
    manifest: &OwnershipManifest,
    backend: &Path,
) -> Result<Vec<GeneratedAsset>, ResourceError> {
    select_catalog_assets(
        catalog,
        resource,
        manifest,
        backend,
        CatalogAssets::RenderSelection,
    )
}

fn select_catalog_assets(
    catalog: &GeneratedCatalog,
    resource: &str,
    manifest: &OwnershipManifest,
    backend: &Path,
    selection: CatalogAssets,
) -> Result<Vec<GeneratedAsset>, ResourceError> {
    if catalog.includes_frontend() && catalog.frontend_renderer.is_none() {
        return Err(ResourceError::new(
            "命名前端生成缺少已登记的渲染来源；本批未写入",
            "通过 render_resources_with_frontend 显式装配前端来源，或对完整的外部资产批次使用全量计划与写入；不能把缺失的渲染结果推断为删除",
        ));
    }
    if !catalog.resources.contains_key(resource) {
        return Err(ResourceError::new(
            format!("资源 `{resource}` 不在当前清单中，不能把缺失清单当作删除指令"),
            format!(
                "当前版本不支持 `cargo xtask generate resource {resource}` 按名退役资源；恢复 catalog/resources/{resource}.toml，退役必须由后续显式 remove 命令保留不可变初始迁移后执行"
            ),
        )
        .with_resource(resource));
    }
    let mut names = manifest
        .entries
        .iter()
        .filter(|entry| entry.resource != "__catalog__")
        .map(|entry| entry.resource.as_str())
        .collect::<BTreeSet<_>>();
    names.insert(resource);
    let matches_selection =
        |asset: &GeneratedAsset| asset.resource == resource || asset.resource == "__catalog__";
    if matches!(selection, CatalogAssets::ReuseComplete)
        && names
            .iter()
            .copied()
            .eq(catalog.resources.keys().map(String::as_str))
    {
        return Ok(catalog
            .assets
            .iter()
            .filter(|asset| matches_selection(asset))
            .cloned()
            .collect());
    }
    let resources = names
        .into_iter()
        .map(|name| {
            catalog.resources.get(name).cloned().ok_or_else(|| {
                ResourceError::new(
                    format!("已受管资源 `{name}` 缺少当前清单"),
                    format!("恢复 catalog/resources/{name}.toml；移除资源应使用显式删除流程"),
                )
                .with_resource(name)
                .with_file(MANIFEST_PATH)
            })
        })
        .collect::<Result<Vec<_>, _>>()?;
    let managed = match &catalog.frontend_renderer {
        Some(frontend) => {
            super::super::render_resources_with_frontend(backend, &resources, frontend)?
        }
        None => super::super::render_resources(&resources)?,
    };
    Ok(managed
        .assets
        .into_iter()
        .filter(matches_selection)
        .collect())
}
