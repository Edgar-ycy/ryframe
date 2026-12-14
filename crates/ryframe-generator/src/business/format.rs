use std::path::Path;

use super::writer::BusinessAsset;
use crate::{AssetRoot, GeneratedAsset, ResourceError};

pub(super) fn format_assets(
    workspace: &Path,
    assets: &mut [BusinessAsset],
) -> Result<(), ResourceError> {
    let mut sources = assets
        .iter_mut()
        .map(|asset| GeneratedAsset {
            resource: asset.resource.clone(),
            root: AssetRoot::Backend,
            path: asset.path.clone(),
            content: std::mem::take(&mut asset.content),
        })
        .collect::<Vec<_>>();
    crate::resource::rust_assets_in_workspace(workspace, &mut sources)?;
    for (asset, source) in assets.iter_mut().zip(sources) {
        asset.content = source.content;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    #[test]
    fn formatted_generated_rust_preserves_wide_models() {
        let workspace = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let content = (0..501)
            .map(|index| format!("pub const VALUE_{index}: u8 = 0;\n"))
            .collect::<String>();
        let mut assets = vec![super::BusinessAsset::new(
            "wide",
            "src/generated/wide.rs",
            content,
        )];
        super::format_assets(&workspace, &mut assets).unwrap();
        assert_eq!(assets[0].content.lines().count(), 501);
        assert!(assets[0].content.contains("VALUE_500"));
    }
}
