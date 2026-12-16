//! 服务运行目录唯一的测量标记操作。出现任何残留后都不能再进入命令发送路径。
use super::*;
use crate::recovery::clone::native::lifecycle::identity;
use std::{collections::BTreeSet, fs};

pub(super) struct Ledger {
    root: PathBuf,
    held: Vec<Inputs>,
    intent: Document,
    result: Option<Document>,
}

pub(super) fn names(root: &Path) -> Result<BTreeSet<String>> {
    fs::read_dir(root)?
        .map(|entry| {
            entry?
                .file_name()
                .into_string()
                .map_err(|_| "标记目录成员名称不是 UTF-8".into())
        })
        .collect()
}

pub(super) fn layout(entries: &BTreeSet<String>) -> Result<bool> {
    let has_result = entries.contains("result.json");
    if *entries != members(has_result) {
        return Err("标记目录存在并列、缺失或未决成员，保留现场，禁止重放".into());
    }
    Ok(has_result)
}

fn members(has_result: bool) -> BTreeSet<String> {
    let mut set = BTreeSet::from(["intent.json".to_string()]);
    if has_result {
        set.insert("result.json".to_string());
    }
    set
}

fn intent(scope: &Scope<'_>, controller: &Value, before: &Image) -> Result<Value> {
    identity::validate(controller, scope.run)?;
    if controller["manifest_sha256"] != scope.evidence.manifest.sha256()
        || before.redis() != &empty_image()
    {
        return Err("控制器清单或两标记空前像不符".into());
    }
    Ok(
        json!({"format_version":1,"kind":"measurement-marker-intent","controller":controller,
        "binding":scope.evidence.verify()?.binding(),"observation":scope.approved.signed,
        "before":before.descriptor()?,"expected":scope.approved.expected(),
        "operation":"restore_original_redis_markers","automatic_retry_permitted":false}),
    )
}

fn result(intent: &Document, status: &str, post: Option<&Image>) -> Result<Value> {
    let writes = match status {
        "confirmed" => json!(1),
        "blocked_before_write" => json!(0),
        "unknown" => Value::Null,
        _ => return Err("未登记的测量标记结果".into()),
    };
    Ok(
        json!({"format_version":1,"kind":"measurement-marker-result","intent":binding(intent),
        "status":status,"remote_writes":writes,"after":post.map(Image::descriptor).transpose()?,
        "automatic_retry_permitted":false,"successor_authorized":false,
        "restore_qualified":false,"measurement_qualified":false}),
    )
}

impl Ledger {
    pub(super) fn open(scope: &Scope<'_>) -> Result<Option<Self>> {
        let root = scope.run.join("target-cache-markers");
        match fs::symlink_metadata(&root) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                check_marker_layout(scope.run, scope.work, None)?;
                return Ok(None);
            }
            Err(error) => return Err(error.into()),
            Ok(_) => {}
        }
        common::local_directory(scope.backend, &root, "受管两标记目录")?;
        let mut held = vec![Inputs::directory(&root)?];
        let entries = names(&root)?;
        let has_result = layout(&entries)?;
        let mut read = |name: &str| -> Result<Document> {
            let path = protected_file(scope.backend, &root.join(name))?;
            held.push(Inputs::open([path.clone()])?);
            let file = document::read(&path, scope.backend, "测量标记单次操作签收")?;
            if file.raw != document::canonical_bytes(&file.value)? {
                return Err("测量标记签收不是原规范字节".into());
            }
            Ok(file)
        };
        let intent = read("intent.json")?;
        let result = has_result.then(|| read("result.json")).transpose()?;
        let ledger = Self {
            root,
            held,
            intent,
            result,
        };
        ledger.check(scope)?;
        Ok(Some(ledger))
    }

    pub(super) fn create(scope: &Scope<'_>, controller: &Value, before: &Image) -> Result<Self> {
        let root = scope.run.join("target-cache-markers");
        let plan = intent(scope, controller, before)?;
        document::canonical_bytes(&plan)?;
        (scope.dynamic)()?;
        check_marker_layout(scope.run, scope.work, None)?;
        common::ensure_new_directory(scope.backend, &root, "测量标记唯一意图目录")?;
        let directory = Inputs::directory(&root)?;
        if !names(&root)?.is_empty() {
            return Err("测量标记目录非空，禁止发送".into());
        }
        journal::write_new(&root.join("intent.json"), &plan)?;
        let ledger = Self::open(scope)?.ok_or("两标记唯一意图未发布")?;
        directory.check()?;
        if ledger.intent.value != plan || ledger.result.is_some() {
            return Err("测量标记写前意图回读异常，禁止发送".into());
        }
        before.finish(scope.backend)?;
        ledger.check(scope)?;
        Ok(ledger)
    }

    pub(super) fn check(&self, scope: &Scope<'_>) -> Result<()> {
        for held in &self.held {
            held.check_identities()?;
        }
        check_marker_layout(scope.run, scope.work, Some(&self.root))?;
        if names(&self.root)? != members(self.result.is_some()) {
            return Err("标记操作成员在持有期间变化，禁止重放".into());
        }
        Ok(())
    }

    pub(super) fn record(
        &self,
        scope: &Scope<'_>,
        status: &str,
        post: Option<&Image>,
    ) -> Result<Value> {
        let value = result(&self.intent, status, post)?;
        document::canonical_bytes(&value)?;
        self.check(scope)?;
        self.intent.assert_unchanged()?;
        if status == "confirmed" {
            post.ok_or("缺少完整两标记后像")?.finish(scope.backend)?;
        }
        self.check(scope)?;
        journal::write_new(&self.root.join("result.json"), &value)?;
        let saved = Self::open(scope)?.ok_or("两标记结果缺失，禁止重放")?;
        let receipt = saved.result.as_ref().ok_or("测量标记结果缺失")?;
        if receipt.value != value || binding(&saved.intent) != binding(&self.intent) {
            return Err("测量标记结果或原意图不一致，禁止重放".into());
        }
        saved.check(scope)?;
        Ok(
            json!({"status":status,"intent":binding(&self.intent),"result":binding(receipt),
            "current":value["after"],"remote_writes":value["remote_writes"],"automatic_retry_permitted":false,
            "successor_authorized":false,"restore_qualified":false,"measurement_qualified":false}),
        )
    }

    // 核对原意图和结果的实际文件，不写回，不将失响推断成成功或未发送。
    pub(super) fn reconcile(&self, scope: &Scope<'_>, current: &Image) -> Result<Value> {
        let read = |descriptor: &Value| -> Result<Image> {
            let root = Path::new(text(&descriptor["directory"], "现场像目录")?);
            if root.parent() != scope.evidence.report.path.parent() {
                return Err("标记实像目录与原观察不在同级".into());
            }
            scope.approved.compare(&descriptor["image"])?;
            Image::open(scope.backend, root, descriptor["image"].clone())
        };
        let plan = &self.intent.value;
        let before = read(&plan["before"])?;
        let before_path = Path::new(text(&plan["before"]["directory"], "意图前像目录")?);
        let approved = document::binding_shape(&scope.approved.signed, "原空像签收")?;
        if before_path == approved.path.with_added_extension("observations")
            || *plan != intent(scope, &plan["controller"], &before)?
        {
            return Err("原标记意图的控制器、空前像、代次或登记不符".into());
        }
        if let Some(saved) = &self.result {
            let value = &saved.value;
            let status = text(&value["status"], "标记结果")?;
            let after = (!value["after"].is_null())
                .then(|| read(&value["after"]))
                .transpose()?;
            if after.is_some()
                && value["after"]["directory"] != json!(before_path.with_added_extension("after"))
                || *value != result(&self.intent, status, after.as_ref())?
                || (status == "confirmed"
                    && (after.as_ref().map(Image::redis) != Some(scope.approved.expected())
                        || current.redis() != scope.approved.expected()))
                || (status == "blocked_before_write"
                    && (current.redis() != &empty_image()
                        || after
                            .as_ref()
                            .is_some_and(|image| image.redis() != &empty_image())))
            {
                return Err("原测量标记结果与意图或完整现场不符，禁止重放".into());
            }
        }
        current.finish(scope.backend)?;
        self.check(scope)?;
        Ok(
            json!({"status":"observed_only","intent":binding(&self.intent),
            "result":self.result.as_ref().map(binding),
            "original_status":self.result.as_ref().map_or("unknown",|doc|doc.value["status"].as_str().unwrap_or("unknown")),
            "redis_state":if current.redis()==scope.approved.expected() {"registered_markers"} else {"empty"},
            "current":current.descriptor()?,"remote_writes":0,"automatic_retry_permitted":false,
            "successor_authorized":false,"restore_qualified":false,"measurement_qualified":false}),
        )
    }
}
