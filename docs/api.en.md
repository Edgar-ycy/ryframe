# API

[简体中文](api.md)

This is the entry point for using the RyFrame HTTP API. It groups session, contract, error, export, and special state-transition rules. The [OpenAPI snapshot](../openapi/openapi.json) remains authoritative for complete paths, fields, and operation IDs.

## Reading Guide

| Goal | Read first | Then, if needed |
| --- | --- | --- |
| Locate endpoints, Swagger, or generated callers | [Contract Entry Points](#contract-entry-points) | [Contract Validation](#contract-validation) |
| Integrate login, refresh, CSRF, or WebSocket | [Authentication and Authorization](#authentication-and-authorization) | [Errors](#errors) |
| Recover an account with an unknown password or handle first-login password change | [Recovering Accounts with Unknown Passwords](#recovering-accounts-with-unknown-passwords) | [Authentication and Authorization](#authentication-and-authorization) |
| Call exports, job deletion, or tenant plan APIs | [Filtered Exports](#filtered-exports) | [Deleting Export Records](#deleting-export-records), [Tenant Product Changes](#tenant-product-changes) |
| Diagnose 400, 401, 403, 409, 413, or 503 | [Errors](#errors) | [Development Guide](development.en.md) |
| Change or validate the API contract | [Contract Entry Points](#contract-entry-points) | [Contract Validation](#contract-validation), [Architecture](architecture.en.md#access-control-and-contracts) |

For a first integration, read “Contract Entry Points → Authentication and Authorization → Errors.” The session restrictions below are enforced by the server; hiding controls in the UI is not a substitute.

Login, refresh, and `/auth/context` use the same `SessionContext`, which must contain the boolean field `password_change_required`. When this value is true, the super administrator flag is false, and the role, permission, menu, and capability collections are empty. A restricted token can only read the session context, change the user's own password, and log out; it cannot issue message tickets. A successful password change clears the flag, updates the authorization version, and revokes the user's login sessions. The client must log in again.

Restricted sessions are checked against the HTTP method and original full path: only `GET /api/v1/auth/context`, `PUT /api/v1/auth/profile/password`, and `POST /api/v1/auth/logout` are allowed. Nested routing does not change this restriction; other business endpoints and message tickets remain denied.

Authorization diagnostics distinguish the cache states `current`, `behind`, `ahead`, `missing`, `disabled`, and `unavailable`. When the mirror is behind a new token, the system verifies the identity against the primary database and rebuilds the mirror atomically. When the mirror has a newer version, the old token is still rejected, and the cache is not overwritten with an older version. A disabled cache is a normal configuration state and is not reported as a cache failure warning.

## Recovering Accounts with Unknown Passwords

Supply the initial administrator password explicitly in plaintext configuration `[bootstrap] admin_password`. Ordinary users created through creation, import, or initialization use `123456` and must change their password after the first login. Existing accounts are not reset at startup or during repeated initialization. If an account from an older development version has an unknown password, the administrator must first complete their own initial password change, then select the ordinary user's password reset action in user management, enter a reason, and generate a one-time link. The user opens the link, sets a new password that meets the complexity requirements, and logs in again. This process does not apply to super administrators and does not directly rewrite password hashes in the database.

A reset request is valid for at most 24 hours and can be consumed only once. A successful reset or self-service password change updates the password, clears the password change flag, increments the authorization version, and immediately expires the user's other pending reset requests in the same transaction. Old access tokens and refresh tokens therefore become invalid. Only one concurrent reset for the same user can complete; requests for other users are unaffected, and reset requests explicitly created afterward remain usable. Resetting a password does not automatically enable a disabled account; an administrator must enable it separately. Enabling an account alone does not clear the initial password change requirement. A reset in single-tenant mode always uses the system tenant. Links in multi-tenant mode retain the target tenant identifier and cannot be used to reset a password through another tenant's link.

## Contract Entry Points

HTTP APIs use the `/api/v1` prefix. See `openapi/openapi.json` for the complete paths, fields, and operation IDs. In a development environment, after enabling `api_docs.enabled` and compiling the `runtime-swagger-ui` feature, the documentation is available at `/api/v1/swagger-ui`; the raw document is at `/api/v1/api-docs/openapi.json`.

Callers should use the callers generated from the current contract for the four domains `core/system/platform/monitor`. API changes in development versions require corresponding caller updates; mappings for old structures are not provided.

New configurations disable multi-tenancy by default. The `multi_tenancy_enabled` field of `GET /api/v1/version` determines the client's operating mode; retry if fetching it fails. The identity in single-tenant mode is fixed to `system`. Tenant and plan management routes are not exposed, and the session menu also excludes these pages. Configuration packages, configuration transfers, and data maintenance remain available and retain system tenant and permission checks. Explicitly enabling multi-tenancy makes tenant management, plan assignment, and tenant selection available again.

Ordinary business endpoints use JSON. Uploads, text, CAPTCHA images, Blobs, and file downloads use the media types declared in OpenAPI, and callers must not decode these responses as JSON. Timestamps use RFC3339 with a time zone and are normalized to UTC on the server. JSON DTOs reject unknown fields by default. Invalid enums, reversed time ranges, and batch requests outside the allowed bounds return 400 before being enqueued.

Login and operation log time ranges include both bounds. Each bound must convert exactly to UTC with a year from 0000 through 9999. Leap seconds or a UTC year outside that range return 400.

IDs are always transmitted as strings. Exact Decimal fields also accept only decimal strings, such as `"0.125000"`. The numbers of integer and fractional digits are determined by the model's `DECIMAL(p,s)`. Values exceeding that capacity are rejected; conversion through floating point and automatic rounding are prohibited. For `i64/u64` fields declared by the business generator to use string transport, request bodies, queries, and responses all use canonical decimal strings, such as `"9007199254740993"`. Request bodies do not accept JSON numbers, and values must not first pass through JavaScript Number before conversion. URL parameters for unsigned business primary keys likewise retain canonical decimal notation and the full u64 range. These business integer fields reject leading zeros, plus signs, negative zero, fractional values, whitespace, and out-of-range values. Optional fields may be omitted or set to null. Business defaults and nullable update semantics follow the current model and OpenAPI.

Business date fields use the OpenAPI `date` string format. Request bodies and queries accept valid date strings such as `"2024-2-9"`, and responses return the canonical form `"2024-02-09"`. The field contract determines whether the value can be null or omitted.

Uploads are subject to both the configured file size limit and request body limit, including chunked transfers. The Multipart extractor's default 2 MiB limit is not applied as an additional limit. Malformed upload forms return 400, size limit violations return 413, and underlying read failures return 500.

JSON business responses use a unified envelope; the example below shows a Chinese-localized response. Text and binary responses directly use the content type declared by the contract, without a JSON envelope:

```json
{
  "code": 200,
  "message": "操作成功",
  "data": {},
  "request_id": "01K...",
  "error_key": null,
  "details": null
}
```

## Authentication and Authorization

`auth.access_token_expire` and `auth.refresh_token_expire` accept lowercase `h`, `m`, `s`, or a plain number of seconds, for example `"1h"`, `"30m"`, `"45s"`, and `"3600"`. Leading and trailing whitespace and whitespace between the number and unit are ignored; `"7d"` and uppercase units are rejected. Invalid formats, numeric or conversion overflow, or adding a lifetime to the current time beyond the platform's representable range cause authentication settings construction to return a configuration error identifying the field and remedy. Correct the field in the selected environment file or reduce the lifetime. Issuance checks the time addition again; an excessive CSRF `ttl_seconds` argument also returns an actionable error without echoing passwords or the JWT secret.

The server reads only `config/app.toml` in its working directory. The root `environment` field selects `dev`, `test`, or `prod` validation. It does not read `APP_ENV` or accept `--config-dir`. Set JWT secrets in `auth.jwt_secret` and metric credentials in `monitor.metrics_bearer_token`. The `Debug` implementations redact authentication, database, TLS key, and monitoring secrets; raw configuration and connection URLs must stay out of logs and public receipts. Localization is configured by `app.locales_dir`, defaulting to `locales`, relative to the process working directory. Missing resources fail startup strictly in production and may use the embedded fallback in development.

In production, add the page’s full HTTPS origin to `cors.allow_origins`. Login, refresh, logout and session revocation require one matching `Origin` header. Browsers can omit this header on same-origin `GET /api/v1/auth/csrf` requests. In that case the server requires `Sec-Fetch-Site: same-origin`, a `Sec-Fetch-Mode` of `cors` or `same-origin`, and a `Referer` whose full HTTPS origin matches the allowlist. Each of those three headers must occur exactly once. Preserve the browser’s values at the proxy. If the page suppresses referrer information, check its `Referrer-Policy`. An invalid or duplicate `Origin` is always rejected.

First request `/api/v1/auth/csrf` to obtain a CSRF token. Session write operations such as login, refresh, and logout include it in the `X-CSRF-Token` request header. Login and refresh responses both contain a short-lived access token and a structurally identical `SessionContext`; `GET /api/v1/auth/context` returns the same session snapshot. The long-lived refresh token is stored in an HttpOnly Cookie. Protected APIs use:

```http
Authorization: Bearer <access_token>
```

The client should atomically apply the user, tenant, roles, permissions, authorization and runtime epochs, capability, and menu projections from `SessionContext`. It must not mix session fields from different responses. The session context explicitly returns `is_super_admin`; the client uses this field and the authorization projection to render the interface and does not infer super administrator status from role codes. The server-side authenticated principal retains the user authorization version and tenant authorization epoch from its construction. A snapshot is rejected if its versions do not match those outside the snapshot; a version read later does not overwrite the old principal. Message ticket issuance also checks the user authorization versions of the principal and access token.

To connect to the message center, request a single-use ticket with `POST /api/v1/auth/ws-ticket` and pass it as the `ticket` query parameter on `/api/v1/ws`. Request a new ticket for each reconnect.

After the handshake, the server checks the session before sending each WebSocket text frame or recording a valid delivery acknowledgement (ACK) from the client. It rechecks the tenant session version and user authorization version and verifies that the refresh session is still active for that user in that tenant. When the user logs out with a valid refresh cookie or the session is otherwise revoked, the existing connection fails its next check. Logging out with only an access token revokes that token and leaves the refresh session active. If the session is invalid or the check encounters an error, the server closes the connection without sending the frame or recording the ACK. The connection can stay open through normal refresh token rotation as long as the session ID (`sid`) stays the same and the check passes.

Plan versions may have an empty capability set, and tenants can still be provisioned with authentication and basic resources. Notice management and tenant-initiated message publishing are constrained jointly by the compiled capability catalog and the effective plan. Other basic management APIs continue to follow RBAC. Permission wildcards for ordinary tenants cannot enable disabled capabilities or access platform-only APIs.

Capability catalog variants return a complete `config_schema`; the initial variants accept only empty objects. Delivering notices to the message center requires both the notice and proactive messaging capabilities. The inbox, delivery of already accepted messages, and system task notifications are unaffected by the proactive messaging switch.

Configuration transfers are platform management operations. A system tenant operator explicitly specifies the tenant that owns the resources through `/api/v1/platform/tenants/{tenant_id}/config-packages` and `/api/v1/platform/tenants/{tenant_id}/config-transfers`. The `tenant_id` identifies the configuration source or application target; the operator still undergoes authorization and background revalidation as a system tenant identity. Configuration packages filter out platform management, tenant management, wildcard permissions, and capabilities that have not been enabled.

Each route declares one policy in the access catalog:

- `Public`: no login required.
- `Authenticated`: a valid session is required.
- `Permission`: a generated permission code is required.
- `Capability`: the capability must be enabled for both the current deployment and tenant.

The frontend routes missing permissions to 403, a known page with a missing capability to “Feature unavailable,” and an unknown page to 404.

Logged-in users read the current tenant's sidebar theme and skin through `GET /api/v1/common/shell-settings`. This API returns only fixed interface settings and does not accept configuration keys. Missing items return `null`, and the client uses defaults. Reading arbitrary configuration by key still requires configuration management permission.

## Errors

Error responses contain stable error codes, displayable messages, and request tracing information. Callers should handle them by HTTP status and error code rather than parsing the Chinese text.

The unified error envelope exposes only allowlisted values in `details.reason`: `invalid_parameters` (invalid request parameters), `captcha_invalid_or_expired` (invalid or expired CAPTCHA), `fixed_tenant_required` (the fixed tenant is required), and `system_tenant_required` (the system tenant is required). The frontend first uses the localized translation for a known reason; if the reason is unknown or absent, it falls back to the translation for `error_key`, without guessing the reason by parsing the server message. Internal authentication and database causes are not public and are never passed through this field.

- 400: invalid request or state transition.
- 401: unauthenticated or invalid session.
- 403: insufficient permission or tenant capability.
- 404: the resource does not exist, is outside the caller's authorized scope, or has been deleted. Standard resources configured with `owner_field` use the same data scope for listing, details, editing, and deletion. Writes lock rows within that scope in the current business transaction, and records outside the scope reveal no existence information. Scope-sensitive reads in the control database use the primary database to prevent stale user or department relationships on replicas from broadening the scope.
- 409: resource state conflict.
- 413: the number of matching export rows or the request body exceeds the limit.
- 501/503: a deployment capability is unavailable or a dependency is temporarily unavailable.

When the data-scope projection for a tenant business read or write is missing, not ready, or differs from the authoritative control-database version, the operation is rejected with HTTP 503, `error_key=tenant_data_target_unavailable`, and `Retry-After: 5`. Business data is temporarily unavailable: wait for projection synchronization before retrying. Refreshing the login session does not repair a lagging projection. This condition does not use `stale_runtime_epoch`, which denotes a change in the product runtime epoch.

## Tenant Product Changes

When applying a product change, pass the `plan_hash` and `preview_runtime_epoch` returned by the preview. The server checks assignment and override permissions and verifies the tenant runtime epoch and the target plan version in the transaction. Generate a fresh preview before submitting again if the preview has expired.

Submitting the current plan version and normalized overrides still records a successful operation in the audit log. Omitting `reason` retains the assignment note. Passing a different reason updates that note alone. The response contains the current product context and its existing epochs. Switching the plan version or changing overrides advances the runtime epoch and notifies clients to refresh the tenant context.

## Concurrent Notice Editing

Before editing a notice, read its details with `GET /api/v1/system/notices/{id}` and keep the `revision` from that response. When saving with `PUT /api/v1/system/notices/{id}`, submit that version as the required `expected_revision`. Both fields use decimal strings.

The server checks the version inside the authorized transaction. Each successful save increments the version by one. If another editor has updated the notice, the server returns HTTP 409 and preserves the saved record. Clients should keep the local edits, fetch the latest details, and let the editor decide how to merge the changes before submitting with the latest version.

## Filtered Exports

The seven export types use separate strongly typed requests with a unified envelope:

```json
{
  "filter": {},
  "confirm_all": false,
  "ids": ["101", "102"]
}
```

Requests do not accept `page` or `page_size`. When rows are selected, pass their string primary keys in `ids`. Only selected records that match the last successfully applied filters and data permissions are exported. At most 1000 IDs may be supplied, and duplicate IDs are normalized. Select all in a list selects only the current page; changing pages, refreshing, or switching sessions clears the selection.

When no rows are selected, omit `ids` or pass an empty list to export all matching pages using the last successfully applied filters. If the filters are empty, a second confirmation is required and `confirm_all` must be set to `true`.

Creation synchronously captures the matching row count, permission fingerprint, and `upper_id` snapshot. The Worker reads only `id <= upper_id`, excluding later additions. Any permission change causes the operation to fail closed.

Stable error codes include:

- `EXPORT_ALL_CONFIRMATION_REQUIRED`
- `EXPORT_NO_MATCHING_ROWS`

## Deleting Export Records

Single and batch deletion of terminal records share the following endpoint:

```http
POST /api/v1/common/jobs/deletions
Idempotency-Key: <retryable-key>
```

```json
{
  "ids": ["123", "456"]
}
```

After sorting and deduplication, there must be 1–100 IDs. The entire batch is first checked for tenant, requester, terminal state, and lease, then marked for deletion. Once accepted, records immediately disappear from the list and from the unread and download APIs. Object deletion failures are retried internally, and records do not reappear on the web page.

## Generating the Order API

After creating `order-business` with the `new-business` command in the README, replace the contents of the new `crates/order-business/src/resources/mod.rs` file, including the empty `descriptors()` function, with the following code. If the module already contains resources, keep them and append the `Order` descriptor to the existing list.

```rust
#[derive(ryframe_sdk::ResourceModel)]
#[resource(name = "order", title = "订单", table = "biz_order", database = "tenant")]
pub struct Order {
    #[resource(primary_key)]
    pub tenant_id: String,
    #[resource(primary_key, generated)]
    pub id: i64,
    #[resource(unique, filter, sort)]
    pub code: String,
    #[resource(read_only)]
    pub created_at: ryframe_sdk::time::OffsetDateTime,
    #[resource(read_only)]
    pub updated_at: ryframe_sdk::time::OffsetDateTime,
}

pub fn descriptors() -> Vec<ryframe_sdk::ResourceDescriptor> {
    vec![<Order as ryframe_sdk::ResourceModel>::descriptor()]
}
```

From the backend root, run `cargo generate -- resource --package order-business` to preview the changes, then run `cargo generate -- resource --package order-business --model Order --write`. Preview again and verify that the hand-written model and extensions are unchanged. Apply the database migrations in the development guide after generation.

## Contract Validation

After OpenAPI changes, run `cargo xtask generate api --write` to refresh the frontend's derived contract, then run the frontend consumer self-check and browser smoke checks. The contract tool uses the sole registered generator entry in the actual frontend Git worktree. When renaming it, stage the old entry removal and the new entry addition together. If a caller reports a missing operation or mismatched DTO, resynchronize the contract first, then check the operation IDs exported by the backend.

When multi-tenancy is enabled, the login page selects a tenant through the public tenant name search, and authentication requests pass the selected tenant identifier. Single-tenant mode does not display or request tenant selection. `GET /api/v1/auth/tenants` supports `search`, `page`, and `page_size`, with at most 50 items per page. It returns only the names and identifiers of enabled, unexpired tenants; tenant status is still revalidated during login.
