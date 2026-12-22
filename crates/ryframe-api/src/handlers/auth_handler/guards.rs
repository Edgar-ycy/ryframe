use std::net::{Ipv6Addr, SocketAddr};

use crate::http::{ApiResponse, HttpResult, api_path};
use axum::{
    Json,
    http::{HeaderMap, HeaderValue, Method, StatusCode, Uri, header},
    response::{IntoResponse, Response},
};
use axum_extra::extract::cookie::{Cookie, CookieJar};
use ryframe_application::TenantContext;
use ryframe_auth::jwt::TokenSettings;
use ryframe_kernel::AppError;

use super::cookies::{CSRF_COOKIE, csrf_header};
use crate::{dto::auth_dto::LoginRequest, state::AppState};

pub(super) fn extract_ip(state: &AppState, headers: &HeaderMap, remote_addr: SocketAddr) -> String {
    state
        .trusted_proxies
        .client_ip(headers, remote_addr.ip())
        .to_string()
}

pub(super) fn extract_user_agent(headers: &HeaderMap) -> &str {
    headers
        .get("user-agent")
        .and_then(|value| value.to_str().ok())
        .unwrap_or("")
}

pub(super) fn verify_csrf(
    jar: &CookieJar,
    headers: &HeaderMap,
    settings: &TokenSettings,
    expected_sid: Option<&str>,
) -> HttpResult<String> {
    let header_token = csrf_header(headers).ok_or_else(|| {
        crate::metrics::record_csrf_rejection();
        AppError::Authorization("missing CSRF challenge".into())
    })?;
    let cookie_token = jar.get(CSRF_COOKIE).map(Cookie::value).ok_or_else(|| {
        crate::metrics::record_csrf_rejection();
        AppError::Authorization("missing CSRF challenge cookie".into())
    })?;
    if header_token != cookie_token {
        crate::metrics::record_csrf_rejection();
        return Err(AppError::Authorization("CSRF challenge mismatch".into()).into());
    }
    let claims = ryframe_auth::jwt::decode_csrf(header_token, settings).inspect_err(|_| {
        crate::metrics::record_csrf_rejection();
    })?;
    if claims.sid.as_deref() != expected_sid {
        crate::metrics::record_csrf_rejection();
        return Err(
            AppError::Authorization("CSRF challenge is not bound to this session".into()).into(),
        );
    }
    Ok(claims.jti)
}

pub(super) fn validate_auth_origin(state: &AppState, headers: &HeaderMap) -> HttpResult<()> {
    validate_origin(
        headers,
        state.settings.production,
        &state.settings.cors.allow_origins,
        None,
    )
}

pub(super) fn validate_csrf_origin(
    state: &AppState,
    headers: &HeaderMap,
    method: &Method,
) -> HttpResult<()> {
    validate_origin(
        headers,
        state.settings.production,
        &state.settings.cors.allow_origins,
        Some(method),
    )
}

fn validate_origin(
    headers: &HeaderMap,
    production: bool,
    allowed: &[String],
    csrf_method: Option<&Method>,
) -> HttpResult<()> {
    let allowlisted = |origin: &str| allowed.iter().any(|entry| entry == origin);
    let reason = if headers.contains_key(header::ORIGIN) {
        if unique_header(headers, header::ORIGIN).is_some_and(|origin| {
            allowlisted(origin) && http_origin(origin, production) == Some(origin)
        }) {
            return Ok(());
        }
        "request origin is not allowed"
    } else {
        // 浏览器同源 GET 可能省略 Origin。Axum 的 GET 路由也匹配 HEAD，须核对实际方法。
        if !production
            || (csrf_method == Some(&Method::GET)
                && unique_header(headers, "sec-fetch-site") == Some("same-origin")
                && matches!(
                    unique_header(headers, "sec-fetch-mode"),
                    Some("cors" | "same-origin")
                )
                && unique_header(headers, header::REFERER)
                    .and_then(|value| http_origin(value, true))
                    .is_some_and(allowlisted))
        {
            return Ok(());
        }
        "Origin header is required in production"
    };
    crate::metrics::record_csrf_rejection();
    Err(AppError::Authorization(reason.into()).into())
}

fn unique_header(headers: &HeaderMap, name: impl header::AsHeaderName) -> Option<&str> {
    let mut values = headers.get_all(name).iter();
    let value = values.next()?.to_str().ok()?;
    values.next().is_none().then_some(value)
}

fn http_origin(value: &str, https_only: bool) -> Option<&str> {
    // Uri 解析可能忽略片段，端口解析失败与未指定端口也须区分。
    if value.contains(['#', '\\']) || value.bytes().any(|byte| byte.is_ascii_whitespace()) {
        return None;
    }
    let uri = value.parse::<Uri>().ok()?;
    let authority = uri.authority()?;
    let origin = value.get(..uri.scheme_str()?.len() + "://".len() + authority.as_str().len())?;
    if (!origin.starts_with("https://") && (https_only || !origin.starts_with("http://")))
        || authority.as_str().is_empty()
        || authority.as_str().contains('@')
    {
        return None;
    }
    let host = authority.host();
    if let Some(address) = host.strip_prefix('[') {
        address.strip_suffix(']')?.parse::<Ipv6Addr>().ok()?;
    } else if !host
        .strip_suffix('.')
        .unwrap_or(host)
        .split('.')
        .all(|label| {
            !label.is_empty()
                && label
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
        })
    {
        return None;
    }
    let suffix = authority.as_str().strip_prefix(host)?;
    if !suffix.is_empty() {
        let port = suffix.strip_prefix(':')?;
        if port.starts_with('0') || !port.bytes().all(|byte| byte.is_ascii_digit()) {
            return None;
        }
        port.parse::<u16>().ok()?;
    }
    Some(origin)
}

pub(super) async fn enforce_login_rate_limit(
    state: &AppState,
    tenant_id: &str,
    username: &str,
    client_ip: &str,
) -> HttpResult<Option<Response>> {
    if !state.settings.rate_limit.enabled {
        return Ok(None);
    }
    let login_rate_limit_rule = format!("POST {}", api_path("auth/login"));
    let limit = state
        .settings
        .rate_limit
        .api_limits
        .get(&login_rate_limit_rule)
        .copied()
        .unwrap_or(5);
    let window = state.settings.rate_limit.api_window_secs.max(1);
    let normalized_username = username.trim().to_lowercase();
    let principal_digest = ryframe_auth::stable_scope_digest(&[tenant_id, &normalized_username]);
    for (scope, key) in [
        (
            "login_principal",
            format!("auth:login:principal:{principal_digest}"),
        ),
        ("login_ip", format!("auth:login:ip:{client_ip}")),
    ] {
        let decision = state
            .rate_limiter
            .acquire(&key, window, limit)
            .await
            .map_err(|error| {
                tracing::error!(%error, "login rate limiter unavailable");
                crate::metrics::record_redis_degraded("login_rate_limit");
                AppError::ServiceUnavailable("rate limit service unavailable".into())
            })?;
        if !decision.allowed {
            crate::metrics::record_rate_limit_rejection(scope);
            let mut response = (
                StatusCode::TOO_MANY_REQUESTS,
                Json(ApiResponse::<()>::fail(
                    429,
                    "too many login attempts; try again later",
                    "rate_limited",
                )),
            )
                .into_response();
            response.headers_mut().insert(
                header::RETRY_AFTER,
                HeaderValue::from_str(&decision.retry_after_secs.to_string())
                    .unwrap_or_else(|_| HeaderValue::from_static("60")),
            );
            return Ok(Some(response));
        }
    }
    Ok(None)
}

pub(super) async fn verify_captcha_if_enabled(
    state: &AppState,
    tenant_id: &str,
    req: &LoginRequest,
) -> HttpResult<()> {
    let captcha_enabled = state
        .services
        .content
        .config
        .find_public_value(tenant_id, "sys.account.captchaEnabled")
        .await?
        .map(|value| value == "true")
        .unwrap_or(true);
    if !captcha_enabled {
        return Ok(());
    }

    let captcha_id = req
        .captcha_id
        .as_deref()
        .filter(|value| !value.is_empty())
        .ok_or_else(|| AppError::Validation("验证码ID不能为空".into()))?;
    let captcha_code = req
        .captcha_code
        .as_deref()
        .filter(|value| !value.is_empty())
        .ok_or_else(|| AppError::Validation("验证码不能为空".into()))?;
    let valid = state
        .services
        .identity
        .captcha
        .verify(captcha_id, captcha_code)
        .await
        .inspect_err(|_| {
            crate::metrics::record_redis_degraded("captcha_store");
        })?;
    if !valid {
        return Err(AppError::Validation("验证码错误或已过期".into()).into());
    }
    Ok(())
}

pub(super) fn tenant_id(
    state: &AppState,
    tenant_context: Option<axum::Extension<TenantContext>>,
    headers: &HeaderMap,
) -> HttpResult<String> {
    if state.settings.multi_tenancy.fixed_tenant_id().is_some() {
        return crate::handler_utils::tenant_id_from_headers(
            headers,
            &state.settings.multi_tenancy,
        );
    }
    tenant_context
        .map(|axum::Extension(context)| context.tenant_id)
        .map(Ok)
        .unwrap_or_else(|| {
            crate::handler_utils::tenant_id_from_headers(headers, &state.settings.multi_tenancy)
        })
}

#[cfg(test)]
mod origin_tests {
    use super::*;
    use crate::http::HttpAppError;

    const ORIGIN: &str = "https://app.example.test";

    fn browser_headers() -> HeaderMap {
        let mut headers = HeaderMap::new();
        headers.insert("sec-fetch-site", HeaderValue::from_static("same-origin"));
        headers.insert("sec-fetch-mode", HeaderValue::from_static("cors"));
        headers.insert(
            header::REFERER,
            HeaderValue::from_static("https://app.example.test/login?next=%2Fhome"),
        );
        headers
    }

    fn assert_rejected(result: HttpResult<()>) {
        assert!(matches!(
            result,
            Err(HttpAppError(AppError::Authorization(_)))
        ));
    }

    #[test]
    fn explicit_origin_must_be_unique_and_allowed_even_with_valid_fetch_headers() {
        let allowed = [ORIGIN.to_owned()];
        let mut headers = HeaderMap::new();
        headers.insert(header::ORIGIN, HeaderValue::from_static(ORIGIN));
        validate_origin(&headers, true, &allowed, None).unwrap();
        validate_origin(&headers, true, &allowed, Some(&Method::GET)).unwrap();

        for bad in [
            HeaderValue::from_static("null"),
            HeaderValue::from_static(""),
            HeaderValue::from_static("https://app.example.test.evil"),
            HeaderValue::from_bytes(b"\xff").unwrap(),
        ] {
            let mut headers = browser_headers();
            headers.insert(header::ORIGIN, bad);
            for production in [false, true] {
                assert_rejected(validate_origin(&headers, production, &allowed, None));
                assert_rejected(validate_origin(
                    &headers,
                    production,
                    &allowed,
                    Some(&Method::GET),
                ));
            }
        }
        let mut headers = browser_headers();
        headers.append(header::ORIGIN, HeaderValue::from_static(ORIGIN));
        headers.append(header::ORIGIN, HeaderValue::from_static(ORIGIN));
        assert_rejected(validate_origin(&headers, true, &allowed, None));
        assert_rejected(validate_origin(
            &headers,
            true,
            &allowed,
            Some(&Method::GET),
        ));
    }

    #[test]
    fn missing_origin_is_allowed_only_for_the_production_csrf_get_or_nonproduction() {
        let allowed = [ORIGIN.to_owned()];
        let mut headers = browser_headers();
        for mode in ["cors", "same-origin"] {
            headers.insert("sec-fetch-mode", HeaderValue::from_static(mode));
            validate_origin(&headers, true, &allowed, Some(&Method::GET)).unwrap();
            assert_rejected(validate_origin(&headers, true, &allowed, None));
            for method in [Method::HEAD, Method::POST, Method::DELETE] {
                assert_rejected(validate_origin(&headers, true, &allowed, Some(&method)));
            }
        }
        let mut headers = HeaderMap::new();
        for method in [None, Some(&Method::GET)] {
            validate_origin(&headers, false, &[], method).unwrap();
            assert_rejected(validate_origin(&headers, true, &allowed, method));
        }
        let local = "http://localhost:5173";
        headers.insert(header::ORIGIN, HeaderValue::from_static(local));
        validate_origin(&headers, false, &[local.to_owned()], None).unwrap();
        assert_rejected(validate_origin(&headers, true, &[local.to_owned()], None));
    }

    #[test]
    fn fetch_evidence_requires_one_of_each_header_and_disallows_navigation_or_other_sites() {
        let allowed = [ORIGIN.to_owned()];
        let check =
            |headers: &HeaderMap| validate_origin(headers, true, &allowed, Some(&Method::GET));
        for key in ["sec-fetch-site", "sec-fetch-mode", "referer"] {
            let mut headers = browser_headers();
            headers.insert(header::HOST, HeaderValue::from_static("app.example.test"));
            headers.insert("x-forwarded-proto", HeaderValue::from_static("https"));
            headers.insert(
                "x-forwarded-host",
                HeaderValue::from_static("app.example.test"),
            );
            let value = headers.remove(key).unwrap();
            assert_rejected(check(&headers));
            headers.append(key, value.clone());
            headers.append(key, value);
            assert_rejected(check(&headers));
        }
        for (key, bad) in [
            ("sec-fetch-site", "same-site"),
            ("sec-fetch-site", "cross-site"),
            ("sec-fetch-site", "none"),
            ("sec-fetch-site", "same-origin, same-origin"),
            ("sec-fetch-mode", "navigate"),
            ("sec-fetch-mode", "no-cors"),
        ] {
            let mut headers = browser_headers();
            headers.insert(key, HeaderValue::from_static(bad));
            assert_rejected(check(&headers));
        }
    }

    #[test]
    fn referer_uses_the_full_https_authority_including_ipv6_and_explicit_ports() {
        let mut headers = browser_headers();
        for origin in [
            ORIGIN,
            "https://app.example.test:8443",
            "https://[::1]",
            "https://[::1]:8443",
        ] {
            headers.insert(
                header::REFERER,
                format!("{origin}/sign-in").parse().unwrap(),
            );
            validate_origin(&headers, true, &[origin.to_owned()], Some(&Method::GET)).unwrap();
        }
        for bad in [
            "null",
            "/login",
            "https://app.example.test.evil/",
            "https://app.example.test:443/",
            "https://app.example.test:8443/",
            "https://app.example.test@evil.test/",
            "https://evil.test@app.example.test/",
            "https://app.example.test/#fragment",
            "https://app.example.test/path with space",
            "https://app.example.test/\\evil",
        ] {
            headers.insert(header::REFERER, HeaderValue::from_static(bad));
            assert_rejected(validate_origin(
                &headers,
                true,
                &[ORIGIN.to_owned()],
                Some(&Method::GET),
            ));
        }
    }

    #[test]
    fn malformed_origins_fail_even_if_configured() {
        for bad in [
            "null",
            "http://app.example.test",
            "https://",
            "https://:443",
            "https://app.example.test/",
            "https://app.example.test?query",
            "https://evil@app.example.test",
            "https://app.example.test:",
            "https://app.example.test:0",
            "https://app.example.test:+443",
            "https://app.example.test:0443",
            "https://app.example.test:65536",
            "https://app.example.test:bad",
            "https://[::1]:443:443",
            "https://[bad]",
        ] {
            let allowed = [bad.to_owned()];
            let mut headers = browser_headers();
            headers.insert(header::REFERER, format!("{bad}/").parse().unwrap());
            assert_rejected(validate_origin(
                &headers,
                true,
                &allowed,
                Some(&Method::GET),
            ));
            headers.insert(header::ORIGIN, HeaderValue::from_static(bad));
            assert_rejected(validate_origin(&headers, true, &allowed, None));
        }
    }
}
