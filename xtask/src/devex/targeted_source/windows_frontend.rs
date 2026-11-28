//! Windows 资源门禁测量的固定来源；原四份资源字节与 V1 登记逐端相同。
use super::{ArmReceipt, FRONTEND_PATHS, TargetedArm, TargetedPair, git, git_text};
use crate::Result;
use std::path::Path;

// 后端身份来自原 V1 paired-source-binding.json，不能随测量工具升级替换。
const B0: [&str; 4] = [
    "c05114bcdf5c369cd74087db6317ce3c8f89bee8",
    "648479d6e030274df62fa5e69984c50354810932",
    "e6809acc4a392aa270aaaf93a7a208f3bbc75a58",
    "add32afafe2b7e657a25ef27911ef153c68d5c6b",
];
const B1: [&str; 4] = [
    "49f2e03c7fefd1f0781998bac74681771280822c",
    "9e2894ab275153b31d4fb8869f22cb20726f4e4d",
    "66d9f74755ed2d034de1345de4050a5846fcfc9d",
    "f9f3d5fcaa1a68bba9d24ed1850bb5da7e127523",
];
const B0_ORIGINAL: &str = "85fd2ac857ca4ac293474b97f5ace8b397af8576";
const B0_ORIGINAL_HEAD: &str = "ade799b882f4688658739271f54c8e2023f23693";
const B1_ORIGINAL_HEAD: &str = "4e81169b1136c70492fc1bbf0df8743b688e8325";
const B0_PATCH: &str = "18092bbada04547ef5c91b404aede3e9b69b601d8ff7f2fb77cf7eb9a61be6fe";
const B1_PATCH: &str = "5f5d6783ea2542620386eb9389347de6ce6f66d31a701bcbd5925d2eb50d1ab0";
const TEST_PATH: &str = "tests/unit/flatCrudResource.test.ts";
const TEST_BEFORE: &str = "d18cbd8f0896874e4fb0b27d9fa9ee799f2cfb4f";
const TEST_AFTER: &str = "835e0af2ca5b5345ccca7922044286081990bdca";
const LAUNCHER_PATH: &str = "scripts/check-consumer-contract.mjs";
const LAUNCHER_BLOB: &str = "1707414574e4f6c6f015314cf8acf4c5e03acba6";
const PATHS: &[&str] = &[
    "openapi/openapi.json",
    "openapi/source.json",
    "src/api/generated/crudResources.ts",
    "src/generated/resources/post/fields.ts",
    TEST_PATH,
];

pub(super) fn paths(version: u16) -> &'static [&'static str] {
    if version == 2 { PATHS } else { FRONTEND_PATHS }
}

pub(super) fn matches_baseline(version: u16, base: &str, original: &str) -> bool {
    match version {
        1 => base == original,
        2 => original == B0_ORIGINAL && base == B0[2],
        _ => false,
    }
}

pub(super) fn valid_version(pair: &TargetedPair) -> bool {
    match pair.format_version {
        None => true,
        Some(2) => commits(&pair.b0) == B0 && commits(&pair.b1) == B1,
        Some(_) => false,
    }
}

impl TargetedPair {
    pub(in crate::devex) fn matches_baseline_frontend(&self, original: &str) -> bool {
        match self.format_version {
            None => self.b0.frontend_base == original,
            Some(2) => original == B0_ORIGINAL && valid_version(self),
            Some(_) => false,
        }
    }
}

fn commits(arm: &TargetedArm) -> [&str; 4] {
    [
        &arm.backend_base,
        &arm.backend_head,
        &arm.frontend_base,
        &arm.frontend_head,
    ]
}

pub(super) fn verify(receipt: &ArmReceipt, root: &Path, label: &str) -> Result<()> {
    let (expected, original_base, original_head, patch) = match label {
        "B0" => (B0, B0_ORIGINAL, B0_ORIGINAL_HEAD, B0_PATCH),
        "B1" => (B1, B1[2], B1_ORIGINAL_HEAD, B1_PATCH),
        _ => return Err("Windows 资源门禁来源角色无效".into()),
    };
    let backend = &receipt.backend;
    let frontend = &receipt.frontend;
    if [
        backend.base.as_str(),
        backend.head.as_str(),
        frontend.base.as_str(),
        frontend.head.as_str(),
    ] != expected
        || frontend.patch_sha256 != patch
    {
        return Err("Windows 资源门禁前后端来源或完整补丁与登记不同".into());
    }
    if label == "B0" {
        verify_launcher(root)?;
    }
    for path in FRONTEND_PATHS {
        for (actual, original) in [
            (frontend.base.as_str(), original_base),
            (frontend.head.as_str(), original_head),
        ] {
            if tree_entry(root, actual, path)? != tree_entry(root, original, path)? {
                return Err(format!("Windows 资源门禁改变了原资源文件模式或对象：{path}").into());
            }
        }
    }
    for (commit, blob) in [(&frontend.base, TEST_BEFORE), (&frontend.head, TEST_AFTER)] {
        if tree_entry(root, commit, TEST_PATH)? != file_entry(TEST_PATH, blob) {
            return Err("Windows 资源门禁测试文件的模式或对象与登记不同".into());
        }
    }
    Ok(())
}

fn verify_launcher(root: &Path) -> Result<()> {
    let parents = git_text(root, &["rev-list", "--parents", "-n", "1", B0[2]])?;
    let diff = git(
        root,
        &[
            "diff",
            "--name-status",
            "-z",
            "--no-renames",
            B0_ORIGINAL,
            B0[2],
            "--",
        ],
    )?;
    let entry = tree_entry(root, B0[2], LAUNCHER_PATH)?;
    check_launcher(&parents, &diff, &entry)
}

fn check_launcher(parents: &str, diff: &[u8], entry: &[u8]) -> Result<()> {
    if parents.trim() != format!("{} {B0_ORIGINAL}", B0[2])
        || diff != format!("M\0{LAUNCHER_PATH}\0").as_bytes()
        || entry != file_entry(LAUNCHER_PATH, LAUNCHER_BLOB)
    {
        return Err("Windows B0 启动器不是原适配的精确单亲单文件后继".into());
    }
    Ok(())
}

fn file_entry(path: &str, blob: &str) -> Vec<u8> {
    format!("100644 blob {blob}\t{path}\0").into_bytes()
}

fn tree_entry(root: &Path, commit: &str, path: &str) -> Result<Vec<u8>> {
    let entry = git(root, &["ls-tree", "-z", commit, "--", path])?;
    if entry.is_empty() {
        return Err(format!("Windows 资源门禁来源缺少已登记文件：{path}").into());
    }
    Ok(entry)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn arm(commits: [&str; 4]) -> TargetedArm {
        TargetedArm {
            backend_base: commits[0].into(),
            backend_head: commits[1].into(),
            frontend_base: commits[2].into(),
            frontend_head: commits[3].into(),
        }
    }

    fn pair(version: Option<u16>) -> TargetedPair {
        TargetedPair {
            format_version: version,
            b0: arm(B0),
            b1: arm(B1),
            steps: vec!["post".into()],
            manifest_sha256: "a".repeat(64),
        }
    }

    #[test]
    fn reports_preserve_v1_shape_and_bind_only_the_registered_v2_sources() {
        let mut legacy = pair(None);
        legacy.b0.frontend_base = B0_ORIGINAL.into();
        legacy.b0.frontend_head = B0_ORIGINAL_HEAD.into();
        legacy.b1.frontend_head = B1_ORIGINAL_HEAD.into();
        let original = serde_json::to_value(&legacy).unwrap();
        assert!(original.get("format_version").is_none());
        assert!(legacy.valid_report_shape());
        assert!(legacy.matches_baseline_frontend(B0_ORIGINAL));
        assert_eq!(
            serde_json::from_value::<TargetedPair>(original).unwrap(),
            legacy
        );
        let current = pair(Some(2));
        assert!(current.valid_report_shape());
        assert!(current.matches_baseline_frontend(B0_ORIGINAL));
        assert!(!current.matches_baseline_frontend(B0[2]));
        let mut encoded = serde_json::to_value(&current).unwrap();
        assert_eq!(encoded["format_version"], 2);
        assert_eq!(
            serde_json::from_value::<TargetedPair>(encoded.clone()).unwrap(),
            current
        );
        encoded["unknown"] = json!(true);
        assert!(serde_json::from_value::<TargetedPair>(encoded).is_err());
        for version in [Some(0), Some(1), Some(3)] {
            assert!(!pair(version).valid_report_shape());
        }
        for index in 0..8 {
            let mut changed = current.clone();
            let side = if index < 4 {
                &mut changed.b0
            } else {
                &mut changed.b1
            };
            let fields = [
                &mut side.backend_base,
                &mut side.backend_head,
                &mut side.frontend_base,
                &mut side.frontend_head,
            ];
            *fields.into_iter().nth(index % 4).unwrap() = "b".repeat(40);
            assert!(!changed.valid_report_shape());
            assert!(!changed.matches_baseline_frontend(B0_ORIGINAL));
        }
    }

    #[test]
    fn launcher_requires_the_exact_parent_modified_path_and_regular_blob() {
        let parents = format!("{} {B0_ORIGINAL}\n", B0[2]);
        let diff = format!("M\0{LAUNCHER_PATH}\0");
        let entry = file_entry(LAUNCHER_PATH, LAUNCHER_BLOB);
        check_launcher(&parents, diff.as_bytes(), &entry).unwrap();
        for changed in [format!("{} {}", B0[2], B1[2]), format!("{parents}extra")] {
            assert!(check_launcher(&changed, diff.as_bytes(), &entry).is_err());
        }
        for changed in [format!("A\0{LAUNCHER_PATH}\0"), format!("{diff}M\0extra\0")] {
            assert!(check_launcher(&parents, changed.as_bytes(), &entry).is_err());
        }
        for changed in [
            file_entry(LAUNCHER_PATH, TEST_BEFORE),
            String::from_utf8(entry)
                .unwrap()
                .replacen("100644", "100755", 1)
                .into_bytes(),
        ] {
            assert!(check_launcher(&parents, diff.as_bytes(), &changed).is_err());
        }
        assert_eq!(paths(1), FRONTEND_PATHS);
        assert_eq!(paths(2).last(), Some(&TEST_PATH));
        assert!(matches_baseline(1, B0_ORIGINAL, B0_ORIGINAL));
        assert!(!matches_baseline(1, B0[2], B0_ORIGINAL));
        assert!(matches_baseline(2, B0[2], B0_ORIGINAL));
        assert!(!matches_baseline(2, B0_ORIGINAL, B0_ORIGINAL));
    }
}
