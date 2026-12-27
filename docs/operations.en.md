# Operations Guide

[中文](operations.md) | [English](operations.en.md)

This guide covers installation, configuration, upgrades, monitoring, backup, and recovery. See the [Development Guide](development.en.md) for local development.

## Working Directory and Configuration

Each API, Worker, and migration environment uses the complete application directory as its working directory. The directory contains the executables, `locales/`, and the single `config/app.toml`:

```text
ryframe-workdir/
├── bin/
│   ├── ryframe
│   ├── ryframe-worker
│   └── ryframe-migrate
├── config/app.toml
└── locales/
```

A process reads only `config/app.toml` in its working directory. The runtime mode is a root field:

```toml
environment = "prod"
```

Production mode validates secrets, TLS, CORS, monitoring tokens, object storage, and the separate Worker configuration. Do not reuse development passwords from the repository. Credentials in the file are plain TOML fields; restrict file permissions to the service account.

The API and Worker use different instance identifiers. With `jobs.mode = "external"` they run as separate processes, and the Worker needs its own health-check port. Confirm that no migration or recovery task is running before stopping or restarting either process.

## Database Preparation

1. Prepare an empty MySQL 8.0.16 or newer database and a least-privilege account.
2. In the target working directory, configure the control database, independent tenant targets, TLS, and initial administrator password in `config/app.toml`.
3. Stop all business writes, then run:

```powershell
<ryframe-migrate> control up
<ryframe-migrate> tenant-data up --target shared-control
<ryframe-migrate> control verify
<ryframe-migrate> tenant-data verify --target shared-control
```

`up` writes database objects and the migration ledger. After a failure, first run read-only `status` or `verify` and preserve the scene. Do not automatically retry a write whose outcome is unknown. In production, the API and Worker verify the ledger and schema without changing schema during startup.

## Start and Stop Services

Start the API first and confirm that `/livez` and `/readyz` succeed, then start the Worker:

```powershell
<ryframe>
<ryframe-worker>
```

For a newly initialized database, sign in with `admin/admin123`; the system requires a password change. The initial administrator password is used only for new database initialization and does not reset existing accounts. The complexity of ordinary accounts and new passwords is controlled by `[auth.password_policy]`.

To stop, first stop the API from accepting new requests, allow the Worker to finish or release work, and then stop the Worker. Keep all business writes stopped during upgrades and recovery.

## Redis and Object Storage

Configure Redis under `[redis]`. `mode = "optional"` supports standalone development. Production deployments that need real-time messages, cache invalidation, and distributed rate limiting use `required` with TLS, a password, and an independent namespace.

Object storage supports `local`, `rustfs`, `minio`, and `s3`. Local directories suit development and single-host deployments. Multi-instance deployments use an S3-compatible service with HTTPS, access keys, region, and an independent bucket. Production must not reuse development object directories or credentials.

## Build and Deploy

Build release artifacts for the current operating system:

```powershell
cargo serve build -r
```

Build the frontend on the target platform or a matching CI environment:

```powershell
corepack pnpm install --frozen-lockfile
corepack pnpm check
corepack pnpm build
```

To create Linux artifacts from Windows, use the Docker and cross-rs steps in the README. Verify startup, migrations, and health checks in a real Linux environment. The frontend output is under `dist/`; configure the web server to fall back to `index.html` only for unmatched page navigations.

The repository's `deploy/` directory provides the Dockerfile, Compose, Nginx, Prometheus, and role configuration templates. A container working directory must contain `config/app.toml` and `locales/`. API, Worker, and migration containers use their own complete configuration while sharing the same business configuration source.

## Upgrade

1. Review the Changelog, stop API and Worker writes, and complete a restorable backup.
2. Replace the executables while preserving the new `config/app.toml`, `locales/`, uploaded objects, and database.
3. Run the migration tool's read-only checks, then execute an explicit `up`.
4. Verify the migration ledger, schema, existing business data, role permissions, and tenant isolation.
5. Start the API and Worker and check `/readyz`, the health port, background jobs, and critical business pages.

Stable database changes are append-only and forward-fixed. Startup or migration stops when the ledger, version, or schema does not match. Do not remove the migration ledger or point an older binary at a newer schema. Confirm schema and ledger compatibility before rolling back application versions.

## Monitoring and Logs

Configure log level, format, output, and retention under `[logger]`. API and Worker health ports are controlled by `[app]` and `[jobs]`. Put the monitoring token directly in `[monitor] metrics_bearer_token`; production requires sufficient length and HTTPS or a protected network path.

For diagnosis, check configuration fields, exit codes, health ports, database connectivity, Redis namespace, and object-storage endpoints. Errors identify the file, field, and cause; receipts and logs do not echo passwords, JWTs, access tokens, or private keys.

## Backup and Recovery

Before a formal backup, stop the API, Worker, schedulers, and message producers. Record the stop time, database inventory, object inventory, source commit, configuration digest, and artifact digests. A stopped service is not by itself proof of database consistency; the backup workflow must verify integrity and the complete static preimage.

Recovery targets use independent databases, Redis namespaces, object prefixes, instance identifiers, scopes, and credentials. Recovery steps:

1. Prepare a new isolated target and establish resource ownership.
2. Restore using the original backup plan and target plan, preserving the registry and target physical identities.
3. Stop target writes and verify table sets, complete data digests, tenant relationships, object bytes, and ownership.
4. Start API, Worker, and frontend with independent Redis and verify real login, permissions, critical business flows, and tenant isolation.
5. Compare the recovery point with the failure time and record elapsed recovery time. The formal thresholds are a recovery point within 24 hours of the failure and recovery time within 60 minutes.

Recovery failure, digest mismatch, process identity change, configuration drift, or unknown writes preserve the scene and prevent a success receipt. Perform read-only reconciliation of the original plan, ledger, inventory, and failure records before choosing a forward repair or a new isolated target. Do not overwrite old receipts or automatically replay unknown writes.
