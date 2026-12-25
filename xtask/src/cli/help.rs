pub(crate) fn print_help(topic: Option<&str>) {
    let help = match topic {
        Some("check") => {
            println!(
                "{CHECK_HELP}\n\n{CHECK_REPLAY_HELP}\n\n{CGROUP_HELP}\n\n{CI_INTEGRATION_HELP}\n\n{SUPPLY_CHAIN_HELP}\n\n{RELEASE_HELP}"
            );
            return;
        }
        Some("build") => {
            "cargo xtask build [--profile release|dev] [--real] [--plan] [--frontend-dir PATH]\n  默认构建 release API、Worker 与前端生产产物；--real 追加真实前端构建收据；--plan 只输出同一构建计划，不执行或落盘。"
        }
        Some("generate") => generate_help(),
        Some("data") => data_help(),
        Some(unknown) => {
            eprintln!("未知帮助主题：{unknown}");
            general_help()
        }
        None => general_help(),
    };
    println!("{help}");
}

pub(crate) const CI_INTEGRATION_HELP: &str = "ci integration 使用 Rust xtask 生成临时回环 CA，并启动 Redis TLS 代理与 HTTPS fixture；需要本机 OpenSSL 和回环 Redis，不调用 Python。先配置 .local-tests/integration/ci.toml 的 format_version、run_id、artifact_root、redis_config_dir、openssl_program，可选 test_jobs、timeout_secs；连接与凭据读取 redis_config_dir 下 APP_ENV 选中的 app 配置。Redis host 只接受 127.0.0.1、::1 或 localhost；openssl_program 使用明确值 openssl，或普通无链接程序的绝对路径、以后端根目录解析且无父目录跳转的相对路径。不读取旧环境覆盖；产物在 artifact_root 下排他创建，失败保留诊断与未确认清理现场。";

pub(crate) const CGROUP_HELP: &str = "cgroup run 只允许 Linux GitHub Actions 的非 root runner，证据目录必须新创建；Rust xtask 内部按 prepare、test、cleanup 权限边界执行，Cargo 在独立降权进程中启动。cleanup 只读取同一 run/attempt 的创建与进程登记收据并精确冻结、终止和删除本次 cgroup。--plan 只输出同一任务图，不启动 sudo、不创建目录。";

pub(crate) const CHECK_HELP: &str = "cargo xtask check [--full] [--plan] [--scope all|backend|frontend]\n  cargo xtask check doctor\n\n日常业务开发直接使用 cargo fmt、cargo check、cargo test 和 cargo serve；check 仅用于可选维护检查。";

pub(crate) const CHECK_REPLAY_HELP: &str = "资源门禁回放入口由 Rust xtask 原生执行：\n  cargo xtask check ci resource-gate replay --manifest <文件> --work-dir <.local-tests/resource-gate-replay 内目录> --report <同一目录内新文件> [--activation-gate]\n  manifest 的 targeted/full 命令共用同一计划，report 拒绝覆盖；回放会为两个仓库创建隔离 worktree，复用会话级 target 与专用 sccache，并在退出前停止服务、删除登记目录。\n  --activation-gate 额外要求隔离 MySQL、Redis、TLS 环境和固定任务数，核验 20 个以上案例、至少 10 个成功 targeted 案例、零分歧、缓存健康及 P95 预算。";

const SUPPLY_CHAIN_HELP: &str = "security source 的供应链策略、工作流固定引用、本地 patch 许可证和 Cargo feature 树由 Rust 只读校验，不启动 Python。";

const RELEASE_HELP: &str = "发布核验直接由 Rust xtask 执行，不依赖 Python。\n  cargo xtask check release candidate --tag <目标版本> --backend-repository <owner/repo> --backend-commit <SHA> --frontend-repository <owner/repo> --frontend-commit <SHA> [--frontend-dir <绝对目录>] [--plan]\n候选命令检查干净的双端检出、正式 OpenAPI 和两个仓库的双语版本变更记录，只输出核验结果。";

fn generate_help() -> &'static str {
    "cargo xtask generate resource <资源名> [--check|--write|--explain]\n  cargo xtask generate resource --all <--check|--write>\n  cargo xtask generate api [--write]\n  cargo xtask generate api --commit <SHA> --write\n\n未传 --write 时只预览或核验，不更新文件。--all --write 在一个事务中更新相互关联的资源资产。"
}

fn data_help() -> &'static str {
    "cargo xtask data migrate check [--require-frozen] [--trusted-ref <ref-or-sha>]\n  cargo xtask data migrate baseline --write\n  cargo xtask data migrate freeze\n  cargo xtask data migrate reconcile --write\n\n  cargo xtask data performance-identities quota-observe --request <绝对请求文件>\n  cargo xtask data performance-identities quota-refine --request <绝对精确派生请求> --write\n  cargo xtask data performance-identities measurement-inputs --request <绝对请求文件> --write\n  cargo xtask data performance-identities quota-plan --request <绝对请求文件> --write\n  cargo xtask data performance-identities <quota-apply|quota-reconcile> --request <绝对授权文件> --sha256 <授权文件摘要> --write\n  cargo xtask data performance-identities plan --environment <绝对环境清单> --output <绝对计划> --write\n  cargo xtask data performance-identities <apply|verify> --plan <绝对计划> --state-dir <绝对账本目录> --write\n  cargo xtask data backup inventory --output <绝对新文件> --source-sha <SHA> <--quiesced-at|--observed-at> <RFC3339>\n  cargo xtask data backup register --manifest <绝对文件> --backup-root <绝对目录> --write\n  cargo xtask data backup status\n  cargo xtask data restore begin --plan <绝对参考计划> --backup-root <绝对目录> --target-plan <绝对文件> --runtime-registration <绝对文件> --maintenance-root <绝对源码目录> --maintenance-build <绝对构建收据> --output <演练目录内绝对新文件> [--copy-source-plan <绝对发布计划> --copy-id <独立副本ID> | --preimage-retry <独立候选事故签收绝对文件>] [--timings] --write\n  cargo xtask data restore verify-data --id <ID> --backup-root <绝对目录> --output <绝对新文件> [--config-dir <绝对来源登记库配置目录>] --restore-config-dir <绝对目录> [--target-dir <绝对构建缓存目录>] --write\n  cargo xtask data restore verify --id <ID> --proof <绝对文件> --tests-receipt <绝对文件> --runtime-receipt <绝对文件> --target-plan <绝对文件> --coordinator-root <绝对协调源码目录> --coordinator-sha <SHA> --runner-root <绝对目录> [--config-dir <绝对来源登记库配置目录>] --restore-config-dir <绝对目标配置目录> [--target-dir <绝对构建缓存目录>] --write\n  cargo xtask data target inventory --target <目标键> --output <绝对新文件>\n  cargo xtask data reset plan\n  cargo xtask data reset execute --plan-hash <sha256> --confirm-reset <精确短语> --write\n\n迁移 check 默认与 --require-frozen 只读；baseline --write 仅用于 0.x 显式重整基线，reconcile --write 按版本阶段选择 baseline 或 freeze。quota-apply 仅允许已精确授权的独立测量副本增加不足的用户上限。quota-reconcile 仅查询并保存未知写入核对结果，不重发。quota-plan 仅登录测量副本采集 API 配额前像并封口，不调整配额。quota-observe 只读核对独立测量副本，输出 SQL 观察结果，不登录业务 API、不调整配额、不接受 --write。性能身份与后端证据位于当前后端 .local-tests；恢复核验目标计划位于指定协调后端 .local-tests。核验维护程序在当前 xtask 的编译源码根构建运行，协调根与精确 SHA 独立绑定。省略 --config-dir 时仍读取原调用工作树的 config。恢复业务证明、测试明细和运行收据副本使用指定 runner 的 .local-tests/playwright-real 下的本次演练文件。备份根、隔离配置和 runner 可使用已登记的外部绝对目录。所有路径都拒绝链接。backup inventory 与 target inventory 是显式选择的只读库存操作，只在 .local-tests 原子创建新证据文件，不写业务资源，因此不使用 --write；状态读取同样不使用 --write。发布登记记录、性能身份准备或修改业务资源必须显式 --write，并继续满足底层 ownership、计划及确认要求。"
}

fn general_help() -> &'static str {
    "RyFrame 维护命令\n\n  cargo xtask check [--full]\n  cargo xtask build\n  cargo xtask generate <resource|api> ...\n  cargo xtask data <migrate|backup|restore|reset> ...\n\n运行 `cargo xtask <命令> --help` 查看参数。"
}
