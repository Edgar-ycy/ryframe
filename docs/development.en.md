# Development Guide

[中文](development.md) | [English](development.en.md)

This guide covers local startup, business development, generators, checks, and builds. Deployment and recovery are described in the [Operations Guide](operations.en.md).

## Before You Start

The backend uses the Rust toolchain pinned by the repository. MySQL 8.0.16 or newer, Node.js, and Corepack are required. Redis and S3-compatible object storage are optional; the default development configuration uses a local object directory.

Run commands from the backend repository root. Verify the initial toolchain and source state with:

```powershell
cargo check --locked --workspace
```

## One Application Configuration

The API, Worker, migrations, reset tool, and generator read only `config/app.toml` in their working directory. The root `environment` field selects the runtime mode:

```toml
environment = "dev"
```

Use `dev` for local development, `test` for isolated acceptance, and `prod` for deployment. Database, JWT, Redis, object storage, monitoring, and `[bootstrap] admin_password` values are written directly in the same file. Restart the affected process after changing it.

The initial administrator password is written only when a new database is initialized. Later password changes, account creation, and password resets use `[auth.password_policy]`. The checked-in configuration is for local integration and contains no production secrets.

## Start the Backend

The default configuration connects to the local MySQL control database. Initialize and start:

```powershell
cargo migrate -- control up
cargo migrate -- tenant-data up --target shared-control
cargo serve dev
```

The API listens on `http://localhost:8080` by default, and the Worker runs inside the API process in development mode. The initial administrator is `admin` with default password `admin123`; the first login requires a password change.

To run the Worker separately, set `jobs.mode = "external"` in `config/app.toml`, give the API and Worker different `snowflake_worker_id` values, then start `cargo serve dev --worker` or the corresponding built executable.

## Start the Frontend

From the sibling frontend repository root:

```powershell
corepack pnpm install --frozen-lockfile
corepack pnpm dev
```

The development page is available at `http://localhost:5173`; `/api` is proxied to the local API. Stop the backend or frontend normally, and stop API and Worker writes before upgrading the database schema.

## Create a Business

The generator reads connections from `config/app.toml` in the backend Workspace and previews by default:

```powershell
cargo generate -- new-business order-business
cargo generate -- new-business order-business --write
```

Review the generated business crate, migrations, permissions, and frontend entry. Running the same preview again should report no plan difference. Resource generation uses:

```powershell
cargo generate -- resource --package order-business --plan
cargo generate -- resource --package order-business --write
```

Schema import uses `cargo generate --features schema-import -- import`; select the source with `--connection` and `--database`. After generated source is written, apply the generated migrations with `cargo migrate`, then verify create, read, update, clearing nullable fields, and tenant isolation through the API and real pages.

## API Contracts

The implementation is the source of truth for the API contract. After changing routes, DTOs, permissions, or errors, regenerate and synchronize the contract:

```powershell
cargo xtask generate api --write
```

The frontend synchronization script records the bound backend commit and OpenAPI digest. Internal changes that do not alter the interface do not require regenerating the contract.

## Checks and Builds

Product checks:

```powershell
cargo check --locked --workspace
cargo test --locked --workspace --exclude xtask --lib --bins
cargo serve build -r
```

`cargo serve build -r` builds the API, Worker, and migration tool. For Linux artifacts, run the same command on a Linux build host or CI runner. On the current Windows computer, use the Docker and cross-rs steps in the README; the resulting artifacts must still be started and verified on Linux.

Frontend checks and build:

```powershell
corepack pnpm check
corepack pnpm build
```

## Isolated Acceptance and Recovery Development

Isolated acceptance uses empty databases, Redis namespaces, object prefixes, instance identifiers, and credentials distinct from shared resources. A fixture may keep its own `config/app.toml` in an internal temporary working directory. Tools create those directories on demand; developers do not need to pre-create caches or ignored directories.

The recovery and performance entries under `cargo xtask check` perform formal backup, restore, and sampling. They bind exact source, configuration digests, process identity, before/after data images, and elapsed time. Failures retain the original receipts, locks, and scene; unknown writes are never replayed automatically. See the [Operations Guide](operations.en.md) and [Data Guide](data.en.md) for details.
