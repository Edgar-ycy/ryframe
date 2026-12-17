//! 同一个受管进程内的来源保护。仅将完整核验通过的原件交给只读句柄持有。
use std::{
    cell::Cell,
    fs,
    io::Read,
    path::{Path, PathBuf},
};

use super::{Compiled, LIMIT, Request, Result, Token, compiled, fail, ordinary, parse, verify};
use crate::{
    frontend_origin::{hash_executable, windows_description_path},
    recovery::clone::native::{json::parse_fragment, target_verify::guard::BackupInputs},
};

#[path = "protected/inventory.rs"]
mod inventory;
use inventory::Inventory;

const BINDING: &str = ".local-tests/frontend-origin-tool.json";

pub(in crate::frontend_origin) struct ProtectedSources {
    request: Request,
    expected: Compiled,
    executable: PathBuf,
    inventory: Inventory,
    binding: Vec<u8>,
    token: Token,
    handles: BackupInputs,
    active: Cell<bool>,
}

// 先在内存中比对路径。此处不能 canonicalize 输入，也不接受设备、UNC 或相对路径。
// 调用方使用普通盘符，编译时 canonicalize 的结果可能含本机长路径前缀。
fn local_root(requested: &Path, compiled: &Path) -> Result<PathBuf> {
    use std::path::{Component, Prefix};
    let mismatch = || fail("root", requested);
    let expected = compiled.to_str().ok_or_else(mismatch)?;
    let expected = expected.strip_prefix(r"\\?\").unwrap_or(expected);
    let local = Path::new(expected);
    if !local.is_absolute()
        || !matches!(local.components().next(), Some(Component::Prefix(p)) if matches!(p.kind(), Prefix::Disk(_)))
        || expected.contains(['\0', '\r', '\n'])
        || expected.split(['/', '\\']).any(|p| matches!(p, "." | ".."))
        || !requested
            .to_str()
            .ok_or_else(mismatch)?
            .replace('/', "\\")
            .eq_ignore_ascii_case(expected)
    {
        return Err(mismatch());
    }
    // 仅使用编译时路径访问磁盘，不跟随大小写不同的输入进入另一个区分大小写的目录。
    Ok(local.to_owned())
}

// 逐层打开节点自身并保留所有祖先句柄，避免在检查父目录前解析子路径。
fn binding_node(path: &Path, directory: bool) -> Result<super::Held> {
    use crate::recovery::clone::native::resources::common::windows_path;
    use winsafe::{HFILE, co, prelude::kernel_Hfile};
    let name = windows_path(path).map_err(|_| fail("path", path))?;
    let (handle, _) = HFILE::CreateFile(
        &name,
        if directory {
            co::GENERIC::default()
        } else {
            co::GENERIC::READ
        },
        Some(if directory {
            co::FILE_SHARE::READ | co::FILE_SHARE::WRITE
        } else {
            co::FILE_SHARE::READ
        }),
        None,
        co::DISPOSITION::OPEN_EXISTING,
        co::FILE_ATTRIBUTE::NORMAL,
        Some(co::FILE_FLAG::BACKUP_SEMANTICS | co::FILE_FLAG::OPEN_REPARSE_POINT),
        None,
        None,
    )
    .map_err(|_| fail("read", path))?;
    let mut info = winsafe::BY_HANDLE_FILE_INFORMATION::default();
    handle
        .GetFileInformationByHandle(&mut info)
        .map_err(|_| fail("read", path))?;
    let state = super::windows_state(&info, path, directory)?;
    if !directory && info.nNumberOfLinks != 1 {
        return Err(fail("link", path));
    }
    if !directory && state.size > LIMIT as u64 {
        return Err(fail("size", path));
    }
    Ok(super::Held(handle))
}

impl ProtectedSources {
    pub(in crate::frontend_origin) fn compiled_local_root(requested: &Path) -> Result<PathBuf> {
        local_root(requested, &compiled()?.root)
    }

    pub(in crate::frontend_origin) fn read_binding(root: &Path) -> Result<Vec<u8>> {
        let path = root.join(BINDING);
        let mut parents = Vec::new();
        for parent in path
            .ancestors()
            .skip(1)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
        {
            parents.push(binding_node(parent, true)?);
        }
        let mut file = binding_node(&path, false)?;
        ordinary(&path, false)?;
        let bytes = file.read(&path)?;
        if bytes.len() > LIMIT {
            return Err(fail("size", &path));
        }
        Ok(bytes)
    }

    pub(in crate::frontend_origin) fn open(mut request: &[u8]) -> Result<Self> {
        let input = parse(&mut request)?;
        let executable = std::env::current_exe().map_err(|_| fail("executable", &input.root))?;
        Self::bind(input, compiled()?, &executable, || {})
    }

    fn bind(
        request: Request,
        expected: Compiled,
        executable: &Path,
        before_hold: impl FnOnce(),
    ) -> Result<Self> {
        let token = verify(&request, &expected.root, &expected.files, |_, _| {})?;
        let executable = ordinary(executable, false)?;
        let inventory = Inventory::capture(&request, &executable)?;
        let identities = inventory.identities()?;
        let binding = verify_binding(&request, &executable)?;
        before_hold();
        let handles = BackupInputs::open(
            &request.root,
            inventory.directories.iter().cloned(),
            inventory.files.keys().cloned(),
        )
        .map_err(|_| fail("protection", &request.root))?;
        if inventory.identities()? != identities {
            return Err(fail("identity", &request.root));
        }
        let protected = Self {
            request,
            expected,
            executable,
            inventory,
            binding,
            token,
            handles,
            active: Cell::new(true),
        };
        protected.full_check()?;
        Ok(protected)
    }

    pub(in crate::frontend_origin) fn token(&self) -> &Token {
        &self.token
    }

    pub(in crate::frontend_origin) fn checkpoint(&self) -> Result<()> {
        if !self.active.replace(false) {
            return Err(fail("inactive", &self.request.root));
        }
        self.live_check()?;
        self.active.set(true);
        Ok(())
    }

    pub(in crate::frontend_origin) fn finish(&self) -> Result<()> {
        // 即使上一检查点已失效，也按相同边界终检。终检不恢复使用权。
        let active = self.active.replace(false);
        self.full_check()?;
        if !active {
            return Err(fail("inactive", &self.request.root));
        }
        Ok(())
    }

    fn live_check(&self) -> Result<()> {
        self.handles
            .checkpoint()
            .map_err(|_| fail("identity", &self.request.root))?;
        if Inventory::capture(&self.request, &self.executable)? != self.inventory {
            return Err(fail("source_set", &self.request.root));
        }
        Ok(())
    }

    fn full_check(&self) -> Result<()> {
        // 首次 verify 已逐项核实编译根与编译清单。这里仍重读完整来源和可执行文件。
        let token = verify(
            &self.request,
            &self.expected.root,
            &self.expected.files,
            |_, _| {},
        )?;
        if token != self.token {
            return Err(fail("drift", &self.request.root));
        }
        if verify_binding(&self.request, &self.executable)? != self.binding {
            return Err(fail("binding", &self.request.root.join(BINDING)));
        }
        self.live_check()
    }
}

fn limited(path: &Path, limit: usize) -> Result<Vec<u8>> {
    ordinary(path, false)?;
    let mut bytes = Vec::new();
    fs::File::open(path)
        .and_then(|file| file.take(limit as u64 + 1).read_to_end(&mut bytes))
        .map_err(|_| fail("read", path))?;
    if bytes.len() > limit {
        return Err(fail("size", path));
    }
    Ok(bytes)
}

fn verify_binding(request: &Request, executable: &Path) -> Result<Vec<u8>> {
    let path = request.root.join(BINDING);
    let bytes = limited(&path, LIMIT)?;
    let text = std::str::from_utf8(&bytes).map_err(|_| fail("binding", &path))?;
    let actual = parse_fragment(text, "origin binding").map_err(|_| fail("binding", &path))?;
    let canonical = ordinary(executable, false)?;
    let program =
        windows_description_path(&canonical).map_err(|_| fail("executable", executable))?;
    let mut file = fs::File::open(&canonical).map_err(|_| fail("read", executable))?;
    let digest = hash_executable(&mut file).map_err(|_| fail("digest", executable))?;
    let expected = serde_json::json!({
        "format_version": 1,
        "kind": "frontend-origin-tool",
        "executable": {"path": program, "sha256": digest},
        "sources": request.sources,
    });
    if actual != expected {
        return Err(fail("binding", &path));
    }
    Ok(bytes)
}

#[cfg(test)]
#[path = "../../../tests/unit/frontend_origin/source_guard/protected.rs"]
mod tests;
