# Data Guide

[中文](data.md) | [English](data.en.md)

This guide covers file configuration, database targets, migrations, tenant isolation, backup, and recovery. See the [Operations Guide](operations.en.md) for deployment steps.

## File Configuration

The API, Worker, migration tools, reset tool, and isolated fixtures read only `config/app.toml` in their working directory. The root `environment` field selects the mode, and credentials are written directly in their TOML fields:

```toml
environment = "dev"
scope_id = "local-dev"
snowflake_worker_id = 1

[database.primary]
host = "127.0.0.1"
port = 3306
database = "ryframe"
username = "ryframe"
password = "change-me"

[auth]
jwt_secret = "replace-with-a-long-random-secret"

[bootstrap]
admin_password = "admin123"
```

`scope_id` must be unique and participates in default resource names. The API and Worker in one deployment use different `snowflake_worker_id` values. The configuration structures and validation in `crates/ryframe-config` define the complete database, Redis, object-storage, and monitoring fields.

Relative paths resolve from the process working directory. The application never fills database passwords, JWT, Redis, object-storage, or monitoring settings from the process environment. Errors report the file, field, and repair direction without echoing credential values.

## Database Targets

`database.primary` is the control database. `[[tenant_data.targets]]` declares shared or dedicated MySQL targets. A target with `kind = "control"` reuses the control instance; `kind = "mysql"` uses its own connection fields. Each target uses a unique `key`, such as `shared-control`.

`scope_id`, database-server identity, and physical database name determine resource ownership. Different logical targets cannot reference the same physical database. Migration, backup, and recovery validate the complete target set before writing; duplicates, unregistered targets, links, or out-of-bound paths are rejected.

## Migrations

The control database and tenant data planes have separate migration ledgers. For initial setup:

```powershell
<ryframe-migrate> control up
<ryframe-migrate> tenant-data up --target shared-control
<ryframe-migrate> control verify
<ryframe-migrate> tenant-data verify --target shared-control
```

`status` and `verify` are read-only. `up` writes schema, initial data, and the migration ledger. After failure, reconcile DDL, ledger, and the complete scene before any retry; do not replay a write with an unknown outcome.

Stable migration ledgers are append-only and forward-fixed. Do not remove or rewrite frozen migrations or point an older binary at a downgraded ledger. Migrations and business code enforce unique constraints, foreign keys, and tenant isolation; frontend validation is insufficient.

## Multi-Tenant Isolation

Tenant data is isolated by `tenant_id`, database placement, and data-plane fences. Shared-database targets combine unique constraints, query scope, and tenant context. Dedicated targets select a database through the router and recheck ownership when switching tenant or processing a job.

Background jobs, schedules, messages, and export tasks carry explicit tenant and scope information. A Worker rechecks the tenant scope after claiming work and never relies only on enqueue-time context. Cross-tenant queries, copies, and recovery operations use an explicit server-validated target set.

## Backup

A formal backup is a static copy. First stop the API, Worker, schedulers, and message producers. Record the stop time, database inventory, object inventory, source SHA, configuration digest, artifact digests, and ownership. The backup manifest records size and SHA-256 and rechecks the original bytes before registration.

A backup may cover the control database, tenant databases, and object prefixes. Database dumps contain only business tables in the inventory and no statements that create or select a shared source database. Object capture follows the registered ranges and never copies source ownership markers into the target.

## Recovery

The recovery target uses independent databases, a Redis namespace, object prefix, instance identifiers, scope, and credentials. Before starting, confirm that the target physical identity matches the backup inventory and write a recovery plan with failure time, target scope, and preflight results.

Recovery flow:

1. Restore databases and objects into the isolated target while retaining the target's own ownership and registry metadata.
2. Stop target business writes and verify table sets, the migration ledger, complete data digests, tenant relationships, object bytes, and ownership.
3. Start API, Worker, and frontend with fresh Redis state and verify real login, permissions, critical business flows, and cross-tenant isolation.
4. Record success only when the recovery point is within 24 hours of the failure and recovery time is within 60 minutes.

Failures preserve the original plan and failed stage. Digest mismatch, configuration drift, process identity change, unknown writes, or a non-independent target prevent a success receipt. Never overwrite old results or automatically replay.

## Business Data Verification

A recovered database is not proof that the business is usable. At minimum verify that:

- Administrator and ordinary accounts can sign in, with permissions, menus, and data scope matching the backup time.
- Critical lists, details, create, update, delete, and export flows can read existing data.
- Nullable fields, timestamps, monetary values, and attachment objects agree between API and pages.
- Scheduled tasks, messages, and background jobs continue without repeating already committed work.
- Switching between tenants does not leak caches, objects, or query results.

Business proof, data verification, runtime receipt, and source digests must bind to the same recovery exercise. Formatting checks cannot substitute for actual business access.

## Tenant Routing

Tenant routing selects a database connection from registered targets, tenant placement, and the data-plane fence. Shared targets reuse one physical database with tenant-scope isolation; dedicated targets use their own connection. Routing revalidates ownership when switching tenant, claiming background work, or reopening a recovered environment, and rejects duplicate targets, drifted fences, or unregistered databases.
