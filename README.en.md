# RyFrame

[中文](README.md) · [Vue 3 Admin Client](https://github.com/Edgar-ycy/ryframe-vue3)

RyFrame pairs a Rust backend with a Vue 3 admin client. It provides authentication, users, roles, menu permissions, tenants, plans, messages, scheduling, import/export, and operation logs. The two repositories are independent and should sit side by side:

```text
ryframe/          Rust backend
ryframe-vue3/     Vue 3 frontend
```

## Run locally

### 1. Install prerequisites

- Install [rustup](https://rustup.rs/). In the repository, run `rustup show` and install the fixed Rust 1.101.0 toolchain declared by `rust-toolchain.toml`.
- On Windows, install the Visual Studio or Build Tools “Desktop development with C++” workload and the Windows SDK. On macOS and Linux, install the native C/C++ build tools. Build natively on each platform.
- Install MySQL 8.0.16 or newer. Redis 7.x is optional; start it when you need realtime messages, session caching, or distributed rate limiting.
- Install Node.js 24.21 or newer with Corepack enabled. The frontend pins pnpm in `package.json`.

### 2. Create the database

The checked-in development configuration connects to `127.0.0.1:3306` as `root` with password `123456`. Edit [config/app.toml](config/app.toml) when your local MySQL differs.

```sql
CREATE DATABASE ryframe_config CHARACTER SET utf8mb4 COLLATE utf8mb4_general_ci;
```

### 3. Initialize and start the backend

Run these commands at the backend repository root:

```powershell
cargo migrate -- control up
cargo migrate -- tenant-data up --target shared-control
cargo serve dev
```

`cargo migrate` initializes the control database and default tenant data plane. `cargo serve dev` starts the API on `http://localhost:8080` and consumes background jobs in the same process.

The initial administrator is `admin` with password `admin123`. The initial regular user is `user` with password `123456` and must change it at first login. Initial passwords apply only to newly initialized databases and never reset existing accounts.

### 4. Start the frontend

Run these commands at the frontend repository root:

```powershell
corepack pnpm install --frozen-lockfile
corepack pnpm dev
```

Open `http://localhost:5173` and sign in as `admin` / `admin123`. The development server proxies `/api` to `http://localhost:8080`.

## Configuration

The backend reads only `config/app.toml` in the process working directory. The repository ships a development configuration that works with local MySQL. Do not set `APP_ENV`; there is no `--config-dir` option and there are no `app.dev.toml`, `app.test.toml`, or `app.prod.toml` files. For deployment, use the complete application directory as the working directory and replace its `config/app.toml`.

The runtime mode is a root field in that file:

```toml
environment = "dev" # use dev locally; production deployments use prod
```

In `prod`, startup enforces production checks: replace JWT secrets and example credentials, use HTTPS/TLS, configure CORS origins, and disable sample documentation settings. Production templates live in [deploy/templates](deploy/templates); every role directory uses the fixed filename `app.toml`.

Set the initial administrator password in `[bootstrap]`:

```toml
[bootstrap]
admin_password = "admin123"
```

The bootstrap password only requires a nonempty value within Argon2’s 72-byte limit. Password changes, resets, and new tenant administrators use a configurable policy:

```toml
[auth.password_policy]
min_length = 6
max_length = 72
require_uppercase = false
require_lowercase = false
require_digit = false
require_symbol = false
```

Adjust these fields and restart to require stronger passwords. `max_length` cannot exceed 72, and the values must satisfy `1 <= min_length <= max_length <= 72`.

Object storage defaults to local `uploads/`; RustFS, MinIO, and S3 are not required for the first run. Configure another backend under `[object_storage]` in the same `config/app.toml`. Redis defaults to `mode = "optional"`; use `required` with a running Redis server for full realtime messaging.

## Build and check

### Backend

```powershell
cargo serve build -r
```

This release build produces the API `ryframe`, standalone worker `ryframe-worker`, and migration tool `ryframe-migrate`:

- Windows: `target\release\ryframe.exe`, `ryframe-worker.exe`, and `ryframe-migrate.exe`
- macOS / Linux: `target/release/ryframe`, `ryframe-worker`, and `ryframe-migrate`

These artifacts contain only executables. Prepare the runtime working directory, private `config/app.toml`, and `locales` resources separately during deployment; never place development configuration or real secrets in a source archive.

#### Obtaining Linux artifacts on Windows

Running `cargo serve build -r` directly on Windows produces Windows executables only. Renaming an `.exe`, changing the archive format, or copying DLLs cannot produce a Linux program; Linux requires ELF binaries.

The project uses cross-rs with Docker to build Linux artifacts on the current Windows computer. `cross` mounts the source tree into a Linux build container and compiles with the target toolchain inside the container. It does not install Zig on Windows or require a manually maintained musl sysroot.

Prerequisites are a running Docker Engine 20.10 or newer on the local machine and a working `docker info`. Allocate at least 8 GB to Docker Desktop: the release profile enables fat LTO with one code generation unit, so insufficient memory can cause the final compilation stage to be killed. Install `cross`, and on Windows prepare the non-host Linux toolchain, before the first cross build:

```powershell
cargo install cross --git https://github.com/cross-rs/cross --locked
rustup toolchain install 1.101.0-x86_64-unknown-linux-gnu --profile minimal --force-non-host
```

Run this from the backend repository root:

```powershell
cross build --locked --release --target x86_64-unknown-linux-musl -p ryframe --features bin-worker,bin-migrate -j 1
```

Artifacts are written to `target\x86_64-unknown-linux-musl\release\` and contain the `ryframe`, `ryframe-worker`, and `ryframe-migrate` x86_64 Linux musl executables. Copy them to the Linux target directory with a private `config/app.toml` and `locales`, then validate startup, migrations, and health checks on the target Linux environment.

If Docker Desktop is running but `cross` still reports that no container engine is available, confirm that the current terminal can run `docker info`. Add Docker Desktop's `resources\bin` directory to `PATH`, and set `CROSS_CONTAINER_ENGINE` to `docker.exe` when needed. The same directory provides `docker-credential-desktop.exe`, which must also be discoverable through `PATH` when pulling build images.

### Frontend

Set the browser-visible API address in [config/app.toml](https://github.com/Edgar-ycy/ryframe-vue3/blob/main/config/app.toml), then run:

```powershell
corepack pnpm check
corepack pnpm build
```

The production site is written to `dist/` and can be served directly by a web server on any operating system. Serve these static files from the web root and fall back to `index.html` only for unmatched page navigations. If dependencies must be reinstalled and rebuilt, do so on the target system or a matching CI runner; do not copy `node_modules` across operating systems.

### Routine checks

```powershell
cargo check --locked --workspace
cargo test --locked --workspace --exclude xtask --lib --bins
```

CI runs formatting, product library checks/tests, and the release binary build. Frontend CI runs only the type check and production build. Run `cargo xtask generate api --write` only when API contracts need regeneration; normal business development does not require the maintenance acceptance tooling.

## Repository layout

| Path | Purpose | Needed to run |
| --- | --- | --- |
| `crates/` | Application, API, auth, configuration, database, generator, SDK, and other Rust sources | Yes |
| `config/` | The only runtime configuration `app.toml`, tool settings, and CI fixture configuration | Yes |
| `catalog/` | Machine-readable permission, resource, and migration manifests consumed by the generator and checks | Yes |
| `locales/`, `sql/`, `vendor/` | Localization, reviewed SQL snapshot, and local dependency patch sources | Yes |
| `deploy/` | Dockerfile, Compose, Nginx, Prometheus, and four-role production templates | Deployment templates |
| `.cargo/` | Cargo aliases, audit settings, and the Windows linker setting | Yes; `cargo serve/migrate/generate/xtask` use it |
| `xtask/` | Optional maintenance tooling for contracts, releases, and isolated acceptance | Not needed for normal business development |
| `architecture/`, `tools/policies/` | Architecture boundaries and supply-chain policy read by `cargo xtask check` | Checks |
| `docs/`, `.github/` | User documentation and continuous integration workflows | Documentation and delivery |

The project no longer contains self-maintained Python scripts. Normal startup, builds, migrations, and business development require only Rust, Node.js/Corepack, and MySQL.

## More documentation

- [Development guide](docs/development.en.md): models, generator, and development workflow.
- [API guide](docs/api.en.md): authentication, errors, and OpenAPI.
- [Data guide](docs/data.en.md): multiple databases, migrations, and tenant data.
- [Operations guide](docs/operations.en.md): deployment, upgrades, recovery, and troubleshooting.
