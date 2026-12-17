//! 从受控原件重新推导后继配置。关系签发方只能取得投影与绑定。
use super::*;

pub(in crate::recovery) struct SuccessorConfiguration {
    context: Context,
    receipt: Document,
    held: Inputs,
    private: Inputs,
    directory: Inputs,
    config: Inputs,
}

impl SuccessorConfiguration {
    pub(in crate::recovery) fn read(root: &Path, review: &Path, path: &Path) -> Result<Self> {
        let path = validate_local_test_path(path, root, LocalTestPathKind::ExistingFile)?;
        let directory = path.parent().ok_or("后继配置收据没有父目录")?;
        if path
            .file_name()
            .is_none_or(|name| name != "successor-environment.json")
        {
            return Err("后继配置必须使用原签发文件".into());
        }
        let held = Inputs::open([path.clone()])?;
        let receipt = document::read(&path, root, "后继配置收据")?;
        let registered = document::binding_shape(&receipt.value["review"], "后继配置审阅")?;
        if !same_local_test_file(root, review, &registered.path)? {
            return Err("指定审阅与配置签收文件不同".into());
        }
        let context = Context::open(root, &registered.path, None)?;
        let origin = &context.origin;
        check_root(
            &context.execution,
            directory,
            &origin.original,
            &origin.measurement,
        )?;
        let candidate = Path::new(native::text(
            &context.projection["future_root"],
            "后继运行根",
        )?);
        disjoint_output(
            directory,
            &origin.old_work,
            &origin.original,
            &origin.measurement,
            candidate,
        )?;
        verify_output(root, directory, true)?;
        let parent = Inputs::directory(directory)?;
        let config_path = directory.join("config");
        validate_local_test_path(&config_path, root, LocalTestPathKind::ExistingDirectory)?;
        let config = Inputs::directory(&config_path)?;
        let (settings, client, _) = settings_for(root, &context)?;
        let private = check_private(&context, directory, &settings, &client)?;
        let value = Self {
            context,
            receipt,
            held,
            private,
            directory: parent,
            config,
        };
        value.check(root)?;
        Ok(value)
    }

    pub(in crate::recovery) fn check(&self, root: &Path) -> Result<()> {
        self.directory.check()?;
        self.config.check()?;
        self.held.check()?;
        self.private.check()?;
        let directory = self.receipt.path.parent().ok_or("缺少后继配置目录")?;
        verify_output(root, directory, true)?;
        self.context.check()?;
        let config = Path::new(native::text(
            &self.receipt.value["config_dir"],
            "已签收配置目录",
        )?);
        validate_local_test_path(config, root, LocalTestPathKind::ExistingDirectory)?;
        if config != directory.join("config") {
            return Err("后继配置目录不属于签收输出".into());
        }
        let digest = render::digest(&self.context.execution, "test", config)?;
        if self.receipt.value != configuration_receipt(&self.context, config, &digest)? {
            return Err("后继配置收据与审阅、来源或配置原件不符".into());
        }
        self.receipt.assert_unchanged()
    }

    pub(in crate::recovery) fn finish(&self, root: &Path) -> Result<()> {
        plan::inputs(&json!({"backend":root,"plan":self.context.bootstrap.value["plan"]}))?;
        self.context.verify_maintenance(root)?;
        self.check(root)
    }

    pub(in crate::recovery) fn binding(&self) -> Value {
        document::binding(&self.receipt)
    }

    pub(in crate::recovery) fn review(&self) -> Result<Value> {
        let mut binding = document::binding(&self.context.review);
        binding["canonical_sha256"] = json!(digest::plan_hash(&self.context.review.value)?);
        Ok(binding)
    }

    pub(in crate::recovery) fn measurement(&self) -> &Value {
        &self.context.origin.measurement
    }

    pub(in crate::recovery) fn projection(&self) -> &Value {
        &self.context.projection
    }

    pub(in crate::recovery) fn original_relationship_binding(&self) -> &Value {
        &self.context.origin.relation_binding
    }

    pub(in crate::recovery) fn protect_output(&self, output: &Path) -> Result<()> {
        let origin = &self.context.origin;
        let candidate = Path::new(native::text(
            &self.context.projection["future_root"],
            "后继运行根",
        )?);
        disjoint_output(
            output,
            &origin.old_work,
            &origin.original,
            &origin.measurement,
            candidate,
        )?;
        for directory in [&self.context.secrets.directory, &self.context.execution] {
            if relationship::paths_overlap(&directory.to_string_lossy(), &output.to_string_lossy())
            {
                return Err("关系输出不得写入执行树或私有目录".into());
            }
        }
        Ok(())
    }
}
