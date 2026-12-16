//! 复核已批准的规范收据及两棵实像证据树。新旧目录不同，只比较完整资源投影，不混用收据路径。
use super::*;

pub(super) struct Approved {
    pub(super) signed: Value,
    seal: Inputs,
    image: Image,
    expected: Value,
}

impl Approved {
    pub(super) fn open(
        backend: &Path,
        evidence: &Evidence<'_>,
        observed: &Value,
        signed: &Value,
    ) -> Result<Self> {
        let spec = document::binding_shape(signed, "受管测量观察签收")?;
        if spec.path.parent() != evidence.report.path.parent() {
            return Err("测量观察签收不在原中断报告同级目录".into());
        }
        let seal = Inputs::open([protected_file(backend, &spec.path)?])?;
        let (_, file) = document::bound_file(backend, signed, "受管测量观察签收")?;
        let value = &file.value;
        let original = json!({"registration":evidence.report.value["observation"]["bindings"]["runtime_registration"],
            "target_plan":binding(evidence.plan)});
        let summary = &value["summary"];
        let image = &value["image"];
        let rebuilt = receipt(&original, observed, summary, image)?;
        if file.raw != document::canonical_bytes(&rebuilt)?
            || binding(&file) != *signed
            || summary["redis_state"] != "empty"
            || image["redis"] != empty_image()
            || image["generation_sha256"] != hash(&evidence.generation.value)?
            || summary["generation_sha256"] != image["generation_sha256"]
            || summary["objects_sha256"] != hash(&image["objects"])?
            || summary["contents_sha256"] != hash(&image["contents"])?
            || image["inventory"]["observations"] != evidence.first.value["image"]["databases"]
            || image["objects"] != evidence.first.value["image"]["objects"]
            || image["contents"]
                .as_array()
                .is_none_or(|rows| rows.len() != 39)
            || image["object_observations"]
                .as_array()
                .is_none_or(|rows| rows.len() != 40)
        {
            return Err("测量签收、原完整空像、五桶、四库或重启代次不符，禁止补写".into());
        }
        let root = file.path.with_added_extension("observations");
        let image = Image::open(backend, &root, image.clone())?;
        seal.check()?;
        Ok(Self {
            seal,
            image,
            expected: evidence.initialized.value["redis"].clone(),
            signed: signed.clone(),
        })
    }
    pub(super) fn expected(&self) -> &Value {
        &self.expected
    }
    pub(super) fn check(&self) -> Result<()> {
        self.seal.check_identities()?;
        self.image.check()
    }
    pub(super) fn finish(&self, backend: &Path) -> Result<()> {
        self.seal.check()?;
        self.image.finish(backend)
    }
    pub(super) fn compare(&self, current: &Value) -> Result<()> {
        equivalent(&self.image.value, current)
    }
}

pub(super) fn equivalent(original: &Value, current: &Value) -> Result<()> {
    for name in [
        "format_version",
        "kind",
        "binding",
        "generation_sha256",
        "tasks_sha256",
        "objects",
        "contents",
        "remote_writes",
    ] {
        if original
            .get(name)
            .is_none_or(|v| v.is_null() || Some(v) != current.get(name))
        {
            return Err(format!("测量完整像字段 {name} 不一致").into());
        }
    }
    for name in ["observations", "report", "target_plan", "remote_writes"] {
        if original["inventory"]
            .get(name)
            .is_none_or(|v| v.is_null() || Some(v) != current["inventory"].get(name))
        {
            return Err(format!("测量四库完整像字段 {name} 不一致").into());
        }
    }
    Ok(())
}

pub(super) struct Image {
    root: PathBuf,
    value: Value,
    held: Vec<Inputs>,
}

impl Image {
    pub(super) fn capture(
        scope: &Scope<'_>,
        dirs: (&Path, &Path),
        guard: &Guard<'_>,
    ) -> Result<Self> {
        guard()?;
        let observed = session::capture(scope.backend, dirs.0, dirs.1, scope.evidence, guard);
        let current = combine(observed, guard())?;
        scope.approved.compare(&current.image)?;
        Self::open(scope.backend, dirs.0, current.image)
    }

    pub(super) fn open(backend: &Path, root: &Path, value: Value) -> Result<Self> {
        let mut held = Vec::new();
        for path in [root.to_owned(), root.with_added_extension("mysql")] {
            held.push(Inputs::directory(&path)?);
            let snapshot = tree::snapshot(backend, &path, false)?;
            held.push(Inputs::open(tree::files(&path, &snapshot)?)?);
        }
        let image = Self {
            root: root.to_owned(),
            value,
            held,
        };
        image.finish(backend)?;
        Ok(image)
    }

    pub(super) fn check(&self) -> Result<()> {
        for held in &self.held {
            held.check_identities()?;
        }
        Ok(())
    }
    pub(super) fn finish(&self, backend: &Path) -> Result<()> {
        self.check()?;
        let mysql = self.root.with_added_extension("mysql");
        if hash(&tree::snapshot(backend, &self.root, false)?)? != self.value["files_sha256"]
            || hash(&tree::snapshot(backend, &mysql, false)?)?
                != self.value["inventory"]["files_sha256"]
            || common::bound_file(backend, &self.value["inventory"]["receipt"], "四库独立签收")?
                != mysql.join("inventory/inventory.json")
        {
            return Err("两标记操作的对象及四库证据成员或内容变化".into());
        }
        self.check()
    }
    pub(super) fn redis(&self) -> &Value {
        &self.value["redis"]
    }
    pub(super) fn descriptor(&self) -> Result<Value> {
        Ok(json!({"directory":self.root,"image":self.value,"image_sha256":hash(&self.value)?}))
    }
}
