use std::path::PathBuf;

#[path = "fixture_control/artifact.rs"]
mod artifact;
pub(crate) use artifact::*;
#[path = "fixture_control/dataset.rs"]
mod dataset;
pub(crate) use dataset::*;
#[path = "fixture_control/environment.rs"]
mod environment;
pub(crate) use environment::*;
#[path = "fixture_control/retention.rs"]
mod retention;
pub(crate) use retention::*;
#[path = "fixture_control/review.rs"]
mod review;
pub(crate) use review::*;
#[path = "fixture_control/request.rs"]
mod request;
pub(crate) use request::*;
#[path = "fixture_control/services.rs"]
mod services;
pub(crate) use services::*;
#[path = "fixture_control/source_pair.rs"]
mod source_pair;
pub(crate) use source_pair::*;
#[path = "fixture_control/successor.rs"]
mod successor;
pub(crate) use successor::*;

pub(crate) const FIXTURE_CONTROL_USAGE: &str = concat!(
    "用法：cargo xtask check recovery fixture <子域> <操作与参数>\n",
    "  artifact snapshot --runtime-dir <目录> --job-id <正 i64> --receipt <新文件> [--restore-runtime <恢复收据文件> --target-plan <目标计划文件>]\n",
    "  artifact verify-deleted --runtime-dir <目录> --job-id <正 i64> --receipt <文件> [--restore-runtime <恢复收据文件> --target-plan <目标计划文件>]\n",
    "  dataset plan --environment <文件> --runtime <目录> --work-dir <新目录> --output <新文件> --side base|candidate --write\n",
    "  dataset prepare --environment <文件> --runtime <目录> --plan <文件> --side base|candidate --write\n",
    "  retention <inspect|plan-history|verify-cleaned> --runtime-dir <目录> --tenant tenant-xxxxxxxx --migration <正 i64>\n",
    "  retention hold-copy --runtime-dir <目录> --tenant tenant-xxxxxxxx --migration <正 i64>（stdin: wait-blocked/release）\n",
    "  retention historical-expired --runtime-dir <目录> --tenant tenant-xxxxxxxx --migration <正 i64> --plan-sha256 <SHA256> --write\n",
    "  retention export-backup --runtime-dir <目录> --tenant tenant-xxxxxxxx --migration <正 i64> --write\n",
    "  environment plan --review <文件> --execution-source <文件> --maintenance-build <文件> [--side seed|base|candidate]\n",
    "  environment prepare-successor-runtime --relationship <原关系> --relationship-bytes <字节数> --relationship-sha256 <文件摘要> --output <新同级目录> --write\n",
    "  environment prepare-successor --review <后继审阅> --execution-source <原发布> --maintenance-build <原构建收据> --secrets-dir <原私有目录> --output <新同级目录> --write\n",
    "  environment prepare --review <文件> --execution-source <文件> --maintenance-build <文件> [--side seed|base|candidate] --output <新目录> [--secrets-dir <目录>] --write\n",
    "  environment review --review <文件> --output <新文件> --write\n",
    "  environment measurement-secrets --execution-source <文件> --mysql-client <独立客户端> --output <新目录> --write\n",
    "  environment rotate-secrets --fixture <文件> --output <新目录> [--credential administrator|jwt] [--secrets-dir <目录>] --write\n",
    "  environment bootstrap-secrets --source-fixture <文件> --source-secrets <目录> --fixture <文件> --write\n",
    "  review --template <文件> --execution-source <文件> --future-root <新目录> --id <ID> --api-port <端口> --worker-port <端口> --frontend-port <端口> --rustfs-api-port <端口> --rustfs-console-port <端口> --redis-port <端口> --output <新文件> --write\n",
    "  request successor --relationship <原关系> --relationship-bytes <字节数> --relationship-sha256 <摘要> --successor-runtime <运行环境收据> --successor-runtime-bytes <字节数> --successor-runtime-sha256 <摘要> --id <ID> --output <新同级目录> --write\n",
    "  request --environment <文件> --service-run <目录> --id <ID> --side seed|base|candidate [--candidate-relationship <文件>] --output <新文件> --write\n",
    "  review candidate <与 review 相同的选项>\n",
    "  review candidate-successor --original-review <原审阅> --failed-output <原外部复制失败收据> --measurement-review <测量审阅> --id <ID> --candidate-root <新目录> --api-port <端口> --worker-port <端口> --frontend-port <端口> --output <新文件> --write\n",
    "  review measurement <与 review 相同的选项> --mysql-port <端口> --mysql-server-uuid <UUID> --secrets-dir <独立秘密集目录> [--registered-databases <已登记四库描述文件>]\n",
    "  review after-reconcile --workspace <原已收尾目录> --execution-source <新发布收据> --future-root <新目录> --output <新文件> --write\n",
    "  source-pair --output <新文件> --write\n",
    "  source-pair publish-execution --output-dir <新目录> --write\n",
    "  successor relationship --source-result <文件> --predecessor-review <文件> --predecessor-request <文件> --successor-review <文件> --seed-request <文件> --base-request <文件> --candidate-request <文件> --id <ID> --output <新文件> --write\n",
    "  successor relationship --candidate-recovery --source-result <文件> --predecessor-review <文件> --predecessor-request <文件> --successor-review <文件> --candidate-environment <bootstrap.json> --id <ID> --output <新文件> --write\n",
    "  successor generation-request --successor <文件> --source-backend <目录> --expected-head <SHA> --backend-build <文件> --maintenance-build <文件> --source-environment <文件> --config-dir <规范绝对目录> [--execution-source <发布收据>] --id <ID> [--adapter-contract <值>] [--product-backend <目录>] [--output <新文件> --write]\n",
    "  successor arm-request --successor <文件> --source-export-result <文件> --workspace <目录> --id <ID> --side base|candidate --copy-directory <新目录> [--output <新文件> --write]\n",
    "  successor arm-request --successor <文件> --source-export-result <文件> --workspace <独立 B1 工作区> --id <ID> --side candidate --independent-b1 --copy-directory <新目录> [--output <新文件> --write]\n",
    "  successor arm-request --candidate-recovery --successor <文件> --source-export-result <文件> --workspace <候选工作区> --id <ID> --side candidate --copy-directory <新目录> [--output <新文件> --write]\n",
    "  successor arm-request --candidate-recovery --successor <v2 后继关系> --source-export-result <文件> --workspace <后继工作区> --verification <原 verify.json> --id <ID> --side candidate --copy-directory <新目录> [--output <新文件> --write]\n",
    "  successor arm-input --request <独立 B1 ARM 请求> --run-dir <新独立本地目录> [--timings] --write\n",
    "  successor dual-reconcile --run-dir <原 service-run> [--write]\n",
    "  successor reboot-storage --run-dir <原 service-run> --registration <中断收口> --terminal-sha256 <收口文件精确摘要> [--write]\n",
    "  successor dual-restart --run-dir <原 service-run> --registration <原候选初始化 registration.json> --request <已签后继请求> --terminal-sha256 <双终态摘要> --write\n",
    "  successor dual-terminal --run-dir <原 service-run> --registration <原候选初始化 registration.json>\n",
    "  successor measurement-observe --run-dir <原服务目录> --plan <原目标计划> --report <原观察> --state <当前账本> --output <新收据> --write（仅 Windows，仅读取现场并发布本地证据）\n",
    "  successor measurement-rebind --run-dir <原服务目录> --plan <原目标计划> --report <原观察> --state <当前账本> --observation <已签空像> --output <新收据> --write（仅 Windows，已有意图只读对账，禁止重发）\n",
    "  successor close-expired --runtime-registration <原候选登记> --output <新文件> --write\n",
    "  services <rustfs|redis|buckets|close> --review <文件> --environment <文件> --write\n",
    "  services status --review <文件> --environment <文件>\n",
    "  services <reconcile|recover|restart> --review <文件> --environment <文件> --owner-binding <文件> --write\n",
    "  services handoff-rustfs --review <文件> --environment <文件> --owner-binding <种子关闭结果> --write\n",
    "  services restart-redis --review <文件> --environment <文件> --owner-binding <当前服务账本> --write\n",
    "  services retained-redis-status --review <原审阅文件> --environment <原环境文件>\n",
    "  services restart-redis-after-handoff --review <原审阅文件> --environment <原环境文件> --owner-binding <当前原夹具账本> --write\n",
    "路径必须是当前后端 .local-tests 内无链接的绝对路径；只读 plan/status 拒绝 --write，dataset plan、发布和生命周期操作要求 --write。",
);

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum FixtureControlCommand {
    Artifact(FixtureArtifactCommand),
    Dataset(FixtureDatasetCommand),
    Environment(FixtureEnvironmentCommand),
    Retention(FixtureRetentionCommand),
    Review(FixtureReviewCommand),
    Request(FixtureRequestCommand),
    SourcePair(FixtureSourcePairCommand),
    Successor(FixtureSuccessorCommand),
    Services(FixtureServicesCommand),
}

impl FixtureControlCommand {
    pub(crate) const fn operation(&self) -> &'static str {
        match self {
            Self::Artifact(command) => command.operation(),
            Self::Dataset(command) => command.operation(),
            Self::Environment(command) => command.operation(),
            Self::Retention(command) => command.operation(),
            Self::Review(command) => command.operation(),
            Self::Request(command) => command.operation(),
            Self::SourcePair(command) => command.operation(),
            Self::Successor(command) => command.operation(),
            Self::Services(command) => command.operation(),
        }
    }

    pub(crate) const fn writes(&self) -> bool {
        match self {
            Self::Artifact(command) => command.writes(),
            Self::Dataset(command) => command.writes(),
            Self::Environment(command) => command.writes(),
            Self::Retention(command) => command.writes(),
            Self::Review(command) => command.writes(),
            Self::Request(command) => command.writes(),
            Self::SourcePair(command) => command.writes(),
            Self::Successor(command) => command.writes(),
            Self::Services(command) => command.writes(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FixtureSide {
    Seed,
    Base,
    Candidate,
}

impl FixtureSide {
    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Self::Seed => "seed",
            Self::Base => "base",
            Self::Candidate => "candidate",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct FixtureFileOutput {
    pub(crate) output: PathBuf,
}
