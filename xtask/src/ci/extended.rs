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
    let isolated = super::independent::independent(&root, &event, "", base.as_deref());
    validate(needs, &head, selection(isolated))
}
/// 期望范围由汇总侧独立计算，不能根据计划输出推断必需任务。
fn validate(
    needs: &BTreeMap<String, RequiredNeed>,
    head: &str,
    (cgroup, full_stack): (bool, bool),
) -> Result<()> {
    let plan = needs.get("plan").ok_or("扩展门禁缺少计划")?;
    if needs.len() != 3 || plan.result != RequiredJobResult::Success {
        return Err("扩展门禁任务清单无效或计划未成功".into());
    }
    let expected = BTreeMap::from([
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
            let mut plan = job(true);
            plan.outputs = BTreeMap::from([
                ("backend_commit".into(), HEAD.into()),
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
                ("full-stack-e2e".to_owned(), job(selected.1)),
            ]);
            validate(&needs, HEAD, selected).unwrap();
            let mut wrong = needs.clone();
            wrong
                .get_mut("devex-cgroup")
                .unwrap()
                .outputs
                .insert("verified_backend".into(), "b".repeat(40));
            assert!(validate(&wrong, HEAD, selected).is_err());
            assert!(validate(&needs, &"a".repeat(40), selected).is_err());
            assert!(validate(&needs, HEAD, (!selected.0, selected.1)).is_err());
            assert!(validate(&needs, HEAD, (selected.0, !selected.1)).is_err());
            for (name, expected) in &needs {
                let mut changed = needs.clone();
                changed.remove(name);
                assert!(validate(&changed, HEAD, selected).is_err());
                for result in [Success, Failure, Cancelled, Skipped] {
                    let mut changed = needs.clone();
                    changed.get_mut(name).unwrap().result = result;
                    assert_eq!(
                        validate(&changed, HEAD, selected).is_ok(),
                        result == expected.result
                    );
                }
                let mut changed = needs.clone();
                changed
                    .get_mut(name)
                    .unwrap()
                    .outputs
                    .insert("unknown".into(), "true".into());
                assert!(validate(&changed, HEAD, selected).is_err());
            }
        }
    }
}
