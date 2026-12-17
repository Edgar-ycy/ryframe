use std::collections::BTreeMap;

use crate::{
    Result,
    cli::{RequiredJobResult, RequiredNeed},
};

pub(super) fn selection(isolated: bool) -> (bool, bool) {
    // 全栈矩阵包含独立镜像安全及 SBOM，整组保留。
    (!isolated, true)
}
pub(super) fn run(needs: &BTreeMap<String, RequiredNeed>) -> Result<()> {
    let root = crate::workspace::root_dir();
    let event = std::env::var("GITHUB_EVENT_NAME")?;
    let head = super::independent::checked_head(&root)?;
    let base = super::documentation::event_base(&event);
    let scope = super::trusted_baseline::ExtendedScope::collect(&root, &event, "", base.as_deref());
    let repository = super::frontend_source::select_frontend_repository(&root, || {
        std::env::var("GITHUB_REPOSITORY_OWNER").ok()
    })?;
    validate(
        needs,
        &head,
        selection(scope.isolated),
        &scope.digest,
        &repository,
    )
}
/// 期望范围由汇总侧独立计算，不能根据计划输出推断必需任务。
fn validate(
    needs: &BTreeMap<String, RequiredNeed>,
    head: &str,
    selected: (bool, bool),
    digest: &str,
    repository: &str,
) -> Result<()> {
    let plan = needs.get("plan").ok_or("扩展门禁缺少计划")?;
    if needs.len() != 3 || plan.result != RequiredJobResult::Success {
        return Err("扩展门禁任务清单无效或计划未成功".into());
    }
    let fallback = plan
        .outputs
        .get("extended_digest")
        .is_some_and(|value| value == "full");
    let ((cgroup, full_stack), digest) = if fallback {
        (selection(false), "full")
    } else {
        (selected, digest)
    };
    let frontend = plan
        .outputs
        .get("frontend_commit")
        .filter(|sha| crate::cli::valid_frontend_source_sha(sha))
        .ok_or("扩展计划缺少前端实际检出提交")?;
    let expected = BTreeMap::from([
        ("frontend_repository".to_owned(), repository.to_owned()),
        ("frontend_commit".to_owned(), frontend.clone()),
        ("extended_digest".to_owned(), digest.to_owned()),
        ("backend_commit".to_owned(), head.to_owned()),
        ("extended_cgroup".to_owned(), cgroup.to_string()),
        ("extended_full_stack".to_owned(), full_stack.to_string()),
    ]);
    if !super::valid_git_sha(head) || plan.outputs != expected {
        return Err("扩展计划与实际检出或独立核验范围不符".into());
    }
    for (name, required) in [("devex-cgroup", cgroup), ("full-stack-e2e", full_stack)] {
        let job = needs
            .get(name)
            .ok_or_else(|| format!("扩展门禁缺少 {name}"))?;
        let result = if required {
            RequiredJobResult::Success
        } else {
            RequiredJobResult::Skipped
        };
        let proof = if name == "devex-cgroup" && required {
            BTreeMap::from([("verified_backend".into(), head.to_owned())])
        } else if name == "full-stack-e2e" && required {
            let pair = format!("{head}|{repository}|{frontend}");
            BTreeMap::from([
                ("core_pair".into(), pair.clone()),
                ("business_pair".into(), pair),
            ])
        } else {
            BTreeMap::new()
        };
        if job.result != result || job.outputs != proof {
            return Err(format!(
                "扩展门禁 {name} 需要 {}，实际 {}，请核对任务范围与输出",
                result.as_str(),
                job.result.as_str()
            )
            .into());
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use RequiredJobResult::{Cancelled, Failure, Skipped, Success};

    const DIGEST: &str = "d0d0d0d0d0d0d0d0d0d0d0d0d0d0d0d0d0d0d0d0d0d0d0d0d0d0d0d0d0d0d0d0";
    const REPOSITORY: &str = "owner/frontend";
    const HEAD: &str = "1234567890abcdef1234567890abcdef12345678";

    #[test]
    fn extended_required_checks_every_result_against_independent_selection() {
        assert_eq!(selection(false), (true, true));
        assert_eq!(selection(true), (false, true));
        for selected in [selection(true), selection(false)] {
            let job = |enabled| RequiredNeed {
                result: if enabled { Success } else { Skipped },
                outputs: BTreeMap::new(),
            };
            let mut matrix = job(true);
            let pair = format!("{HEAD}|{REPOSITORY}|{}", "b".repeat(40));
            for name in ["core_pair", "business_pair"] {
                matrix.outputs.insert(name.into(), pair.clone());
            }
            let mut plan = job(true);
            plan.outputs = BTreeMap::from([
                ("extended_digest".into(), DIGEST.into()),
                ("backend_commit".into(), HEAD.into()),
                ("frontend_repository".into(), REPOSITORY.into()),
                ("frontend_commit".into(), "b".repeat(40)),
                ("extended_cgroup".into(), selected.0.to_string()),
                ("extended_full_stack".into(), selected.1.to_string()),
            ]);
            let mut cgroup = job(selected.0);
            if selected.0 {
                cgroup
                    .outputs
                    .insert("verified_backend".into(), HEAD.into());
            }
            let needs = BTreeMap::from([
                ("plan".to_owned(), plan),
                ("devex-cgroup".to_owned(), cgroup),
                ("full-stack-e2e".to_owned(), matrix),
            ]);
            validate(&needs, HEAD, selected, DIGEST, REPOSITORY).unwrap();
            // Runner 忽略空值，各矩阵实例只发布独有名称，先后完成不影响合并。
            for order in [
                ["core_pair", "business_pair"],
                ["business_pair", "core_pair"],
            ] {
                let mut actual = needs.clone();
                let outputs = &mut actual.get_mut("full-stack-e2e").unwrap().outputs;
                outputs.clear();
                for current in order {
                    for name in order {
                        let value = if current == name { pair.as_str() } else { "" };
                        if !value.is_empty() {
                            outputs.insert(name.into(), value.into());
                        }
                    }
                }
                validate(&actual, HEAD, selected, DIGEST, REPOSITORY).unwrap();
            }
            assert!(validate(&needs, HEAD, selected, &"a".repeat(64), REPOSITORY).is_err());
            assert!(validate(&needs, HEAD, selected, DIGEST, "other/frontend").is_err());
            for field in ["frontend_commit", "frontend_repository"] {
                let mut missing = needs.clone();
                missing.get_mut("plan").unwrap().outputs.remove(field);
                assert!(validate(&missing, HEAD, selected, DIGEST, REPOSITORY).is_err());
            }
            // 两组矩阵检出相同的更新提交，也不能替代计划已检出的提交。
            let mut drift = needs.clone();
            for value in drift
                .get_mut("full-stack-e2e")
                .unwrap()
                .outputs
                .values_mut()
            {
                *value = format!("{HEAD}|{REPOSITORY}|{}", "a".repeat(40));
            }
            assert!(validate(&drift, HEAD, selected, DIGEST, REPOSITORY).is_err());
            for invalid in ["unverified", "main", &"0".repeat(40)] {
                let mut changed = needs.clone();
                changed
                    .get_mut("plan")
                    .unwrap()
                    .outputs
                    .insert("frontend_commit".into(), invalid.into());
                for value in changed
                    .get_mut("full-stack-e2e")
                    .unwrap()
                    .outputs
                    .values_mut()
                {
                    *value = format!("{HEAD}|{REPOSITORY}|{invalid}");
                }
                assert!(validate(&changed, HEAD, selected, DIGEST, REPOSITORY).is_err());
            }
            for key in ["core_pair", "business_pair"] {
                for bad in [
                    None,
                    Some(String::new()),
                    Some(format!("{HEAD}|{REPOSITORY}|{}", "a".repeat(40))),
                    Some(format!("{}|{REPOSITORY}|{HEAD}", "a".repeat(40))),
                ] {
                    let mut changed = needs.clone();
                    let outputs = &mut changed.get_mut("full-stack-e2e").unwrap().outputs;
                    outputs.remove(key);
                    if let Some(value) = bad {
                        outputs.insert(key.into(), value);
                    }
                    assert!(validate(&changed, HEAD, selected, DIGEST, REPOSITORY).is_err());
                }
            }
            if selected.0 {
                // 累计范围命中产品代码，不能以空输出和同步缩小的计划掩盖漏跑。
                let mut skipped = needs.clone();
                skipped.insert("devex-cgroup".into(), job(false));
                assert!(validate(&skipped, HEAD, selected, DIGEST, REPOSITORY).is_err());
                skipped
                    .get_mut("plan")
                    .unwrap()
                    .outputs
                    .insert("extended_cgroup".into(), "false".into());
                assert!(validate(&skipped, HEAD, selected, DIGEST, REPOSITORY).is_err());
            }
            let mut conservative = needs.clone();
            conservative
                .get_mut("plan")
                .unwrap()
                .outputs
                .insert("extended_digest".into(), "full".into());
            assert_eq!(
                validate(&conservative, HEAD, selection(true), DIGEST, REPOSITORY).is_ok(),
                selected.0
            );
            let mut wrong = needs.clone();
            wrong
                .get_mut("devex-cgroup")
                .unwrap()
                .outputs
                .insert("verified_backend".into(), "b".repeat(40));
            assert!(validate(&wrong, HEAD, selected, DIGEST, REPOSITORY).is_err());
            assert!(validate(&needs, &"a".repeat(40), selected, DIGEST, REPOSITORY).is_err());
            assert!(validate(&needs, HEAD, (!selected.0, selected.1), DIGEST, REPOSITORY).is_err());
            assert!(validate(&needs, HEAD, (selected.0, !selected.1), DIGEST, REPOSITORY).is_err());
            for (name, expected) in &needs {
                let mut changed = needs.clone();
                changed.remove(name);
                assert!(validate(&changed, HEAD, selected, DIGEST, REPOSITORY).is_err());
                for result in [Success, Failure, Cancelled, Skipped] {
                    let mut changed = needs.clone();
                    changed.get_mut(name).unwrap().result = result;
                    assert_eq!(
                        validate(&changed, HEAD, selected, DIGEST, REPOSITORY).is_ok(),
                        result == expected.result
                    );
                }
                let mut changed = needs.clone();
                changed
                    .get_mut(name)
                    .unwrap()
                    .outputs
                    .insert("unknown".into(), "true".into());
                assert!(validate(&changed, HEAD, selected, DIGEST, REPOSITORY).is_err());
            }
        }
    }
}
