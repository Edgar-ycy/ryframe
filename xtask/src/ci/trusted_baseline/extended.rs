//! 扩展检查按自己的运行历史计算适用性。全栈及其供应链步骤仍在本轮执行。
use super::{
    Baseline, Job, Workflow, ancestor, github, independent, positive, steps, workflow_inputs,
};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
};

pub(super) const JOBS: [Job; 3] = [Job::Cgroup, Job::Core, Job::Business];
const PLAN: &str = "Extended Plan";
const REQUIRED: &str = "Extended Required";
pub(super) const PLAN_STEPS: &[&str] = &[
    "检出后端完整历史",
    "安装 Rust 工具链",
    "构建扩展计划工具",
    "选择扩展计划配套前端引用",
    "检出扩展计划配套前端",
    "计算扩展门禁范围",
];
pub(super) const REQUIRED_STEPS: &[&str] = &[
    "检出后端完整历史",
    "安装 Rust 工具链",
    "构建扩展汇总工具",
    "独立复核扩展门禁范围与实际结果",
];
pub(super) const CGROUP: &[&str] = &[
    "检出后端源码",
    "安装 Rust 工具链",
    "确认后端固定工具链",
    "显式验收专属 cgroup 的孙进程峰值与精确清理",
    "复核并清理本 job 的精确 cgroup",
    "保存 cgroup 成功与失败证据",
];
pub(super) const CORE: &[&str] = &[
    "Initialize containers",
    "检出后端源码",
    "安装 Rust 工具链",
    "缓存 Cargo 依赖",
    "选择配套前端引用",
    "检出配套前端",
    "记录本次全栈源码组合",
    "安装 Node.js",
    "安装 pnpm",
    "安装前端依赖",
    "写入当前 Job 的隔离数据库文件配置",
    "构建全栈协调工具",
    "构建并安全初始化临时全栈环境",
    "启动真实 API、Worker 并等待就绪",
    "构建前端生产产物",
    "复核全栈源码组合未变化",
    "收集进程与基础设施日志",
    "保存全栈诊断产物",
    "安装固定版本 CycloneDX 工具",
    "生成并校验可复现 Cargo CycloneDX 清单",
    "保存 Cargo CycloneDX 清单",
    "构建生产镜像",
    "安装固定版本镜像扫描器",
    "生成并校验生产镜像 CycloneDX 清单",
    "扫描生产镜像高危漏洞",
    "应用有期限的漏洞例外策略",
    "保存镜像清单与漏洞报告",
];
pub(super) const BUSINESS: &[&str] = &[
    "Initialize containers",
    "检出后端源码",
    "安装 Rust 工具链",
    "缓存 Cargo 依赖",
    "选择配套前端引用",
    "检出配套前端",
    "记录本次全栈源码组合",
    "安装 Node.js",
    "安装 pnpm",
    "安装前端依赖",
    "在隔离工作树生成业务 crate 并校验幂等性",
    "生成业务 crate fixture 并校验幂等性",
    "写入当前 Job 的隔离数据库文件配置",
    "构建全栈协调工具",
    "构建并安全初始化临时全栈环境",
    "启动真实 API、Worker 并等待就绪",
    "构建生成业务前端生产产物",
    "复核全栈源码组合未变化",
    "收集进程与基础设施日志",
    "保存全栈诊断产物",
];

pub(super) fn succeeded(records: &BTreeMap<&str, &Value>, job: Job) -> Result<Option<u64>, String> {
    let expected = [
        PLAN,
        REQUIRED,
        Job::Cgroup.name(),
        Job::Core.name(),
        Job::Business.name(),
    ];
    if records.len() != expected.len() || expected.iter().any(|key| !records.contains_key(key)) {
        return Err("扩展历史缺少必需作业或矩阵实例".into());
    }
    steps(records[PLAN], "ubuntu-24.04", PLAN_STEPS)?;
    steps(records[REQUIRED], "ubuntu-24.04", REQUIRED_STEPS)?;
    // 历史成功必须覆盖两组全栈。仅 Cgroup 可依据历史适用性跳过。
    for task in JOBS {
        let row = records[task.name()];
        if task == Job::Cgroup && row["conclusion"] == "skipped" {
            continue;
        }
        steps(row, task.runner(), task.steps())?;
    }
    let target = records[job.name()];
    if target["conclusion"] == "skipped" {
        return Ok(None);
    }
    positive(target, "id").map(Some)
}

pub(crate) struct ExtendedScope {
    pub(crate) isolated: bool,
    pub(crate) digest: String,
}

impl ExtendedScope {
    pub(crate) fn collect(root: &Path, event: &str, action: &str, before: Option<&str>) -> Self {
        let full = Self {
            isolated: false,
            digest: "full".into(),
        };
        if event != "push"
            || !action.is_empty()
            || std::env::var("GITHUB_REF").as_deref() != Ok("refs/heads/main")
        {
            return full;
        }
        let Some(before) = before else { return full };
        if super::documentation::event_base(event).as_deref() != Some(before) {
            return full;
        }
        let result = github::collect_for(root, &[], Workflow::Extended).and_then(|proofs| {
            let head = independent::checked_head(root).map_err(|_| "扩展计划无法核对当前检出")?;
            Self::evaluate(root, before, &head, &proofs)
        });
        result.unwrap_or_else(|reason| {
            eprintln!("扩展历史不足，本次执行全部检查：{reason}");
            full
        })
    }

    pub(super) fn evaluate(
        root: &Path,
        before: &str,
        head: &str,
        proofs: &[Baseline],
    ) -> Result<Self, String> {
        if proofs.len() != JOBS.len() {
            return Err("扩展基线数量错误".into());
        }
        let inputs = workflow_inputs(root, head, Workflow::Extended)?;
        let mut digest = Sha256::new();
        digest.update(format!("extended-v1 {before} {head} {inputs}\n"));
        let mut bases = BTreeSet::from([before]);
        for (expected, proof) in JOBS.into_iter().zip(proofs) {
            if proof.job != expected || proof.head != head || proof.inputs_sha256 != inputs {
                return Err("扩展作业、源码或静态输入不同".into());
            }
            if bases.insert(proof.base.as_str()) {
                ancestor(root, &proof.base, before)?;
            }
            let row = format!(
                "{} {} {} {} {} {}",
                proof.job.id(),
                proof.run_id,
                proof.attempt,
                proof.job_id,
                proof.base,
                proof.paths().len()
            );
            println!("扩展作业、运行、代次、作业 ID、累计基准、路径数：{row}");
            digest.update(format!("{row}\n"));
        }
        let mut isolated = true;
        for base in bases {
            isolated &=
                independent::compare(root, base, head).map_err(|_| "扩展累计测试范围无法确认")?;
        }
        digest.update([u8::from(isolated)]);
        Ok(Self {
            isolated,
            digest: hex::encode(digest.finalize()),
        })
    }
}
