# 运维指南

[中文](operations.md) | [English](operations.en.md)

本文说明安装、配置、升级、监控、备份和恢复。本地开发见[开发指南](development.md)。

## 运行目录与配置

每个 API、Worker 和迁移环境都使用完整应用目录作为工作目录。目录至少包含可执行文件、`locales/` 和唯一的 `config/app.toml`：

```text
ryframe-workdir/
├── bin/
│   ├── ryframe
│   ├── ryframe-worker
│   └── ryframe-migrate
├── config/app.toml
└── locales/
```

进程只读取工作目录下的 `config/app.toml`。运行模式写在文件根字段：

```toml
environment = "prod"
```

生产模式会检查密钥强度、TLS、CORS、监控令牌、对象存储和独立 Worker 配置。不要沿用仓库中的开发密码。配置中的凭据为明文 TOML 字段，文件权限应限制为服务账户可读。

API 与 Worker 使用不同实例编号。它们在 `config/app.toml` 中分别设置 `jobs.mode = "external"`，Worker 另需独立的健康检查端口。停止或重启前先确认没有正在执行的迁移或恢复任务。

## 数据库准备

1. 准备空的 MySQL 8.0.16 或更高版本数据库及最小权限账号。
2. 在目标工作目录的 `config/app.toml` 中填写控制库、独立租户目标、TLS 和初始化管理员密码。
3. 停止所有业务写入，然后执行：

```powershell
<ryframe-migrate> control up
<ryframe-migrate> tenant-data up --target shared-control
<ryframe-migrate> control verify
<ryframe-migrate> tenant-data verify --target shared-control
```

`up` 会写数据库和迁移账本。失败后先执行只读 `status` 或 `verify` 并保留现场；对结果未知的写入不要自动重试。生产 API 和 Worker 只验证账本与结构，不在启动时修改结构。

## 启动与停止服务

先启动 API，确认 `/livez` 和 `/readyz` 成功，再启动 Worker：

```powershell
<ryframe>
<ryframe-worker>
```

首次初始化使用 `admin/admin123` 登录，系统会要求修改密码。管理员初始密码只用于新数据库初始化，不会重置已有账号。普通账号和新密码的复杂度由 `[auth.password_policy]` 控制。

停止时先停止 API 接收新请求，再让 Worker 完成或释放任务，最后停止 Worker。升级或恢复期间保持全部业务写入停止。

## Redis 与对象存储

Redis 在 `[redis]` 中配置。`mode = "optional"` 允许单机开发，生产需要实时消息、缓存失效和分布式限流时使用 `required` 并配置 TLS、密码与独立 namespace。

对象存储支持 `local`、`rustfs`、`minio` 和 `s3`。本机目录模式适合开发和单机部署；多实例部署使用 S3 兼容服务，配置 HTTPS、访问密钥、区域和独立 bucket。生产环境不得复用开发对象目录或凭据。

## 构建与部署

当前操作系统的发布产物：

```powershell
cargo serve build -r
```

前端在目标平台或匹配的 CI 环境中执行：

```powershell
corepack pnpm install --frozen-lockfile
corepack pnpm check
corepack pnpm build
```

从 Windows 生成 Linux 产物使用 README 中的 Docker 与 cross-rs 步骤。产物必须在实际 Linux 环境执行启动、迁移和健康检查。前端静态文件位于 `dist/`，Web 服务器只把未命中的页面导航回退到 `index.html`。

仓库的 `deploy/` 提供 Dockerfile、Compose、Nginx、Prometheus 和角色配置模板。容器中的工作目录必须包含 `config/app.toml` 与 `locales/`；API、Worker 和迁移容器使用各自完整的配置，但共享同一业务配置来源。

## 升级

1. 阅读 Changelog，停止 API 与 Worker 写入并完成一次可恢复备份。
2. 替换可执行文件，同时保留新的 `config/app.toml`、`locales/`、上传对象和数据库。
3. 执行迁移工具的只读检查，再执行显式 `up`。
4. 验证迁移账本、数据库结构、已有业务数据、角色权限和租户隔离。
5. 启动 API 与 Worker，检查 `/readyz`、健康端口、后台任务和关键业务页面。

稳定版数据库迁移只追加和前向修复。账本、版本和结构不匹配时拒绝启动或迁移；不要删除迁移账本或把旧二进制指向新结构。回滚应用版本前应先确认数据结构和迁移账本仍兼容。

## 监控与日志

日志级别、格式、输出和保留天数在 `[logger]` 配置。API 与 Worker 的健康端口分别由 `[app]` 和 `[jobs]` 控制。监控令牌直接写在 `[monitor] metrics_bearer_token`，生产模式要求足够的长度并通过 HTTPS 或受保护网络访问。

排障先检查配置字段、进程退出码、健康端口、数据库连接、Redis namespace 和对象存储端点。错误信息会指出配置文件、字段和原因；收据与日志不会回显密码、JWT、访问令牌或私钥。

## 备份与恢复

正式备份必须停止 API、Worker、调度和消息生产者，记录停止时间、数据库存、对象清单、源码提交、配置摘要和产物摘要。停止服务不等于数据库已经一致，必须由备份流程核对完整性和静态前像。

恢复目标使用独立数据库、Redis namespace、对象前缀、实例编号、scope 和凭据。恢复步骤：

1. 准备全新隔离目标并建立资源归属。
2. 使用原备份计划与目标计划执行还原，保留记录库和目标的物理身份。
3. 停止目标写入，核验表集合、完整数据摘要、租户关系、对象字节和所有权。
4. 使用独立 Redis 启动 API、Worker 和前端，完成真实登录、权限、关键业务和租户隔离验证。
5. 核对恢复点与故障时间，记录恢复耗时。正式门槛为恢复点距故障不超过 24 小时、恢复时间不超过 60 分钟。

恢复失败、数据摘要不符、进程身份变化、配置漂移或未知写入会保留现场并阻止成功收据。先只读核对原计划、账本、库存和失败记录，再决定前向修复或使用新的隔离目标；不要覆盖旧收据或自动重放未知写入。
