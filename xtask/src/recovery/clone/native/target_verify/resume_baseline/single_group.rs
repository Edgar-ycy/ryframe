//! 仅复用已持有树内、无中断的原始 prepare 全组。外部输入逐次重建。
use super::{
    HeldPrepareHistory, HistorySource, Result, Value, bound, check, document_with_history,
    observations, prepare_observations, prepared_with_history, read,
};
use std::path::Path;

type Slots = Vec<(String, Value)>;

pub(in super::super) struct Proof {
    evidence: Value,
    descriptor: Value,
    slots: Slots,
}

fn source(history: &HeldPrepareHistory) -> HistorySource<'_> {
    HistorySource::Held {
        storage: history.storage(),
        history,
    }
}

impl Proof {
    pub(in super::super) fn open(
        backend: &Path,
        target: &Path,
        history: &HeldPrepareHistory,
        evidence: &Value,
        descriptor: &Value,
        tree: &Value,
    ) -> Result<Option<Self>> {
        let files = prepared_with_history(backend, target, evidence, descriptor, source(history))?;
        if !covered(&files, tree)? {
            return Ok(None);
        }
        let prepared = read(backend, &target.join("prepare.json"))?;
        let Some(slots) = slots(backend, history, &prepared)? else {
            return Ok(None);
        };
        Ok(Some(Self {
            evidence: evidence.clone(),
            descriptor: descriptor.clone(),
            slots,
        }))
    }

    pub(in super::super) fn checkpoint(
        &self,
        backend: &Path,
        target: &Path,
        history: &HeldPrepareHistory,
        evidence: &Value,
        descriptor: &Value,
    ) -> Result<()> {
        check(
            self.evidence == *evidence && self.descriptor == *descriptor,
            "prepare 登记、前驱或请求绑定变化",
        )?;
        // 目标目录之外的原件未借用树内句柄。与完整路径一样核对实物及内容。
        let verify = || -> Result<()> {
            bound(backend, &evidence["descriptor"])?;
            bound(backend, &evidence["registration"])?;
            Ok(())
        };
        verify()?;
        let request = read(backend, &bound(backend, descriptor)?)?;
        let prepared = read(backend, &target.join("prepare.json"))?;
        let check_history = || history.checkpoint(backend, target, &request, history.storage());
        document_with_history(backend, &prepared, descriptor, &request, None, || {
            check_history()?;
            Ok(history.candidates.clone())
        })?;
        check_history()?;
        check(
            slots(backend, history, &prepared)?.as_ref() == Some(&self.slots),
            "prepare 实际观察槽与原完整组不同",
        )?;
        verify()
    }

    pub(in super::super) fn check_end(&self, history: &HeldPrepareHistory) -> Result<()> {
        let checked = self.checkpoint(
            &history.backend,
            &history.target,
            history,
            &self.evidence,
            &self.descriptor,
        );
        let complete = prepared_with_history(
            &history.backend,
            &history.target,
            &self.evidence,
            &self.descriptor,
            source(history),
        )
        .map(drop);
        super::super::execution::combine(checked, complete)
    }
}

fn covered(files: &Value, tree: &Value) -> Result<bool> {
    let held = observations::file_map(tree)?;
    let prepared = observations::file_map(files)?;
    let interrupted = |name: &str| name == "failure.json" || name.starts_with("resume-prepare-");
    Ok(!held.keys().any(|name| interrupted(name))
        && prepared.contains_key("prepare.json")
        && prepared.contains_key("request.json")
        && prepared.iter().all(|(name, file)| {
            file["type"] == "file" && !name.contains('/') && held.get(name) == Some(file)
        }))
}

fn slots(backend: &Path, history: &HeldPrepareHistory, prepared: &Value) -> Result<Option<Slots>> {
    let mut matches = history
        .candidates
        .iter()
        .filter(|candidate| candidate.value == prepared["generation"]["storage"]);
    let Some(candidate) = matches.next() else {
        return Ok(None);
    };
    if matches.next().is_some() || candidate.value["redis"]["platform"] != "windows" {
        return Ok(None);
    }
    let current = prepare_observations::slots(backend, &history.request, candidate)?;
    Ok(Some(
        current
            .into_iter()
            .map(|slot| (slot.name, slot.expected))
            .collect(),
    ))
}

#[cfg(test)]
pub(in super::super) fn fixture_history(
    fixture: &crate::target_verify_fixture::Fixture,
) -> Result<HeldPrepareHistory> {
    use crate::recovery::runtime::dataset_authority::reads::history::Fence;
    let ((), fence) = Fence::capture(|| Ok(()))?;
    Ok(HeldPrepareHistory {
        backend: fixture.backend.clone(),
        target: fixture.target.clone(),
        storage: fixture.run.clone(),
        request: fixture.request.clone(),
        candidates: vec![super::selection::Selected {
            value: fixture.request["storage"].clone(),
            runtime: None,
        }],
        fence: std::sync::Arc::new(fence),
    })
}

#[cfg(test)]
#[test]
fn held_prepare_group_requires_complete_tree_coverage_without_recovery() -> Result<()> {
    use serde_json::json;
    let file = |name: &str| json!({"path":name,"type":"file","bytes":1,"sha256":"a".repeat(64)});
    let files = json!([
        file("request.json"),
        file("prepare.json"),
        file("observation.json")
    ]);
    assert!(covered(&files, &files)?);
    for name in [
        "failure.json",
        "resume-prepare-001.intent.json",
        "resume-prepare-001.confirmed.json",
    ] {
        let mut tree = files.clone();
        tree.as_array_mut().unwrap().push(file(name));
        assert!(!covered(&files, &tree)?);
    }
    let mut tree = files.clone();
    tree[2]["bytes"] = json!(2);
    assert!(!covered(&files, &tree)?);
    tree.as_array_mut().unwrap().pop();
    assert!(!covered(&files, &tree)?);
    Ok(())
}
