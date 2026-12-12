//! 仅在 Windows 来源会话的同步事实加载期间复用已验证的原影像句柄。
use std::{
    cell::RefCell,
    collections::{BTreeMap, BTreeSet, btree_map::Entry},
    path::{Path, PathBuf},
    rc::Rc,
};

use serde_json::Value;

use super::held::Image;
use crate::{
    Result,
    recovery::clone::native::{resources::common, target_verify::tree},
};

#[path = "window/history.rs"]
mod history;
pub(in crate::recovery::source::evidence) use history::manifest as held_history_manifest;

thread_local! {
    static ACTIVE: RefCell<Option<Active>> = const { RefCell::new(None) };
}

#[derive(Default)]
pub(in crate::recovery::source::evidence) struct Window {
    state: Rc<RefCell<State>>,
}

#[derive(Default)]
struct State {
    images: BTreeMap<PathBuf, Record>,
    manifests: BTreeMap<PathBuf, Rc<history::HeldManifest>>,
    sealed: bool,
}

struct Active {
    state: Rc<RefCell<State>>,
    visited: BTreeSet<PathBuf>,
    visited_manifests: BTreeSet<PathBuf>,
}

struct Reset;

impl Drop for Reset {
    fn drop(&mut self) {
        ACTIVE.with(|active| *active.borrow_mut() = None);
    }
}

impl Window {
    pub(in crate::recovery::source::evidence) fn load<T>(
        &self,
        operation: impl FnOnce() -> Result<T>,
    ) -> Result<T> {
        ACTIVE.with(|active| -> Result<()> {
            let mut active = active.borrow_mut();
            if active.is_some() {
                return Err("来源影像持有窗口不能嵌套".into());
            }
            *active = Some(Active {
                state: Rc::clone(&self.state),
                visited: BTreeSet::new(),
                visited_manifests: BTreeSet::new(),
            });
            Ok(())
        })?;
        let _reset = Reset;
        let value = operation()?;
        let (visited, visited_manifests) = ACTIVE
            .with(|active| {
                active.borrow_mut().as_mut().map(|active| {
                    (
                        std::mem::take(&mut active.visited),
                        std::mem::take(&mut active.visited_manifests),
                    )
                })
            })
            .ok_or("来源影像持有窗口的当前事实加载不见了")?;
        let mut state = self.state.borrow_mut();
        if state.images.keys().ne(visited.iter()) {
            return Err("来源持有窗口的完整影像集合发生变化".into());
        }
        if state.manifests.keys().ne(visited_manifests.iter()) {
            return Err("来源持有窗口的历史完整清单集合发生变化".into());
        }
        state.sealed = true;
        Ok(value)
    }

    pub(in crate::recovery::source::evidence) fn finish(&self) -> Result<()> {
        let (records, manifests) = {
            let state = self.state.borrow();
            let records = state
                .images
                .values()
                .map(|record| (record.binding.backend.clone(), Rc::clone(&record.image)))
                .collect::<Vec<_>>();
            let manifests = state.manifests.values().cloned().collect::<Vec<_>>();
            (records, manifests)
        };
        let mut diagnostics = records
            .into_iter()
            .filter_map(|(backend, image)| {
                image
                    .verify_final_snapshot(&backend)
                    .err()
                    .map(|error| error.to_string())
            })
            .collect::<Vec<_>>();
        diagnostics.extend(
            manifests
                .into_iter()
                .filter_map(|manifest| manifest.finish().err().map(|error| error.to_string())),
        );
        if diagnostics.is_empty() {
            Ok(())
        } else {
            Err(format!("来源持有影像的末次完整复核失败：{}", diagnostics.join("；")).into())
        }
    }
}

#[derive(Clone, Copy)]
pub(super) struct Request<'a> {
    pub(super) backend: &'a Path,
    pub(super) directory: &'a Path,
    pub(super) descriptor: &'a Value,
    pub(super) selected: &'a Value,
    pub(super) predecessor: &'a Value,
    pub(super) registration: &'a Value,
}

impl Request<'_> {
    fn verify_full(self, content: impl FnOnce(&Image) -> Result<Value>) -> Result<(Value, Image)> {
        verify_full(self.backend, self.directory, self.descriptor, content)
    }

    fn verify_held(
        self,
        image: &Image,
        content: impl FnOnce(&Image) -> Result<Value>,
    ) -> Result<Value> {
        image.checkpoint_identities()?;
        image.check_members()?;
        let value = content(image);
        let boundary = image
            .check_members()
            .and_then(|()| self.verify_descriptor())
            .and_then(|()| image.checkpoint_identities());
        let value = value?;
        boundary?;
        Ok(value)
    }

    fn verify_descriptor(self) -> Result<()> {
        common::bound_file(self.backend, self.descriptor, "来源完整像")?;
        Ok(())
    }
}

pub(super) fn verify_once(
    backend: &Path,
    directory: &Path,
    descriptor: &Value,
    content: impl FnOnce(&Image) -> Result<Value>,
) -> Result<Value> {
    verify_full(backend, directory, descriptor, content).map(|(value, _)| value)
}

fn verify_full(
    backend: &Path,
    directory: &Path,
    descriptor: &Value,
    content: impl FnOnce(&Image) -> Result<Value>,
) -> Result<(Value, Image)> {
    let snapshot = tree::snapshot(backend, directory, false)?;
    let mut image = Image::open(directory, &snapshot)?;
    let value = content(&image)?;
    image.verify_final_snapshot(backend)?;
    common::bound_file(backend, descriptor, "来源完整像")?;
    image.check_identities()?;
    image.mark_receipts_verified();
    Ok((value, image))
}

struct Binding {
    backend: PathBuf,
    directory: PathBuf,
    descriptor: Value,
    selected: Value,
    predecessor: Value,
    registration: Value,
}

impl Binding {
    fn matches(&self, request: Request<'_>) -> bool {
        self.backend == request.backend
            && self.directory == request.directory
            && &self.descriptor == request.descriptor
            && &self.selected == request.selected
            && &self.predecessor == request.predecessor
            && &self.registration == request.registration
    }
}

impl From<Request<'_>> for Binding {
    fn from(request: Request<'_>) -> Self {
        Self {
            backend: request.backend.to_owned(),
            directory: request.directory.to_owned(),
            descriptor: request.descriptor.clone(),
            selected: request.selected.clone(),
            predecessor: request.predecessor.clone(),
            registration: request.registration.clone(),
        }
    }
}

struct Record {
    binding: Binding,
    image: Rc<Image>,
}

impl State {
    fn lookup(&self, directory: &Path, request: Request<'_>) -> Result<Option<Rc<Image>>> {
        match self.images.get(directory) {
            Some(record) if record.binding.matches(request) => Ok(Some(Rc::clone(&record.image))),
            Some(_) => Err("来源持有影像与原目录、描述符或核验输入不同".into()),
            None if self.sealed => Err("来源持有窗口发现未登记的完整影像".into()),
            None => Ok(None),
        }
    }

    fn insert(&mut self, directory: PathBuf, request: Request<'_>, image: Image) -> Result<()> {
        if self.sealed {
            return Err("来源持有窗口发现未登记的完整影像".into());
        }
        let Entry::Vacant(entry) = self.images.entry(directory) else {
            return Err("来源持有窗口的完整影像重复登记".into());
        };
        entry.insert(Record {
            binding: request.into(),
            image: Rc::new(image),
        });
        Ok(())
    }
}

pub(super) fn verify(
    request: Request<'_>,
    content: impl FnOnce(&Image) -> Result<Value>,
) -> Result<Value> {
    let active = ACTIVE.with(|active| {
        active
            .borrow()
            .as_ref()
            .map(|active| Rc::clone(&active.state))
    });
    let Some(active) = active else {
        return request.verify_full(content).map(|(value, _)| value);
    };
    let directory = request.directory.canonicalize()?;
    // 完整语义核验进行 I/O 时，不持有会话的借用。
    let image = active.borrow().lookup(&directory, request)?;
    let value = if let Some(image) = image {
        request.verify_held(&image, content)?
    } else {
        let (value, image) = request.verify_full(content)?;
        active
            .borrow_mut()
            .insert(directory.clone(), request, image)?;
        value
    };
    ACTIVE.with(|active| -> Result<()> {
        active
            .borrow_mut()
            .as_mut()
            .ok_or("来源影像持有窗口的当前事实加载不见了")?
            .visited
            .insert(directory);
        Ok(())
    })?;
    Ok(value)
}

#[cfg(test)]
mod tests {
    use std::fs;

    use serde_json::json;

    use super::*;

    struct Sample {
        directory: PathBuf,
        descriptor: Value,
        details: Value,
    }

    impl Sample {
        fn new(root: &Path, name: &str) -> Self {
            let directory = root.join(name);
            fs::create_dir(&directory).unwrap();
            let image = directory.join("image.json");
            fs::write(&image, b"{}\n").unwrap();
            Self {
                directory,
                descriptor: common::binding(&image).unwrap(),
                details: Value::Null,
            }
        }

        fn request<'a>(&'a self, backend: &'a Path) -> Request<'a> {
            Request {
                backend,
                directory: &self.directory,
                descriptor: &self.descriptor,
                selected: &self.details,
                predecessor: &self.details,
                registration: &self.details,
            }
        }
    }

    fn fixture() -> (tempfile::TempDir, &'static Path) {
        let backend = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
        let local = backend.join(".local-tests");
        fs::create_dir_all(&local).unwrap();
        (tempfile::tempdir_in(local).unwrap(), backend)
    }

    #[test]
    fn held_image_window_reuses_one_guard_only_for_the_exact_sealed_request() {
        let (temporary, backend) = fixture();
        let first = Sample::new(temporary.path(), "first");
        let unknown = Sample::new(temporary.path(), "unknown");
        let receipt = first.directory.join("image.json");
        let wrong_path = unknown.directory.join("image.json");
        let missing = first.directory.join("missing.json");
        let request = first.request(backend);
        let window = Window::default();
        verify(request, |image| {
            assert!(!image.reuse_receipts([receipt.clone()])?);
            Ok(Value::Null)
        })
        .unwrap();
        let mut full_called = false;
        let value = window
            .load(|| {
                verify(request, |image| {
                    assert!(!image.reuse_receipts([receipt.clone()])?);
                    full_called = true;
                    Ok(json!("first"))
                })
            })
            .unwrap();
        assert!(full_called);
        assert_eq!(value, "first");
        assert!(window.state.borrow().sealed);

        let mut first_hit = None;
        let value = window
            .load(|| {
                verify(request, |image| {
                    assert!(image.reuse_receipts([receipt.clone()])?);
                    assert!(image.reuse_receipts([wrong_path.clone()]).is_err());
                    assert!(image.reuse_receipts([missing.clone()]).is_err());
                    first_hit = Some(std::ptr::from_ref(image));
                    Ok(json!("first_hit"))
                })
            })
            .unwrap();
        assert_eq!(value, "first_hit");
        let cached = first_hit.expect("首个命中须调用原影像语义核验");
        let directory = first.directory.canonicalize().unwrap();
        assert_eq!(
            cached,
            Rc::as_ptr(&window.state.borrow().images[&directory].image)
        );
        let repeat = || {
            verify(request, |image| {
                assert_eq!(std::ptr::from_ref(image), cached);
                Ok(json!("rechecked"))
            })
        };
        assert_eq!(window.load(repeat).unwrap(), "rechecked");

        let other = json!({"different":true});
        for changed in [
            Request {
                descriptor: &other,
                ..request
            },
            Request {
                selected: &other,
                ..request
            },
            Request {
                predecessor: &other,
                ..request
            },
            Request {
                registration: &other,
                ..request
            },
            Request {
                backend: temporary.path(),
                ..request
            },
        ] {
            let error = window
                .load(|| verify(changed, |_| unreachable!()))
                .unwrap_err();
            assert!(error.to_string().contains("核验输入不同"));
        }
        let error = window
            .load(|| verify(unknown.request(backend), |_| unreachable!()))
            .unwrap_err();
        assert!(error.to_string().contains("未登记"));
        assert_eq!(window.load(repeat).unwrap(), "rechecked");
        window.finish().unwrap();
    }

    #[test]
    fn held_image_window_rejects_nesting_and_resets_after_a_verification_error() {
        let (temporary, backend) = fixture();
        let sample = Sample::new(temporary.path(), "image");
        let request = sample.request(backend);
        let window = Window::default();
        let other = Window::default();
        let error = window.load(|| other.load(|| Ok(()))).unwrap_err();
        assert!(error.to_string().contains("不能嵌套"));

        let error = window
            .load(|| verify(request, |_| Err("模拟完整语义核验失败".into())))
            .unwrap_err();
        assert_eq!(error.to_string(), "模拟完整语义核验失败");
        assert!(window.state.borrow().images.is_empty());
        assert!(!window.state.borrow().sealed);
        verify(request, |_| Ok(Value::Null)).unwrap();
        assert!(window.state.borrow().images.is_empty());
        other.load(|| verify(request, |_| Ok(Value::Null))).unwrap();
    }

    #[test]
    fn held_image_window_rechecks_members_and_all_final_snapshots() {
        let (temporary, backend) = fixture();
        let first = Sample::new(temporary.path(), "first");
        let second = Sample::new(temporary.path(), "second");
        let first_request = first.request(backend);
        let second_request = second.request(backend);
        let window = Window::default();
        let read_both = || {
            verify(first_request, |_| Ok(Value::Null))?;
            verify(second_request, |_| Ok(Value::Null))
        };
        window.load(read_both).unwrap();

        let added_first = first.directory.join("new.json");
        let added_second = second.directory.join("new.json");
        let error = window
            .load(|| {
                verify(first_request, |_| {
                    fs::write(&added_first, b"changed")?;
                    Ok(Value::Null)
                })
            })
            .unwrap_err();
        assert!(error.to_string().contains("目录成员"));
        let error = window
            .load(|| verify(first_request, |_| unreachable!()))
            .unwrap_err();
        assert!(error.to_string().contains("目录成员"));
        fs::write(&added_second, b"changed").unwrap();
        let error = window.finish().unwrap_err().to_string();
        assert_eq!(error.matches("原始证据、目录或文件集合变化").count(), 2);

        fs::remove_file(&added_first).unwrap();
        fs::remove_file(&added_second).unwrap();
        let error = window
            .load(|| verify(first_request, |_| Ok(Value::Null)))
            .unwrap_err();
        assert!(error.to_string().contains("完整影像集合发生变化"));
        window.load(read_both).unwrap();
        window.finish().unwrap();
    }

    #[test]
    fn held_image_stage_windows_keep_independent_guards_and_reject_input_drift() {
        let (temporary, backend) = fixture();
        let sample = Sample::new(temporary.path(), "image");
        let request = sample.request(backend);
        let before = Window::default();
        let after = Window::default();
        let observe = || verify(request, |_| Ok(Value::Null));
        before.load(observe).unwrap();
        after.load(observe).unwrap();
        let directory = sample.directory.canonicalize().unwrap();
        assert_ne!(
            Rc::as_ptr(&before.state.borrow().images[&directory].image),
            Rc::as_ptr(&after.state.borrow().images[&directory].image)
        );

        let different = json!({"different":true});
        let error = before
            .load(|| {
                verify(
                    Request {
                        selected: &different,
                        ..request
                    },
                    |_| unreachable!(),
                )
            })
            .unwrap_err();
        assert!(error.to_string().contains("核验输入不同"));
        after.load(observe).unwrap();

        let file = sample.directory.join("image.json");
        assert!(fs::write(&file, b"changed").is_err());
        before.finish().unwrap();
        drop(before);
        assert!(fs::write(&file, b"changed").is_err());
        after.load(observe).unwrap();
        after.finish().unwrap();
        drop(after);
        fs::write(&file, b"changed").unwrap();
    }
}
