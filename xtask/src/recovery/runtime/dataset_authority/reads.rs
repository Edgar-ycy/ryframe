//! 本 producer 的读取窗口；原生读取端口只登记实际消费的文件，不猜测 JSON 中的路径。
use super::super::{REGISTRATION_GUARD, REGISTRATION_LOCK, bind::ownership::Owner};
use crate::Result;
use crate::recovery::timing::{Phase, measure};
#[path = "reads/input.rs"]
mod input;
use input::ReadGuard;
#[cfg(windows)]
#[path = "reads/candidate.rs"]
pub(in crate::recovery) mod candidate;
use std::{
    cell::{Cell, RefCell},
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
};

#[path = "reads/history.rs"]
pub(in crate::recovery) mod history;

thread_local! {
    static ACTIVE: RefCell<Option<ReadSet>> = const { RefCell::new(None) };
    // with_set 临时取出集合期间也必须保持同线程读取，直到 Window 释放。
    static WINDOW_ACTIVE: Cell<bool> = const { Cell::new(false) };
}

pub(crate) fn is_active() -> bool {
    WINDOW_ACTIVE.get()
}

// 观察值仅保存代次标识，不延长输入句柄寿命。窗口重开不能复用旧标识。
#[derive(Clone, Default)]
pub(in crate::recovery::runtime) struct WindowId(std::rc::Rc<()>);

impl WindowId {
    pub(in crate::recovery::runtime) fn current() -> Option<Self> {
        ACTIVE.with(|slot| slot.borrow().as_ref().map(|set| set.id.clone()))
    }

    pub(in crate::recovery::runtime) fn owns(&self, observed: Option<&Self>) -> bool {
        observed.is_some_and(|id| std::rc::Rc::ptr_eq(&self.0, &id.0))
    }
}

#[cfg(windows)]
#[derive(Default)]
enum ArmScope {
    #[default]
    Unused,
    Bound(std::rc::Rc<()>),
    Closed,
}

#[derive(Default)]
struct ReadSet {
    #[cfg(windows)]
    arm: ArmScope,
    id: WindowId,
    #[cfg(windows)]
    candidate: Option<candidate::Manifest>,
    #[cfg(windows)]
    prepare_history: Vec<std::sync::Arc<history::Fence>>,
    track_directories: bool,
    files: BTreeMap<PathBuf, ReadGuard>,
    reuse: bool,
    directories: BTreeMap<PathBuf, Directory>,
    absent: BTreeSet<PathBuf>,
    sources: BTreeMap<PathBuf, crate::recovery::clone::native::source::Inventory>,
}

#[derive(PartialEq, Eq)]
struct Directory {
    names: BTreeSet<std::ffi::OsString>,
    identity: (u64, u64),
}

pub(in crate::recovery) struct Window {
    _thread_bound: std::marker::PhantomData<std::rc::Rc<()>>,
}

impl Window {
    pub(in crate::recovery) fn begin() -> Result<Self> {
        Self::open(true)
    }

    pub(in crate::recovery) fn direct() -> Result<Self> {
        // 直接运行核验只绑定已读取文件。配置、产物和 Git 各自重验其实际集合。
        Self::open(false)
    }

    fn open(track_directories: bool) -> Result<Self> {
        ACTIVE.with(|slot| {
            let mut slot = slot.borrow_mut();
            if is_active() || history::is_active() {
                return Err("恢复静态读取窗口不能嵌套".into());
            }
            *slot = Some(ReadSet {
                track_directories,
                ..ReadSet::default()
            });
            WINDOW_ACTIVE.set(true);
            Ok(Self {
                _thread_bound: std::marker::PhantomData,
            })
        })
    }

    #[cfg(test)]
    pub(in crate::recovery) fn recorded_files(&self) -> BTreeSet<PathBuf> {
        ACTIVE.with(|slot| {
            slot.borrow()
                .as_ref()
                .expect("读取窗口未打开")
                .files
                .keys()
                .cloned()
                .collect()
        })
    }

    pub(in crate::recovery) fn finish<T>(&self, result: Result<T>) -> Result<T> {
        Self::finish_checked(result, self.check_inputs(None))
    }

    pub(in crate::recovery::runtime) fn finish_runtime_owner<T>(
        &self,
        owner: &Owner,
        result: Result<T>,
    ) -> Result<T> {
        let checked = owner.check().and_then(|()| self.check_inputs(Some(owner)));
        Self::finish_checked(result, checked)
    }

    fn finish_checked<T>(result: Result<T>, checked: Result<()>) -> Result<T> {
        #[cfg(windows)]
        let checked = {
            // 已完成目标的投影不得跨越短锁或前后验边界。仅保留原件句柄，下一段重新绑定。
            let end = with_set(|set| {
                // 其他输入或 owner 先失败时，原检查可能在大文件终检前退出。
                // 补查持有的静态原件，不借用先前的哈希，也不重访任何在线服务。
                let mut terminal = Ok(());
                // 短锁结束会清空候选绑定。重新绑定前失败也须核对仍在窗口中的原件。
                // direct 的作用域开关在退出导出调用时已恢复。无论前序检查是否失败，
                // 终检后都不能再用本段的摘要。普通成功路径已在 check_inputs 逐件重读。
                if matches!(set.arm, ArmScope::Bound(_)) {
                    set.arm = ArmScope::Closed;
                }
                if checked.is_err() && (set.reuse || matches!(set.arm, ArmScope::Closed)) {
                    for (path, guard) in &set.files {
                        if matches!(guard, ReadGuard::Held { .. }) {
                            let verified = guard.assert_unchanged(path);
                            if terminal.is_ok() {
                                terminal = verified;
                            }
                        }
                    }
                }
                if set.track_directories {
                    set.candidate = None;
                }
                terminal
            });
            finish(finish(checked, check_prepare_history()), end)
        };
        finish(result, checked)
    }

    fn check_inputs(&self, owner: Option<&Owner>) -> Result<()> {
        let control = owner.map(Owner::control_directory).transpose()?;
        with_set(|set| {
            for (root, expected) in &set.sources {
                let current = measure(Phase::SourceCapture, || {
                    crate::recovery::clone::native::source::capture(root)
                })?;
                if current != *expected {
                    return Err("恢复静态核验期间 Git 来源、索引或完整文件集合漂移".into());
                }
            }
            for (path, guard) in &set.files {
                guard.assert_unchanged(path)?;
            }
            let mut control_paths = Vec::new();
            for (path, expected) in &set.directories {
                let actual = names(path)?;
                let unchanged = if let Some(control) = control
                    && path
                        .file_name()
                        .zip(control.file_name())
                        .is_some_and(|(left, right)| {
                            left.to_string_lossy()
                                .eq_ignore_ascii_case(&right.to_string_lossy())
                        })
                    && super::commands::same_path(path, control)?
                {
                    let mut names = expected.names.clone();
                    names.extend([REGISTRATION_GUARD.into(), REGISTRATION_LOCK.into()]);
                    control_paths.push(path.clone());
                    actual.identity == expected.identity && actual.names == names
                } else {
                    actual == *expected
                };
                if !unchanged {
                    return Err(
                        format!("恢复静态核验期间输入目录成员漂移：{}", path.display()).into(),
                    );
                }
            }
            for path in &set.absent {
                if path.try_exists()? {
                    return Err("恢复静态核验期间原缺省配置出现".into());
                }
            }
            if let Some(owner) = owner {
                owner.check()?;
                // 内核 guard 在释放 owner 后继续存在，外层窗口保留它的成员预期。
                for path in control_paths {
                    if let Some(expected) = set.directories.get_mut(&path) {
                        expected.names.insert(REGISTRATION_GUARD.into());
                    }
                }
            }
            Ok(())
        })
    }
}

pub(super) fn finish<T>(result: Result<T>, checked: Result<()>) -> Result<T> {
    match (result, checked) {
        (Ok(value), Ok(())) => Ok(value),
        (Err(error), Ok(())) | (Ok(_), Err(error)) => Err(error),
        (Err(error), Err(after)) => Err(format!("{error}；输入集合后验同时失败：{after}").into()),
    }
}

impl Drop for Window {
    fn drop(&mut self) {
        ACTIVE.with(|slot| {
            slot.borrow_mut().take();
        });
        WINDOW_ACTIVE.set(false);
    }
}

// 只接收同线程在窗口外采集的保护。不能使用 with_set 的可选登记语义。
#[cfg(windows)]
pub(in crate::recovery) fn register_prepare_history(
    fence: &std::sync::Arc<history::Fence>,
) -> Result<()> {
    use std::sync::Arc;
    fence.check_for_window()?;
    ACTIVE.with(|slot| {
        let mut slot = slot.try_borrow_mut()?;
        let set = slot.as_mut().ok_or("prepare 历史登记时读取集合不可用")?;
        if !set
            .prepare_history
            .iter()
            .any(|item| Arc::ptr_eq(item, fence))
        {
            set.prepare_history.push(Arc::clone(fence));
        }
        Ok(())
    })
}

#[cfg(windows)]
fn check_prepare_history() -> Result<()> {
    ACTIVE.with(|slot| {
        let slot = slot.try_borrow()?;
        let set = slot.as_ref().ok_or("prepare 历史终检时读取集合不可用")?;
        let mut result = Ok(());
        for fence in &set.prepare_history {
            result = finish(result, fence.check_for_window());
        }
        result
    })
}

// 取出集合后再打开保护句柄，避免保护器自身计算摘要时再次登记。
fn with_set(action: impl FnOnce(&mut ReadSet) -> Result<()>) -> Result<()> {
    ACTIVE.with(|slot| {
        let Some(mut set) = slot.borrow_mut().take() else {
            return Ok(());
        };
        let result = action(&mut set);
        *slot.borrow_mut() = Some(set);
        result
    })
}

#[cfg(windows)]
pub(in crate::recovery) fn enable_restore_digests() -> Result<()> {
    with_set(|set| {
        set.reuse = true;
        Ok(())
    })
}

// 同一读取窗口只接受第一个 ARM 段。重取锁或完成终检后仍保留原件供复核，
// 但再次读取按原路径重算。已显式启用恢复保护的调用保持原有作用域。
#[cfg(windows)]
pub(in crate::recovery) fn with_arm_digests<T>(
    owner: &std::rc::Rc<()>,
    operation: impl FnOnce() -> Result<T>,
) -> Result<T> {
    if !is_active() || history::is_active() {
        return operation();
    }
    let mut selected = false;
    with_set(|set| {
        if set.track_directories || set.reuse {
            return Ok(());
        }
        match &set.arm {
            ArmScope::Unused => set.arm = ArmScope::Bound(std::rc::Rc::clone(owner)),
            ArmScope::Bound(original) if std::rc::Rc::ptr_eq(original, owner) => {}
            _ => {
                set.arm = ArmScope::Closed;
                return Ok(());
            }
        }
        selected = true;
        Ok(())
    })?;
    if !selected {
        return operation();
    }
    // 进入前 reuse 必为 false。不要把选定段的摘要借给其他读取或命令终检。
    struct Reset;
    impl Drop for Reset {
        fn drop(&mut self) {
            ACTIVE.with_borrow_mut(|slot| {
                if let Some(set) = slot {
                    set.reuse = false;
                }
            });
        }
    }
    let _reset = Reset;
    enable_restore_digests()?;
    operation()
}

// 备份清单只在同时保护目录成员的独立候选读取窗口中复用。
// 直接运行核验不跟踪目录，历史采集和终检必须保留自己的完整读取。
#[cfg(windows)]
pub(in crate::recovery) fn tracks_completed_candidate() -> Result<bool> {
    if !is_active() || history::is_active() {
        return Ok(false);
    }
    ACTIVE.with(|slot| {
        Ok(slot
            .try_borrow()?
            .as_ref()
            .is_some_and(|set| set.track_directories && set.reuse && set.candidate.is_some()))
    })
}

// 仅查询当前窗口自己取得的保护句柄。打开和终检时集合已取出，仍逐字节计算。
#[cfg(windows)]
pub(in crate::recovery) fn restore_digest(
    path: &Path,
) -> Result<Option<crate::recovery::clone::native::digest::FileDigest>> {
    let mut digest = None;
    with_set(|set| {
        if set.reuse && path.is_absolute() {
            record_file(set, path)?;
            if let Some(input) = set.files.get(path) {
                digest = input.digest(path)?;
            }
        }
        Ok(())
    })?;
    Ok(digest)
}

pub(crate) fn file(path: &Path) -> Result<()> {
    #[cfg(windows)]
    history::file(path)?;
    with_set(|set| record_file(set, path))
}

fn record_file(set: &mut ReadSet, path: &Path) -> Result<()> {
    let path = std::path::absolute(path)?;
    if let std::collections::btree_map::Entry::Vacant(entry) = set.files.entry(path.clone()) {
        entry.insert(ReadGuard::open(&path, set.reuse)?);
    }
    if let Some(parent) = path.parent() {
        remember_directory(set, parent)?;
    }
    Ok(())
}

pub(crate) fn directory(path: &Path) -> Result<()> {
    if history::is_active() {
        history::entries(path)?;
        return Ok(());
    }
    with_set(|set| remember_directory(set, path))
}

pub(in crate::recovery) fn entries(path: impl AsRef<Path>) -> Result<history::Entries> {
    entries_with(path.as_ref(), |path| Ok(std::fs::read_dir(path)?))
}

pub(in crate::recovery) fn entries_with(
    path: &Path,
    open: impl FnOnce(&Path) -> Result<std::fs::ReadDir>,
) -> Result<history::Entries> {
    if history::is_active() {
        return history::entries(path);
    }
    directory(path)?;
    Ok(history::Entries::native(open(path)?))
}

#[cfg_attr(all(test, windows), track_caller)]
pub(crate) fn source(
    root: &Path,
    value: &crate::recovery::clone::native::source::Inventory,
) -> Result<()> {
    history::require_explicit_facts("Git 来源")?;
    with_set(|set| {
        for file in &value.files {
            let path = std::path::absolute(root.join(&file.path))?;
            if !set.files.contains_key(&path) {
                return Err(
                    "来源文件读取未登记到当前静态权威窗口；并行来源读取必须显式传递保护上下文"
                        .into(),
                );
            }
        }
        if let Some(previous) = set.sources.get(root) {
            if previous != value {
                return Err("恢复静态核验期间完整来源漂移".into());
            }
        } else {
            set.sources.insert(root.to_owned(), value.clone());
        }
        Ok(())
    })
}

pub(crate) fn optional(path: &Path) -> Result<()> {
    if history::optional_file(path)? {
        return Ok(());
    }
    with_set(|set| {
        if path.try_exists()? {
            record_file(set, path)
        } else {
            set.absent.insert(path.to_owned());
            Ok(())
        }
    })
}

pub(crate) fn tool_settings(backend: &Path) -> Result<()> {
    for relative in ["config/tools.toml", ".local-tests/tools.toml"] {
        optional(&backend.join(relative))?;
    }
    Ok(())
}

fn remember_directory(set: &mut ReadSet, path: &Path) -> Result<()> {
    if !set.track_directories {
        return Ok(());
    }
    if let std::collections::btree_map::Entry::Vacant(entry) =
        set.directories.entry(path.to_owned())
    {
        entry.insert(names(path)?);
    }
    Ok(())
}

fn names(path: &Path) -> Result<Directory> {
    if crate::recovery::clone::native::digest::linked_path(path)?.contains(&true) {
        return Err("恢复静态输入目录经过链接".into());
    }
    let metadata = std::fs::symlink_metadata(path)?;
    let identity =
        crate::recovery::clone::native::resources::common::device_inode_for(path, &metadata)?;
    let names = std::fs::read_dir(path)?
        .map(|entry| entry.map(|entry| entry.file_name()))
        .collect::<std::io::Result<_>>()?;
    let after = std::fs::symlink_metadata(path)?;
    if crate::recovery::clone::native::resources::common::device_inode_for(path, &after)?
        != identity
    {
        return Err("恢复静态输入目录读取期间被替换".into());
    }
    Ok(Directory { names, identity })
}

#[cfg(all(test, windows))]
#[path = "../../../../tests/unit/recovery/runtime/dataset_authority/arm_digests.rs"]
mod arm_digest_tests;
