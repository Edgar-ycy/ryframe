# RyFrame

[English](README.en.md) · [前端管理端](https://github.com/Edgar-ycy/ryframe-vue3)

RyFrame 是一个 Rust 后端与 Vue 3 管理端组成的管理系统基础框架，包含登录、用户、角色、菜单权限、租户、套餐、消息、调度、导入导出和操作日志。前后端是两个独立 Git 仓库，建议并列放置：

```text
ryframe/          Rust 后端
ryframe-vue3/     Vue 3 前端
```

## 直接运行

### 1. 准备工具

- 安装 [rustup](https://rustup.rs/)；进入仓库后执行 `rustup show`，按 `rust-toolchain.toml` 安装固定工具链。
- Windows 需要 Visual Studio 或 Build Tools 的“使用 C++ 的桌面开发”工作负载以及 Windows SDK。macOS 和 Linux 使用对应平台的 C/C++ 构建工具。三个平台都执行原生构建。
- 准备 MySQL 8.0.16 或更高版本。Redis 7.x 可选；需要实时消息、会话缓存或分布式限流时启动 Redis。
- 安装 Node.js 24.21 或更高版本，并启用 Corepack。前端固定使用 `package.json` 中的 pnpm 版本。

### 2. 创建数据库

默认配置连接 `127.0.0.1:3306`、用户 `root`、密码 `123456`。按本机 MySQL 修改 [config/app.toml](config/app.toml) 即可。

```sql
CREATE DATABASE ryframe_config CHARACTER SET utf8mb4 COLLATE utf8mb4_general_ci;
```

### 3. 初始化并启动后端

在后端仓库根目录执行：

```powershell
cargo migrate -- control up
cargo migrate -- tenant-data up --target shared-control
cargo serve dev
```

`cargo migrate` 初始化控制库和默认租户数据面，`cargo serve dev` 启动 API，默认监听 `http://localhost:8080`，后台任务在同一进程中运行。

首次初始化账号为 `admin`，默认密码为 `admin123`。普通初始用户为 `user`，默认密码为 `123456`，首次登录必须改密。这些初始密码只影响新初始化的数据库，不会重置已有账号。

### 4. 启动前端

在前端仓库根目录执行：

```powershell
corepack pnpm install --frozen-lockfile
corepack pnpm dev
```

打开 `http://localhost:5173`，使用 `admin` / `admin123` 登录。开发服务器把 `/api` 代理到 `http://localhost:8080`。

## 配置

后端只读取当前工作目录下的 `config/app.toml`。仓库已经提供可以联调本地 MySQL 的开发配置；不需要设置 `APP_ENV`，也不再提供 `--config-dir`、`app.dev.toml`、`app.test.toml` 或 `app.prod.toml`。部署时把完整应用目录作为工作目录，并替换其中的 `config/app.toml`。

运行模式由文件根字段决定：

```toml
environment = "dev" # 本地开发使用 dev；生产部署改为 prod
```

部署为 `prod` 时，应用会启用生产校验：必须替换 JWT 密钥和示例凭据、使用 HTTPS/TLS、提供 CORS 来源并关闭示例文档配置。生产模板见 [deploy/templates](deploy/templates)，每个角色目录均使用固定的 `app.toml` 文件名。

管理员初始密码直接填写在 `[bootstrap]`：

```toml
[bootstrap]
admin_password = "admin123"
```

初始化管理员密码只检查非空和 Argon2 的 72 字节上限。之后在页面修改密码、重置密码或创建租户管理员时使用可配置策略：

```toml
[auth.password_policy]
min_length = 6
max_length = 72
require_uppercase = false
require_lowercase = false
require_digit = false
require_symbol = false
```

需要更强限制时修改这些字段并重启。`max_length` 不能超过 72，且必须满足 `1 <= min_length <= max_length <= 72`。

默认对象存储使用本机 `uploads/`，不要求 RustFS、MinIO 或 S3。切换对象存储时在同一个 `config/app.toml` 修改 `[object_storage]`。Redis 默认 `mode = "optional"`；需要完整实时消息能力时启动 Redis 并改为 `required`。

## 构建、检查与打安装包

### 后端

```powershell
cargo serve build -r
```

该命令以 release 模式构建 API `ryframe`、独立 Worker `ryframe-worker` 和迁移工具 `ryframe-migrate`。原生输出位于：

- Windows：`target\release\ryframe.exe`、`ryframe-worker.exe`、`ryframe-migrate.exe`
- macOS / Linux：`target/release/ryframe`、`ryframe-worker`、`ryframe-migrate`

Windows 打包示例（PowerShell）：

```powershell
New-Item -ItemType Directory -Force dist | Out-Null
Compress-Archive -Force -Path target/release/ryframe.exe,target/release/ryframe-worker.exe,target/release/ryframe-migrate.exe,config,locales -DestinationPath dist/ryframe-windows-x64.zip
```

macOS / Linux 打包示例：

```bash
rm -rf dist/ryframe && mkdir -p dist/ryframe
cp target/release/ryframe target/release/ryframe-worker target/release/ryframe-migrate config/app.toml locales dist/ryframe/
tar -C dist -czf dist/ryframe-linux-x64.tar.gz ryframe
```

macOS 把压缩包名换成 `ryframe-macos-<架构>.tar.gz`。二进制不能在任意操作系统之间直接复用；在目标平台运行上述构建命令。需要交叉编译时，先安装对应 Rust target 和该平台的链接器，再执行 `cargo serve build -r --target <triple>`。安装包中不要放入开发数据库密码或真实生产密钥，部署时再用私有的 `config/app.toml` 替换。

### 前端

先在 [config/app.toml](https://github.com/Edgar-ycy/ryframe-vue3/blob/main/config/app.toml) 中设置浏览器访问 API 的地址，再执行：

```powershell
corepack pnpm check
corepack pnpm build
```

构建产物位于 `dist/`。Windows 可执行 `Compress-Archive -Path dist -DestinationPath dist-frontend-windows.zip`；macOS / Linux 可执行 `tar -C dist -czf ../dist-frontend.tar.gz .`。静态文件应部署到 Web 服务器根目录，并把未命中的页面请求回退到 `index.html`。

### 日常检查

```powershell
cargo check --locked --workspace
cargo test --locked --workspace --exclude xtask --lib --bins
```

CI 只执行格式检查、产品库编译与测试、release 二进制构建；前端 CI 只执行类型检查和生产构建。需要同步接口契约时再运行 `cargo xtask generate api --write`，日常业务开发不需要构建或运行维护验收工具。

## 仓库目录

| 路径 | 作用 | 是否属于运行必需 |
| --- | --- | --- |
| `crates/` | 应用、API、认证、配置、数据库、生成器、SDK 等 Rust 源码 | 是 |
| `config/` | 唯一运行配置 `app.toml`、工具配置和 CI 夹具配置 | 是 |
| `catalog/` | 权限、业务资源与迁移锁的机器清单，生成器和检查器读取 | 是 |
| `locales/`、`sql/`、`vendor/` | 国际化资源、SQL 审阅快照和本地依赖补丁源码 | 是 |
| `deploy/` | Dockerfile、Compose、Nginx、Prometheus 和四角色生产配置模板 | 发布模板 |
| `.cargo/` | Cargo 快捷命令、审计配置和 Windows 链接器设置 | 是，`cargo serve/migrate/generate/xtask` 依赖它 |
| `xtask/` | 可选维护工具：契约生成、发布与隔离验收 | 日常业务开发不需要 |
| `architecture/`、`tools/policies/` | 架构边界和供应链策略，由 `cargo xtask check` 读取 | 检查需要 |
| `docs/`、`.github/` | 使用文档与持续集成工作流 | 文档和交付需要 |

项目不再包含自维护 Python 脚本。日常启动、构建、迁移和业务开发只需要 Rust、Node.js/Corepack 和 MySQL。

## 进一步阅读

- [开发指南](docs/development.md)：模型、生成器与开发流程。
- [API 指南](docs/api.md)：认证、错误和 OpenAPI。
- [数据指南](docs/data.md)：多库、迁移和租户数据。
- [运维指南](docs/operations.md)：部署、升级、恢复和排障。
