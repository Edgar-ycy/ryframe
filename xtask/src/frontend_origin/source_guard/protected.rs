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

impl ProtectedSources {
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
