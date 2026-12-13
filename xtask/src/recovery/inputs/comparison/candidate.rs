//! 独立候选的来源清单，复用产品构建和共享导出的既有绑定。
use std::path::Path;

use serde_json::Value;

use super::{Document, exact, text, validate_arm, validate_export};
use crate::{Result, recovery::clone::native::cache::binding::source::relationship::paths_overlap};

pub(in crate::recovery) const KIND: &str = "restore-candidate-sources";

pub(in crate::recovery) fn validate(backend: &Path, document: &Document) -> Result<Value> {
    let selected = arm(&document.value)?;
    let export = validate_export(backend, &document.value["source_export"])?;
    validate_arm("b1", selected, &export)?;
    document.assert_unchanged()?;
    Ok(document.value.clone())
}

pub(in crate::recovery) fn arm(value: &Value) -> Result<&Value> {
    let manifest = exact(
        value,
        &["format_version", "kind", "source_export", "candidate"],
        "独立候选来源清单",
    )?;
    if manifest["format_version"].as_u64() != Some(1) || manifest["kind"] != KIND {
        return Err("独立候选来源清单版本或类型无效".into());
    }
    let selected = &manifest["candidate"];
    let roots = exact(
        &selected["roots"],
        &["source_backend", "execution_backend", "frontend"],
        "独立候选源码根",
    )?;
    let backend = text(&roots["source_backend"], "候选后端根")?;
    let frontend = text(&roots["frontend"], "候选前端根")?;
    if roots["source_backend"] != roots["execution_backend"] || paths_overlap(backend, frontend) {
        return Err("独立候选应直接执行原后端且使用独立前端工作树".into());
    }
    Ok(selected)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::recovery::{inputs::document, source::evidence::comparison};
    use crate::recovery_inputs_fixture::Fixture;

    #[test]
    fn candidate_source_requires_exact_native_bindings_independent_of_b0() -> Result<()> {
        let fixture = Fixture::new();
        let original = document::read(&fixture.comparison_sources, &fixture.backend, "比较来源")?;
        let candidate = json!({
            "format_version":1,
            "kind":KIND,
            "source_export":original.value["source_export"],
            "candidate":original.value["arms"]["b1"]
        });
        let path = fixture.root.join("candidate.json");
        std::fs::write(&path, document::canonical_bytes(&candidate)?)?;
        let receipt = document::read(&path, &fixture.backend, "独立候选来源")?;
        assert_eq!(validate(&fixture.backend, &receipt)?, candidate);
        assert!(arm(&original.value).is_err());
        assert!(super::super::validate(&fixture.backend, &receipt).is_err());

        // 合成收据只证明绑定形状，正式复核仍须找到原已发布导出与实际构建。
        assert!(
            comparison::verify_candidate(&fixture.backend, &candidate, Default::default()).is_err()
        );
        let binding = document::binding_shape(
            &candidate["candidate"]["builds"]["frontend"],
            "独立候选前端构建",
        )?;
        std::fs::write(&binding.path, r#"{"ok":false}"#)?;
        assert!(validate(&fixture.backend, &receipt).is_err());
        Ok(())
    }

    #[test]
    fn candidate_source_rejects_comparison_fields_and_different_execution_root() -> Result<()> {
        let fixture = Fixture::new();
        let original = document::read(&fixture.comparison_sources, &fixture.backend, "比较来源")?;
        let candidate = json!({
            "format_version":1,
            "kind":KIND,
            "source_export":original.value["source_export"],
            "candidate":original.value["arms"]["b1"]
        });
        assert!(arm(&candidate).is_ok());
        let mut invalid = candidate.clone();
        invalid["arms"] = original.value["arms"].clone();
        assert!(arm(&invalid).is_err());
        let mut invalid = candidate.clone();
        invalid["candidate"]["roots"]["execution_backend"] =
            original.value["arms"]["b0"]["roots"]["execution_backend"].clone();
        assert!(arm(&invalid).is_err());
        let mut invalid = candidate;
        invalid["candidate"]["roots"]["frontend"] =
            invalid["candidate"]["roots"]["source_backend"].clone();
        assert!(arm(&invalid).is_err());
        Ok(())
    }
}
