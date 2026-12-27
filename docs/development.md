# 开发指南

[中文](development.md) | [English](development.en.md)

本指南覆盖日常启动、业务开发、生成器、检查和构建。部署与恢复步骤见[运维指南](operations.md)。

## 开始前

后端使用仓库固定的 Rust 工具链。还需准备 MySQL 8.0.16 或更高版本、Node.js 和 Corepack。Redis 与 S3 兼容对象存储是可选依赖，默认开发配置使用本机对象目录。

所有命令在后端仓库根目录执行。首次使用先确认配置：

```powershell
cargo check --locked --workspace
```

## 唯一应用配置

API、Worker、迁移、reset 和生成器只读取工作目录中的 `config/app.toml`。运行模式由文件根字段 `environment` 决定：

```toml
environment = "dev"
```

`dev` 用于本机开发，`test` 用于隔离验收，`prod` 用于部署。数据库、JWT、Redis、对象存储、监控和 `[bootstrap] admin_password` 都直接写在同一个文件中。修改配置后重启对应进程。

首次初始化的管理员密码只在新建数据库时写入。之后修改密码、创建账号和重置密码按 `[auth.password_policy]` 校验。仓库默认配置用于本地联调，不包含可部署到生产环境的密钥。

## 启动后端

默认配置连接本机 MySQL 的控制库。初始化并启动：

```powershell
cargo migrate -- control up
cargo migrate -- tenant-data up --target shared-control
cargo serve dev
```

API 默认监听 `http://localhost:8080`，开发模式下 Worker 在 API 进程内运行。初始管理员为 `admin`，默认密码为 `admin123`；首次登录要求修改密码。

需要单独运行 Worker 时，在 `config/app.toml` 中设置 `jobs.mode = "external"` 并保证 API 与 Worker 的 `snowflake_worker_id` 不同，然后启动 `cargo serve dev --worker` 或对应构建产物。

## 启动前端

在相邻的前端仓库根目录执行：

```powershell
corepack pnpm install --frozen-lockfile
corepack pnpm dev
```

开发页面位于 `http://localhost:5173`，`/api` 代理到本机 API。停止后端或前端时使用正常退出；升级数据库结构前先停止 API 与 Worker 写入。

## 新建业务

生成器从后端 Workspace 的 `config/app.toml` 读取连接信息，默认只生成预览：

```powershell
cargo generate -- new-business order-business
cargo generate -- new-business order-business --write
```

生成后检查业务 crate、迁移、权限和前端入口。再次运行相同预览应没有计划差异。资源生成使用：

```powershell
cargo generate -- resource --package order-business --plan
cargo generate -- resource --package order-business --write
```

数据库结构导入使用 `cargo generate --features schema-import -- import`，来源连接由 `--connection` 和 `--database` 选择。生成器写入源码后，按生成迁移执行 `cargo migrate`，再通过 API 与实际页面验证创建、读取、更新、清空可空字段和租户隔离。

## 接口与契约

接口实现是契约来源。修改路由、DTO、权限或错误后，重新生成并同步接口契约：

```powershell
cargo xtask generate api --write
```

前端同步脚本会记录绑定的后端提交和 OpenAPI 摘要。只改内部实现且接口没有变化时，不需要重复生成契约。

## 检查与构建

日常产品检查：

```powershell
cargo check --locked --workspace
cargo test --locked --workspace --exclude xtask --lib --bins
cargo serve build -r
```

`cargo serve build -r` 生成 API、Worker 和迁移工具。需要 Linux 产物时，在 Linux 构建机或 CI 上执行同一命令；在当前 Windows 电脑上可使用 README 中的 Docker 与 cross-rs 步骤，产物仍需在 Linux 中实际启动验证。

前端检查与构建：

```powershell
corepack pnpm check
corepack pnpm build
```

## 隔离验收与恢复开发

隔离验收使用独立空数据库、Redis namespace、对象前缀、实例编号和凭据。夹具可以在内部临时工作目录放置自己的 `config/app.toml`；这些目录由工具按需创建，人工开发不需要预先建立缓存或忽略目录。

正式备份、恢复和性能验收由 `cargo xtask check` 的恢复与性能入口执行。它们绑定精确源码、配置摘要、进程身份、数据前后像和实际时间。失败会保留原收据、锁和现场，禁止自动重放未知写入。详细步骤见[运维指南](operations.md)和[数据指南](data.md)。
