//! 同代续采仅消费原控制器已正式退出的只读现场。
use super::{pre_producer_attempt, retry_observer, retry_prefix};
use crate::{
    Result,
    local_test_path::{LocalTestPathKind, validate_absolute_path},
    recovery::{
        clone::native::{
            json as document,
            target_verify::{database::SourcePrefixVerifier, guard::Inputs},
        },
        inputs::source_runtime::RESUME_KIND,
    },
};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

pub(super) struct Resume {
    opening: retry_prefix::Prefix,
    observer: retry_observer::Observation,
    protected: Inputs,
    intent: Value,
}

impl Resume {
    pub(super) fn prepare(
        backend: &Path,
        generation: &Path,
        start: &Value,
        exit: &Path,
    ) -> Result<Self> {
        let observer = observer_directory(exit)?;
        let closed = pre_producer_attempt::inspect_closed(backend, generation, start, observer)?;
        let opening = closed.opening;
        let observer = closed.observer;
        let intent = intent(start, &opening, &observer);
        let paths = opening
            .files
            .iter()
            .map(|file| {
                Ok(opening
                    .directory
                    .join(document::text(&file["path"], "原开场文件")?))
            })
            .chain(
                document::object(observer.files(), "原外层退出收据")?
                    .values()
                    .map(|file| Ok(PathBuf::from(document::text(&file["path"], "原外层文件")?))),
            )
            .collect::<Result<Vec<_>>>()?;
        let protected = Inputs::open(paths)?;
        let resume = Self {
            opening,
            observer,
            protected,
            intent,
        };
        resume.check_full(backend)?;
        Ok(resume)
    }

    pub(super) fn intent(&self) -> &Value {
        &self.intent
    }

    pub(super) fn databases(&self) -> &Path {
        &self.opening.databases
    }

    pub(super) fn check(&self, backend: &Path) -> Result<()> {
        #[cfg(windows)]
        self.protected.check_identities()?;
        #[cfg(not(windows))]
        self.protected.check()?;
        self.opening.check_layout(backend)?;
        self.observer.verify_originals()
    }

    pub(super) fn check_full(&self, backend: &Path) -> Result<()> {
        self.opening.verify(backend)?;
        self.protected.check()?;
        self.observer.verify_originals()
    }

    pub(super) fn database_protection<'a>(
        &'a self,
        backend: &'a Path,
    ) -> impl SourcePrefixVerifier + 'a {
        DatabaseProtection {
            resume: self,
            backend,
        }
    }
}

struct DatabaseProtection<'a> {
    resume: &'a Resume,
    backend: &'a Path,
}

impl SourcePrefixVerifier for DatabaseProtection<'_> {
    fn verify(&self, directory: &Path, _: &Value) -> Result<()> {
        if directory != self.resume.databases() {
            return Err("数据库续采只能读取同代原验证目录".into());
        }
        self.resume.check(self.backend)
    }
}

pub(super) fn verify_saved(
    backend: &Path,
    generation: &Path,
    start: &Value,
    value: &Value,
) -> Result<()> {
    let exit = Path::new(document::text(
        &value["observer"]["exit.json"]["path"],
        "原外层退出收据",
    )?);
    let observer = retry_observer::read_closed(start, generation, observer_directory(exit)?)?;
    let opening = pre_producer_attempt::closed_opening(backend, generation, start)?;
    if intent(start, &opening, &observer) != *value {
        return Err("保存的同代续采缺少完整原开场和受管退出证据".into());
    }
    observer.verify_files()?;
    opening.verify(backend)
}

fn intent(
    start: &Value,
    opening: &retry_prefix::Prefix,
    observer: &retry_observer::Observation,
) -> Value {
    json!({
        "format_version":1, "kind":RESUME_KIND, "source_generation":start,
        "observer":observer.files(),
        "opening":{"intent":opening.intent,"failure":opening.failure,"files":opening.files},
    })
}

fn observer_directory(exit: &Path) -> Result<&Path> {
    validate_absolute_path(exit, LocalTestPathKind::ExistingFile)?;
    if exit.file_name().is_none_or(|name| name != "exit.json") {
        return Err("同代续采前驱必须明确指向原外层退出收据 exit.json".into());
    }
    exit.parent()
        .ok_or_else(|| "原外层退出收据缺少父目录".into())
}
