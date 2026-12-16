//! 在独立新目录使用原失败后像采集，并对照实际已发送前缀。
use super::super::{
    completed::observations::{self, ObjectPlan},
    native,
};
use super::{Observation, Phase, Result, SystemTransport, document, plan_hash, record};
use crate::recovery::inputs::domain::BUCKETS;
use native::{
    copy_transfer::{
        images::ObjectObservation,
        observe_object::{self, ObserveTarget},
    },
    metadata,
    target_verify::tree,
};
use serde_json::{Map, Value, json};
use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
};

pub(in super::super) struct Image<'a> {
    pub(in super::super) proof: Value,
    pub(in super::super) summary: Value,
    backend: &'a Path,
    root: PathBuf,
}
impl Image<'_> {
    pub(in super::super) fn check(&self) -> Result<()> {
        if self.proof["files_sha256"]
            != document::hash(&tree::snapshot(self.backend, &self.root, false)?)?
        {
            return Err("观察目录成员或原件变化".into());
        }
        Ok(())
    }
}

impl<'a> Observation<'a> {
    pub(in super::super) fn interrupted(
        &self,
        directory: &Path,
        expected: &Value,
        tasks: &[Value],
        checkpoint: &(dyn Fn() -> Result<()> + Sync),
    ) -> Result<Image<'a>> {
        let phase = Phase::FailureAfter;
        let mut evidence = Map::new();
        record(self.backend, directory, phase, &mut evidence, || {
            self.read(phase, directory, expected, checkpoint)
        })?;
        let descriptor = &evidence[phase.name()];
        let (_, file) = document::bound_file(self.backend, descriptor, "中断观察原像")?;
        let value = &file.value;
        if file.path != directory.join("image.json")
            || value["target_plan"] != document::binding(self.plan)
            || value["phase"] != phase.name()
            || value["expected_sha256"] != plan_hash(expected)?
            || value["matches_expected"] != false
        {
            return Err("中断观察阶段或目标不符".into());
        }
        let actual = &value["image"];
        let scope = document::text(&self.reference["target"]["scope_id"], "目标范围")?;
        let count = prefix_count(actual, expected, tasks, scope)?;
        let observations = document::array(&value["object_observations"], "中断对象证明")?;
        if observations.len() != count + 1 {
            return Err("中断对象证明数量不同".into());
        }
        let subset = prefix_manifest(&self.manifest.value, count)?;
        let missing = if count == 38 {
            Some(self.absent(directory, &tasks[38], checkpoint)?)
        } else {
            None
        };
        let files_sha256 = document::hash(&tree::snapshot(self.backend, directory, false)?)?;
        observations::check_contents(
            self.backend,
            &file,
            actual,
            self.target.initialized_directory(),
            self.target.inputs().request,
            Some(ObjectPlan {
                manifest: &subset,
                reference: self.reference,
                generation: &self.target.initialized()["generation"],
            }),
        )?;
        for (binding, task) in observations.iter().take(count).zip(tasks) {
            let (_, receipt) = document::bound_file(self.backend, binding, "中断对象收据")?;
            let (_, capture) =
                document::bound_file(self.backend, &receipt.value["capture"], "中断对象观察")?;
            if receipt.value["resource"]["bucket"] != task["bucket"]
                || receipt.value["resource"]["key"] != task["key"]
                || capture.value["metadata"] != metadata::copy(&task["metadata"])?
            {
                return Err("中断对象顺序、键或元数据不符".into());
            }
        }
        file.assert_unchanged()?;
        let diagnostic = unresolved_observation(count, missing.is_some())?;
        let observed = Image {
            backend: self.backend,
            root: directory.to_owned(),
            proof: json!({"resource_image":descriptor,"absent":missing,"files_sha256":files_sha256}),
            summary: json!({"present":count,"missing":tasks.len()-count,"without_intent":217,
                "original_unresolved":1,"object_39_diagnostic":diagnostic,"object_39":if count==38{"absent"}else{"present_verified"},
                "image_sha256":plan_hash(actual)?,"generation_sha256":plan_hash(&self.target.initialized()["generation"])?}),
        };
        observed.check()?;
        Ok(observed)
    }

    fn absent(
        &self,
        directory: &Path,
        task: &Value,
        checkpoint: &dyn Fn() -> Result<()>,
    ) -> Result<Value> {
        let storage = self.target.inputs();
        let target = &self.reference["target"];
        let manifest = prefix_manifest(&self.manifest.value, 39)?;
        let entry = document::array(&manifest["objects"], "备份桶")?
            .iter()
            .filter(|row| row["bucket"] == task["bucket"])
            .find_map(|row| row["entries"].as_array()?.last())
            .ok_or("缺少未决对象原件")?;
        let expected = json!({"bytes":entry["bytes"],"sha256":entry["sha256"]});
        let observed = observe_object::observe(
            ObserveTarget {
                backend: self.backend,
                configuration_root: &storage.execution_backend()?,
                work: directory,
                directory: &directory.join("unresolved-absence"),
                plan_sha256: &plan_hash(self.reference)?,
                scope: document::text(&target["scope_id"], "目标范围")?,
                endpoint: document::text(&target["s3"]["endpoint"], "对象端点")?,
                region: document::text(&target["s3"]["region"], "对象区域")?,
                configuration: self.target.configuration(),
                bucket: document::text(&task["bucket"], "对象桶")?,
                key: document::text(&task["key"], "对象键")?,
                expected: &expected,
                max_bytes: document::integer(&expected["bytes"], "原始对象长度")?,
            },
            &SystemTransport,
            checkpoint,
        )?;
        observed.check_saved(self.backend, directory)?;
        if !matches!(observed.image_evidence(), ObjectObservation::Absent { .. })
            || observed.receipt()["status"] != "object_absent"
        {
            return Err("未决对象清单与双重 HEAD 缺失证明不一致".into());
        }
        Ok(observed.descriptor().clone())
    }
}

// 原 HTTP 分类来自绑定的终止日志。两次 HEAD 只描述当前现场，不能反推原写入结果。
pub(in super::super) fn unresolved_observation(
    count: usize,
    absence_proved: bool,
) -> Result<Value> {
    let heads = match (count, absence_proved) {
        (38, true) => json!([404, 404]),
        (39, false) => Value::Null,
        _ => return Err("第 39 项观察与缺失证明不符".into()),
    };
    Ok(
        json!({"original_http_status":200,"original_http_source":"terminal_log_classification",
        "original_outcome":"needs_reconciliation","current_absent_head_statuses":heads,
        "absence_after_success_response":absence_proved,"original_write_result_inferred":false,
        "automatic_retry_permitted":false}),
    )
}

pub(in super::super) fn prefix_manifest(manifest: &Value, mut left: usize) -> Result<Value> {
    let mut rows = manifest["objects"].clone();
    for row in rows.as_array_mut().ok_or("备份桶清单无效")? {
        let entries = row["entries"].as_array_mut().ok_or("对象清单无效")?;
        entries.truncate(left);
        left -= entries.len();
    }
    if left != 0 {
        return Err("备份对象前缀缺项".into());
    }
    Ok(json!({"scope_id":manifest["scope_id"],"objects":rows}))
}

pub(in super::super) fn prefix_count(
    actual: &Value,
    expected: &Value,
    tasks: &[Value],
    scope: &str,
) -> Result<usize> {
    if tasks.len() != 256
        || actual["databases"] != expected["databases"]
        || actual["redis"] != expected["redis"]
    {
        return Err("中断观察四库、Redis 或对象规模不符".into());
    }
    document::exact(&actual["objects"], &BUCKETS, "现场五桶")?;
    for count in [38, 39] {
        let mut projected = expected["objects"].clone();
        for bucket in BUCKETS {
            let mut keys = BTreeSet::from([format!("{scope}/.ryframe-owner")]);
            for task in tasks[..count]
                .iter()
                .filter(|task| task["bucket"] == bucket)
            {
                if !keys.insert(document::text(&task["key"], "对象键")?.to_owned()) {
                    return Err("重复的对象键".into());
                }
            }
            projected[bucket]["keys"] = json!(keys);
        }
        if actual["objects"] == projected {
            return Ok(count);
        }
    }
    Err("对象范围既非前 38 项也非前 39 项，保留观察并停止".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn interrupted_observation_keeps_original_response_separate_from_current_absence() -> Result<()>
    {
        let missing = unresolved_observation(38, true)?;
        let present = unresolved_observation(39, false)?;
        for state in [&missing, &present] {
            assert_eq!(state["original_http_status"], 200);
            assert_eq!(state["original_http_source"], "terminal_log_classification");
            assert_eq!(state["original_outcome"], "needs_reconciliation");
            assert_eq!(state["original_write_result_inferred"], false);
            assert_eq!(state["automatic_retry_permitted"], false);
        }
        assert_eq!(missing["current_absent_head_statuses"], json!([404, 404]));
        assert_eq!(missing["absence_after_success_response"], true);
        assert_eq!(present["current_absent_head_statuses"], Value::Null);
        assert_eq!(present["absence_after_success_response"], false);
        assert!(unresolved_observation(38, false).is_err());
        assert!(unresolved_observation(39, true).is_err());
        Ok(())
    }

    #[test]
    fn interrupted_projection_requires_exact_prefix_and_unchanged_sibling_resources() -> Result<()>
    {
        let mut expected = json!({"databases":{"control":1},"redis":{"owner":true},"objects":{}});
        for name in BUCKETS {
            expected["objects"][name] = json!({"keys":["t/.ryframe-owner"],"owner":"original"});
        }
        let tasks = (0..256)
            .map(|i| json!({"bucket":BUCKETS[0],"key":format!("t/{i:03}")}))
            .collect::<Vec<_>>();
        let mut actual = expected.clone();
        for (index, task) in tasks.iter().take(40).enumerate() {
            actual["objects"][BUCKETS[0]]["keys"]
                .as_array_mut()
                .unwrap()
                .push(task["key"].clone());
            if matches!(index, 37 | 38) {
                assert_eq!(prefix_count(&actual, &expected, &tasks, "t")?, index + 1);
                for key in ["databases", "redis"] {
                    let mut changed = actual.clone();
                    changed[key] = Value::Null;
                    assert!(prefix_count(&changed, &expected, &tasks, "t").is_err());
                }
                let mut changed = actual.clone();
                changed["objects"][BUCKETS[0]]["keys"][1] = json!("t/240");
                assert!(prefix_count(&changed, &expected, &tasks, "t").is_err());
            } else {
                assert!(prefix_count(&actual, &expected, &tasks, "t").is_err());
            }
        }
        Ok(())
    }
}
