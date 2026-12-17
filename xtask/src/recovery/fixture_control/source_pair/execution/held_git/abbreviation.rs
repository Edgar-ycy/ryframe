//! r4 原生成树的八位补丁显示设置。禁止泛化到其他 Git 配置或目录。
use super::{Layout, Metadata, Path, PathBuf, Result, fs, git};
use crate::devex::runtime_native::artifacts::sha;

const DIRECTORY: &str = "03f5408ab7bf71f5144ea5777d67128ef138867c311f7317f6649ca0a9cf21b6";
const ROOT: &str = "d5e61c982b18f1266430cdac2b65d7bd387775c2bc5507a4b1afc2491345bab0";
const PATCH: &str = "c58e931098078562b4e6ca73037711b83b27354051e1031040b78494b7af16ec";
const HEAD: &str = "d4c827260793f8f4d513a7a813727c3b1cd5a46a";
const FILE: &str = ".local-tests/implementation-20261013/p15-backend21-abbrev-r1.gitconfig";
const INVALID: &str = "恢复 Git 条件配置与已批准的八位补丁来源不符";

fn slash(path: &Path) -> Result<String> {
    Ok(path.to_str().ok_or(INVALID)?.replace('\\', "/"))
}

fn inputs(layout: &Layout) -> Result<(String, PathBuf)> {
    let directory = slash(&layout.common_dir.join("worktrees/backend21"))?;
    if sha(directory.as_bytes()) != DIRECTORY {
        return Err(INVALID.into());
    }
    Ok((
        directory,
        layout.common_dir.parent().ok_or(INVALID)?.join(FILE),
    ))
}

pub(super) fn collect(layout: &Layout, metadata: &mut Metadata) -> Result<()> {
    let (_, file) = inputs(layout)?;
    metadata.file(&file)
}

fn require_file(bytes: &[u8]) -> Result<()> {
    if bytes != b"[core]\r\n    abbrev = 8\r\n" {
        return Err(INVALID.into());
    }
    Ok(())
}

fn require_config(
    actual: &[u8],
    common: &str,
    directory: &str,
    file: &str,
    applies: bool,
) -> Result<()> {
    let mut expected =
        format!("local\0file:{common}/config\0includeif.gitdir:{directory}.path\n{file}\0");
    if applies {
        expected.push_str(&format!("local\0file:{file}\0core.abbrev\n8\0"));
    }
    if actual != expected.as_bytes() {
        return Err(INVALID.into());
    }
    Ok(())
}

fn required(directory: &str, root: &str, conditional: bool) -> Result<bool> {
    if (directory == DIRECTORY || root == ROOT) && !conditional {
        return Err("原生成后端的八位补丁条件已移除".into());
    }
    Ok(conditional)
}

pub(super) fn verify(layout: &Layout, root: &Path, conditional: bool) -> Result<()> {
    let root_id = sha(slash(root)?.as_bytes());
    if !required(
        &sha(slash(&layout.git_dir)?.as_bytes()),
        &root_id,
        conditional,
    )? {
        return Ok(());
    }
    let (directory, file) = inputs(layout)?;
    require_file(&fs::read(&file)?)?;
    let applies = slash(&layout.git_dir)? == directory;
    let common = slash(&layout.common_dir)?;
    let path = slash(&file)?;
    // 在解析条件前拒绝不同配置、额外条件和间接引用。
    for (flag, active) in [("--no-includes", false), ("--includes", applies)] {
        let actual = git::observation(
            root,
            &[
                "config",
                "--null",
                "--show-origin",
                "--show-scope",
                flag,
                "--get-regexp",
                r"^(includeif\.|include\.|core\.abbrev$)",
            ],
        )?;
        require_config(&actual, &common, &directory, &path, active)?;
    }
    let expected_root = root_id == ROOT;
    if applies != expected_root
        || (applies && (layout.head != HEAD || sha(&git::patch(root)?) != PATCH))
    {
        return Err("八位补丁命中范围、原始提交或补丁摘要不符".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_include_rejects_ambient_values_wider_conditions_and_indirect_files() {
        let plain = "local\0file:G/config\0includeif.gitdir:G/worktrees/backend21.path\nF\0";
        let active = format!("{plain}local\0file:F\0core.abbrev\n8\0");
        let check = |value: &str, applies| {
            require_config(value.as_bytes(), "G", "G/worktrees/backend21", "F", applies)
        };
        check(plain, false).unwrap();
        check(&active, true).unwrap();
        assert!(check(plain, true).is_err());
        assert!(check(&active, false).is_err());
        for value in [
            active.replace("backend21", "backend*"),
            active.replace("backend21", "backend22"),
            active.replace("file:F", "file:other"),
            active.replace("local", "global"),
            active.replace("\n8", "\n9"),
            format!("{plain}{active}"),
            format!("{active}local\0file:F\0include.path\nother\0"),
        ] {
            assert!(check(&value, true).is_err());
        }
    }

    #[test]
    fn next_window_rejects_a_removed_condition_even_after_one_identity_changes() {
        assert!(required(DIRECTORY, ROOT, false).is_err());
        assert!(required("other", ROOT, false).is_err());
        assert!(required(DIRECTORY, "other", false).is_err());
        assert!(!required("other", "other", false).unwrap());
        assert!(required(DIRECTORY, ROOT, true).unwrap());
    }

    #[test]
    fn exact_include_requires_original_bytes_and_registered_git_directory() {
        let bytes = b"[core]\r\n    abbrev = 8\r\n";
        assert_eq!(
            sha(bytes),
            "388d923b5482e9e49098033e25a79b085ad6afcd72293a53e79a0add5c806feb"
        );
        require_file(bytes).unwrap();
        assert!(require_file(b"[core]\n    abbrev = 8\n").is_err());
        assert!(require_file(&[bytes.as_slice(), b"[include]\npath=other\n"].concat()).is_err());
        let layout = Layout {
            common_dir: PathBuf::from("another/.git"),
            git_dir: PathBuf::from("another/.git/worktrees/backend21"),
            head: HEAD.to_owned(),
        };
        assert!(collect(&layout, &mut Metadata::default()).is_err());
    }
}
