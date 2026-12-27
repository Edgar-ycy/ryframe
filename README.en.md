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

Running `cargo serve build -r` directly on Windows produces only Windows executables. Renaming an `.exe`, changing the archive format, or copying shared libraries cannot produce a Linux program. When you need x86_64 Linux executables, build on a Linux build host or Linux CI runner with `cargo serve build -r`, then validate startup, migrations, and health checks in the target Linux environment.

If you must cross-compile directly on Windows, installing the Rust target `x86_64-unknown-linux-musl` is not enough on its own: provide a complete musl C compiler, assembler, and linker, and configure the Cargo cross linker correctly. Similarly, running only `rustup target add x86_64-unknown-linux-musl` is insufficient to complete linking. The resulting artifacts must still be tested in a Linux target environment; a successful build alone does not establish that they work.

For deployment, copy the executables to the Linux target directory and provide a private `config/app.toml` and `locales` resources.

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
