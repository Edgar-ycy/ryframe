//! 正式候选数据生产者的启动和终态收据独立于原数据集合同。
use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use crate::{
    Result,
    recovery::{
        clone::native::{
            resources::common,
            target_verify::input::request_review::{self, Kind},
        },
        inputs::document::{self, Document},
        monitoring::execution::ProtectedInputs,
    },
};

mod saved;
pub(in crate::recovery) use saved::DatasetProof;

pub(super) const LAUNCH: &str = "dataset-producer-start.json";
pub(super) const TERMINAL: &str = "dataset-producer.json";

pub(super) struct CandidateInputs {
    backend: PathBuf,
    root: PathBuf,
    scope: String,
    review: Document,
    bootstrap: Document,
    runtime: Document,
    source_pair: Document,
}

impl CandidateInputs {
    pub(super) fn load(backend: &Path, plan: &Value) -> Result<Option<Self>> {
        let bindings = &plan["fixture_bindings"];
        if bindings.is_null() {
            return Ok(None);
        }
        let backend = crate::recovery::fixture_control::portable_path(&backend.canonicalize()?);
        let backend = backend.as_path();
        let review_owner = review_owner(backend, &bindings["review"])?;
        let (_, review) = document::bound_file(review_owner, &bindings["review"], "数据工厂审阅")?;
        if review.value["kind"] != Kind::CANDIDATE {
            return Ok(None);
        }
        if !cfg!(windows) {
            return Err("正式候选数据准备的生产者登记只支持 Windows Job".into());
        }
        request_review::validate(&review.value)?;
        document::exact(
            bindings,
            &["bootstrap", "runtime", "source_pair", "review"],
            "正式候选数据工厂绑定",
        )?;
        let (_, bootstrap) =
            document::bound_file(backend, &bindings["bootstrap"], "正式候选准备收据")?;
        let (_, runtime) =
            document::bound_file(backend, &bindings["runtime"], "正式候选源运行收据")?;
        let (_, source_pair) =
            document::bound_file(backend, &bindings["source_pair"], "正式候选源双仓")?;
        let directory = Path::new(document::text(
            &plan["source"]["runtime_dir"],
            "正式候选源运行目录",
        )?);
        let scope = document::text(&plan["source"]["scope_id"], "正式候选源 scope")?;
        let ready = &review.value["scopes"];
        let reviewed = &bootstrap.value["plan"]["review"];
        let expected_review =
            json!({"path":reviewed["path"],"bytes":reviewed["bytes"],"sha256":reviewed["sha256"]});
        if expected_review != bindings["review"]
            || reviewed["canonical_sha256"] != document::hash(&review.value)?
            || review.value["workspace"] != json!(review_owner)
            || ready["seed"]["backend_dir"] != json!(backend)
            || bootstrap.value["execution_backend"] != json!(backend)
            || bootstrap.value["plan"]["execution_source"] != review.value["execution_source"]
            || bootstrap.value["plan"]["side"] != "seed"
            || bootstrap.value["plan"]["scope_id"] != scope
            || ready["seed"]["scope_id"] != scope
            || runtime.value["scope_id"] != scope
            || plan["target_side"] != "candidate"
            || plan["target"]["scope_id"] != ready["candidate"]["scope_id"]
            || runtime.path != directory.join("runtime.json")
            || source_pair.path != directory.join("source-pair.json")
        {
            return Err("正式候选数据准备未绑定同一已登记 seed 运行或候选参考计划".into());
        }
        let inputs = Self {
            backend: backend.to_owned(),
            root: PathBuf::from(document::text(&plan["work_dir"], "正式候选数据工作目录")?),
            scope: scope.to_owned(),
            review,
            bootstrap,
            runtime,
            source_pair,
        };
        inputs.check()?;
        Ok(Some(inputs))
    }

    pub(super) fn check(&self) -> Result<()> {
        for input in [
            &self.review,
            &self.bootstrap,
            &self.runtime,
            &self.source_pair,
        ] {
            input.assert_unchanged()?;
        }
        Ok(())
    }

    #[cfg(windows)]
    pub(super) fn publish_launch(
        &self,
        launch: &Value,
        plan: &Path,
        preflight: &Path,
    ) -> Result<Launch> {
        use crate::recovery::clone::native::json as native;
        self.check()?;
        let file = self.root.join(LAUNCH);
        let value = json!({
            "format_version":1, "kind":"ryframe-candidate-dataset-producer-start",
            "scope_id":self.scope, "operation":"reference.dataset",
            "plan": common::binding(plan)?, "preflight":common::binding(preflight)?,
            "review":document::binding(&self.review), "bootstrap":document::binding(&self.bootstrap),
            "runtime":document::binding(&self.runtime), "source_pair":document::binding(&self.source_pair),
            "authorization":launch,
        });
        native::write_new(&file, &value)?;
        let held = ProtectedInputs::open([file.clone()])?;
        let receipt = document::read(&file, &self.backend, "正式候选生产者启动")?;
        if receipt.value != value {
            return Err("正式候选生产者启动收据回读不符".into());
        }
        self.check()?;
        let launch = Launch { receipt, held };
        launch.confirm()?;
        Ok(launch)
    }
}

fn review_owner<'a>(execution: &'a Path, descriptor: &Value) -> Result<&'a Path> {
    let review = document::binding_shape(descriptor, "数据工厂原审阅")?;
    execution
        .ancestors()
        .find(|root| {
            let boundary = root.join(".local-tests");
            review.path.starts_with(&boundary)
                && (*root == execution
                    || (execution.starts_with(&boundary)
                        && root.join("Cargo.toml").is_file()
                        && root.join("xtask").is_dir()))
        })
        .ok_or_else(|| "数据工厂审阅不属于执行树或承载该执行树的协调仓".into())
}

pub(super) struct Launch {
    receipt: Document,
    held: ProtectedInputs,
}

impl Launch {
    pub(super) fn confirm(&self) -> Result<()> {
        self.held.assert_unchanged()?;
        self.receipt.assert_unchanged()
    }

    #[cfg(windows)]
    pub(super) fn completed(self, stopped: Value) -> Completed {
        Completed {
            launch: self,
            stopped,
        }
    }
}

pub(super) struct Completed {
    launch: Launch,
    stopped: Value,
}

impl Completed {
    pub(super) fn bind_dataset(self, path: &Path, held: ProtectedInputs) -> Result<Terminal> {
        held.assert_unchanged()?;
        let dataset = common::binding(path)?;
        held.assert_unchanged()?;
        Ok(Terminal {
            completed: self,
            dataset,
            held,
        })
    }
}

pub(super) struct Terminal {
    completed: Completed,
    dataset: Value,
    held: ProtectedInputs,
}

impl Terminal {
    pub(super) fn publish(
        &self,
        work: &Path,
        value: &Value,
        inputs: &CandidateInputs,
    ) -> Result<()> {
        use crate::recovery::clone::native::json as native;
        let launch = &self.completed.launch.receipt;
        let (dataset_binding, dataset) =
            document::bound_file(&inputs.backend, &self.dataset, "原正式候选数据集")?;
        let stage_path = work.join("dataset.json");
        let stage_held = ProtectedInputs::open([stage_path.clone()])?;
        let stage = document::read(&stage_path, &inputs.backend, "正式候选数据终态")?;
        let mut raw = value.clone();
        raw.as_object_mut()
            .ok_or("正式候选数据结果无效")?
            .remove("source");
        if raw != dataset.value
            || work != inputs.root
            || launch.path != work.join(LAUNCH)
            || dataset_binding.path != work.join("dataset/result.json")
            || stage.value["command"] != "dataset"
            || stage.value["status"] != "completed"
            || stage.value["plan_sha256"] != dataset.value["plan_sha256"]
            || stage.value["result"] != *value
            || dataset.value["source_scope_id"] != inputs.scope
        {
            return Err("正式候选生产者终态缺少原完成收据、真实输出或同一运行绑定".into());
        }
        let verify_inputs = || {
            inputs.check()?;
            self.completed.launch.confirm()?;
            self.held.assert_unchanged()?;
            stage_held.assert_unchanged()?;
            dataset.assert_unchanged()?;
            stage.assert_unchanged()
        };
        verify_inputs()?;
        let file = work.join(TERMINAL);
        let record = json!({
            "format_version":1, "kind":"ryframe-candidate-dataset-producer-terminal",
            "status":"completed","scope_id":inputs.scope,
            "producer":launch.value["authorization"]["producer"],
            "launch":document::binding(launch),"dataset":self.dataset,
            "stage_receipt":document::binding(&stage),"exit":self.completed.stopped,
        });
        native::write_new(&file, &record)?;
        let receipt = document::read(&file, &inputs.backend, "正式候选生产者终态")?;
        if receipt.value != record {
            return Err("正式候选生产者终态回读不符".into());
        }
        verify_inputs()?;
        receipt.assert_unchanged()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn candidate_dataset_finds_only_the_actual_coordinating_workspace() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let workspace = directory.path().join("coordinator");
        let execution = workspace.join(".local-tests/published/backend");
        std::fs::create_dir_all(&execution)?;
        std::fs::create_dir(workspace.join("xtask"))?;
        std::fs::write(workspace.join("Cargo.toml"), b"[workspace]\n")?;
        let descriptor = |path: &Path| json!({"path":path,"bytes":1,"sha256":"a".repeat(64)});
        let review = workspace.join(".local-tests/new-review.json");
        assert_eq!(review_owner(&execution, &descriptor(&review))?, workspace);
        let nested_review = execution.join(".local-tests/review.json");
        assert_eq!(
            review_owner(&execution, &descriptor(&nested_review))?,
            execution
        );
        let foreign = directory.path().join("foreign/.local-tests/review.json");
        assert!(review_owner(&execution, &descriptor(&foreign)).is_err());
        Ok(())
    }

    #[test]
    fn a_reference_dataset_without_fixture_bindings_keeps_the_legacy_producer_contract()
    -> Result<()> {
        assert!(CandidateInputs::load(Path::new("."), &json!({"source":{}}))?.is_none());
        Ok(())
    }
}
