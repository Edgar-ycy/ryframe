//! 仅核对作业适用性。未取得独立环境证明，不复用历史执行结果。
use super::{Baseline, ancestor, changes, documentation, git, github, independent, inputs};
use crate::ci::{CiJob, VerifySelection, ci_plan_for};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    env,
    path::Path,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Kind {
    All,
    Docs,
    Tests,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Scope {
    pub(super) kind: Kind,
    pub(super) base: String,
    pub(super) digest: String,
    docs_bases: Vec<String>,
}

impl Scope {
    fn full() -> Self {
        Self {
            kind: Kind::All,
            base: "full".into(),
            digest: "full".into(),
            docs_bases: Vec::new(),
        }
    }

    pub(crate) fn collect(
        root: &Path,
        event: &str,
        action: &str,
        base: Option<&str>,
    ) -> crate::Result<Option<Self>> {
        if event != "push" || env::var("GITHUB_REF").as_deref() != Ok("refs/heads/main") {
            return Ok(None);
        }
        let evidence = github::collect(root, &[]);
        if let Ok(proofs) = &evidence {
            // 当前 before 仍交给原预检。冻结历史不可只比较最早基准，也不能因静态输入
            // 改动扩大门禁时丢掉已核实的其他祖先。实际核验失败必须阻断，不能吞成回退。
            for prior in additional_migration_bases(base, proofs) {
                println!("补充核对冻结迁移基准 {prior}");
                crate::migration::run_check(root, true, prior)?;
            }
        }
        let result = evidence.and_then(|proofs| {
            let before = documentation::event_base(event).ok_or("缺少推送事件基准")?;
            if !action.is_empty() || base != Some(before.as_str()) {
                return Err("当前计划与推送事件基准不同".into());
            }
            let head = independent::checked_head(root).map_err(|_| "无法核对当前提交")?;
            evaluate(root, &before, &head, &proofs)
        });
        Ok(Some(result.unwrap_or_else(|reason| {
            eprintln!("累计证据不足，执行完整门禁：{reason}");
            Self::full()
        })))
    }

    pub(crate) fn deployment_base(&self) -> &str {
        if super::valid_git_sha(&self.base) {
            &self.base
        } else {
            ""
        }
    }

    pub(crate) fn outputs(&self) -> [(&'static str, &str); 2] {
        [("scope_base", &self.base), ("scope_digest", &self.digest)]
    }

    // 仅允许 Plan 扩大为完整回退。证据变化或失效不得接受任何较窄的计划。
    pub(crate) fn reconcile(self, outputs: &mut BTreeMap<String, String>) -> Result<Self, String> {
        let expected = if outputs.get("scope_digest").is_some_and(|v| v == "full") {
            Self::full()
        } else {
            self
        };
        for (key, value) in expected.outputs() {
            if outputs.remove(key).as_deref() != Some(value) {
                return Err(format!("Required 独立核对累计范围失败：{key}"));
            }
        }
        Ok(expected)
    }

    pub(crate) fn jobs(&self, root: &Path, base: Option<&str>) -> crate::Result<Vec<CiJob>> {
        println!(
            "main 作业适用性 {:?}，累计基准 {}，证据 {}，不复用历史执行结果",
            self.kind, self.base, self.digest
        );
        if self.kind == Kind::Docs {
            let head = independent::checked_head(root)?;
            for prior in &self.docs_bases {
                git(root, &["diff", "--check", prior, &head, "--"])?;
            }
        }
        match self.kind {
            Kind::Docs if documentation::verify(root, "push", "", base)? => Ok(Vec::new()),
            Kind::Docs => Err("累计核对后本次说明文字范围发生变化".into()),
            Kind::Tests => Ok(vec![CiJob::Preflight, CiJob::RustGate]),
            Kind::All => ci_plan_for("push", "", &VerifySelection::default(), true),
        }
    }
}

pub(super) fn additional_migration_bases<'a>(
    before: Option<&str>,
    proofs: &'a [Baseline],
) -> BTreeSet<&'a str> {
    proofs
        .iter()
        .map(|proof| proof.base.as_str())
        .filter(|&sha| Some(sha) != before)
        .collect()
}

fn classify(root: &Path, base: &str, head: &str) -> Result<Kind, String> {
    if documentation::prose_only(root, base, head).map_err(|_| "说明文字核对失败")? {
        Ok(Kind::Docs)
    } else if independent::compare(root, base, head).map_err(|_| "测试归属核对失败")? {
        Ok(Kind::Tests)
    } else {
        Ok(Kind::All)
    }
}

pub(super) fn evaluate(
    root: &Path,
    before: &str,
    head: &str,
    proofs: &[Baseline],
) -> Result<Scope, String> {
    let current = changes(root, before, head)?;
    let inputs = inputs(root, head)?;
    let mut kind = classify(root, before, head)?;
    let mut ranges = BTreeMap::from([(before, kind)]);
    let mut base = before;
    let mut evidence = Sha256::new();
    evidence.update(format!("v1 {before} {head} {inputs}\n"));
    if proofs.len() != github::JOBS.len() {
        return Err("缺少完整的逐作业证据".into());
    }
    let mut all_paths = BTreeSet::new();
    for (job, proof) in github::JOBS.into_iter().zip(proofs) {
        if proof.job != job || proof.head != head || proof.inputs_sha256 != inputs {
            return Err(format!("{} 作业、提交或静态输入不同", job.id()));
        }
        if let std::collections::btree_map::Entry::Vacant(entry) = ranges.entry(proof.base.as_str())
        {
            ancestor(root, &proof.base, before)?;
            entry.insert(classify(root, &proof.base, head)?);
            if ancestor(root, &proof.base, base).is_ok() {
                base = &proof.base;
            } else {
                ancestor(root, base, &proof.base)?;
            }
        }
        if ranges[proof.base.as_str()] != kind {
            kind = Kind::All;
        }
        let paths = proof.paths();
        let row = format!(
            "{} {} {} {} {} {}",
            job.id(),
            proof.run_id,
            proof.attempt,
            proof.job_id,
            proof.base,
            paths.len()
        );
        println!("作业、运行、代次、作业 ID、累计基准、路径数：{row}");
        evidence.update(format!("{row}\n"));
        all_paths.extend(paths);
    }
    // 比较使用最早的已核验祖先。若净差异吞掉本次或其他作业的路径，禁用定向模式。
    let covered = proofs
        .iter()
        .find(|proof| proof.base == base)
        .ok_or("缺少共同基准")?
        .paths();
    if !all_paths.is_subset(&covered)
        || current.iter().any(|file| {
            !covered.contains(file.path.as_str())
                || file
                    .old_path
                    .as_deref()
                    .is_some_and(|old| !covered.contains(old))
        })
    {
        return Err("净差异不覆盖本次或某一作业的全部路径".into());
    }
    evidence.update(format!("{kind:?} {base}"));
    let docs_bases = ranges
        .into_keys()
        .filter(|&old| old != before)
        .map(str::to_owned)
        .collect();
    Ok(Scope {
        kind,
        base: base.into(),
        docs_bases,
        digest: hex::encode(evidence.finalize()),
    })
}
