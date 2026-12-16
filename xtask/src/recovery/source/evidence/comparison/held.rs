//! 独立恢复只在当前写入锁内复用已完整复核且持续持有的候选原件。
use super::{CandidateArmPaths, arms, common, document, path, source};
use crate::{
    Result,
    recovery::{
        clone::native::{bridge::build_context, target_verify::guard::Inputs},
        fixture_control::source_pair::execution::HeldSourceRoot,
        frontend_build::HeldDistribution,
    },
};
use serde_json::Value;

pub(in crate::recovery) struct HeldCandidate {
    manifest: Value,
    roots: [HeldSourceRoot; 2],
    files: Inputs,
    distribution: HeldDistribution,
    environment: build_context::HeldEnvironment,
}

impl HeldCandidate {
    pub(in crate::recovery) fn open(manifest: &Value) -> Result<Self> {
        let arm = &manifest["candidate"];
        let roots = &arm["roots"];
        let backend = path(&roots["source_backend"])?;
        let frontend = path(&roots["frontend"])?;
        let builds = &arm["builds"];
        let receipt = common::read_bound(&backend, &builds["backend"], "候选后端构建")?;
        let sources = &arm["sources"];
        let environment = build_context::HeldEnvironment::bind(
            &backend,
            &arm["backend_environment"],
            document::text(
                &sources["backend"]["source"]["snapshot"]["head"],
                "后端提交",
            )?,
            &builds["backend"],
        )?;
        let mut files = Vec::new();
        for role in ["api", "worker"] {
            files.push(path(&receipt["artifacts"][role]["executable"])?);
        }
        let files = Inputs::open(files)?;
        if common::read_bound(&backend, &builds["backend"], "候选后端构建")? != receipt {
            return Err("打开保护窗口时后端构建收据变化".into());
        }
        let roots = [
            HeldSourceRoot::open_backend(
                &backend,
                &source::validate_inventory(&sources["backend"])?,
            )?,
            HeldSourceRoot::open_frontend(
                &frontend,
                &source::validate_inventory(&sources["frontend"])?,
            )?,
        ];
        let distribution = HeldDistribution::open(&frontend, &sources["frontend"])?;
        let held = Self {
            manifest: manifest.clone(),
            roots,
            files,
            distribution,
            environment,
        };
        held.check_end()?;
        Ok(held)
    }

    fn check_files(&self) -> Result<()> {
        for root in &self.roots {
            root.checkpoint()?;
        }
        self.files.check_identities()?;
        self.distribution.checkpoint()
    }

    pub(in crate::recovery) fn checkpoint(&self, manifest: &Value) -> Result<()> {
        if &self.manifest != manifest {
            return Err("独立恢复的候选或导出绑定与受保护原件不一致".into());
        }
        self.check_files()?;
        self.environment.checkpoint()?;
        self.check_files()
    }

    pub(in crate::recovery) fn check_end(&self) -> Result<()> {
        self.check_files()?;
        self.environment.check()?;
        let arm = &self.manifest["candidate"];
        let paths = CandidateArmPaths {
            backend: &path(&arm["roots"]["source_backend"])?,
            frontend: &path(&arm["roots"]["frontend"])?,
            backend_build: &path(&arm["builds"]["backend"]["path"])?,
            backend_environment: &path(&arm["backend_environment"]["path"])?,
            frontend_build: &path(&arm["builds"]["frontend"]["path"])?,
        };
        // 首尾两次候选重建均经 arms::backend 完整调用 verify_registered。
        if arms::capture_candidate(&paths, &self.manifest["source_export"])? != *arm {
            return Err("持有期间完整候选来源与登记不符".into());
        }
        self.environment.check()?;
        self.check_files()
    }
}
