use std::{fs, path::Path};

use ryframe_generator::{
    AssetRoot, GeneratedAsset, PlanAction, PreparedNamedResource, ResourceWorkspace, load_resource,
    plan_resource_changes, render_resources_with_frontend, write_resources,
};

use super::{frontend_renderer_workspace::copy_renderer_workspace, resource_workspace_control};

#[test]
#[ignore = "需要受管资源 Workspace 控制文件和已安装依赖的实际前端渲染器"]
fn prepared_named_plan_preserves_subset_and_complete_workspace_bytes() {
    let (source, _, _) =
        resource_workspace_control::load().expect("应提供受管资源 Workspace 控制文件");
    let backend_root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let backend_parent = backend_root.join(".local-tests/frontend-writer");
    let frontend_parent = source.join(".local-tests/frontend-writer");
    fs::create_dir_all(&backend_parent).unwrap();
    fs::create_dir_all(&frontend_parent).unwrap();
    let backend = tempfile::tempdir_in(backend_parent).unwrap();
    let frontend = tempfile::tempdir_in(frontend_parent).unwrap();
    fs::write(
        backend.path().join("Cargo.toml"),
        "[workspace.package]\nversion='0.13.1'\n",
    )
    .unwrap();
    copy_renderer_workspace(&source, frontend.path());
    let resources = ["post", "notice"].map(|name| {
        load_resource(backend_root.join(format!("catalog/resources/{name}.toml"))).unwrap()
    });
    let workspace = ResourceWorkspace {
        backend_root: backend.path(),
        frontend_root: Some(frontend.path()),
    };
    let catalog =
        render_resources_with_frontend(backend.path(), &resources, frontend.path()).unwrap();
    let aggregate = "src/generated/resources/index.ts";
    let ownership = backend.path().join("catalog/resources/.ownership.toml");

    let partial = PreparedNamedResource::render(&resources, "post", workspace)
        .unwrap()
        .plan()
        .unwrap();
    assert_eq!(
        partial,
        plan_resource_changes(&catalog, "post", workspace).unwrap()
    );
    let index = partial
        .assets
        .iter()
        .find(|asset| asset.path == aggregate)
        .unwrap();
    assert!(index.after.contains("post") && !index.after.contains("notice"));
    assert!(!frontend.path().join("src").exists());
    assert!(!ownership.exists());

    let obsolete = "src/generated/resources/post/obsolete.ts";
    let mut stale = catalog.clone();
    stale.assets.push(GeneratedAsset {
        resource: "post".into(),
        root: AssetRoot::Frontend,
        path: obsolete.into(),
        content: "// 已废弃的受管测试资产\n".into(),
    });
    write_resources(&stale, workspace).unwrap();
    let ownership_before = fs::read(&ownership).unwrap();
    let notice = frontend
        .path()
        .join("src/generated/resources/notice/api.ts");
    let notice_before = fs::read(&notice).unwrap();

    let complete = PreparedNamedResource::render(&resources, "post", workspace)
        .unwrap()
        .plan()
        .unwrap();
    assert_eq!(
        complete,
        plan_resource_changes(&catalog, "post", workspace).unwrap()
    );
    assert!(complete.assets.iter().any(|asset| {
        asset.path == aggregate
            && asset.action == PlanAction::Unchanged
            && asset.after.contains("notice")
    }));
    assert!(complete.assets.iter().any(|asset| {
        asset.path == obsolete && asset.action == PlanAction::Delete && asset.after.is_empty()
    }));
    assert!(
        !complete
            .assets
            .iter()
            .any(|asset| asset.resource == "notice")
    );
    assert_eq!(fs::read(&notice).unwrap(), notice_before);
    assert_eq!(fs::read(&ownership).unwrap(), ownership_before);
    assert!(frontend.path().join(obsolete).is_file());
}
