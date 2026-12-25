use crate::http::{ApiResponse, HttpResult};
use axum::{Json, extract::State};
use ryframe_kernel::AppError;
use validator::Validate;

use crate::{dto::auth_dto::CompletePasswordResetRequest, state::AppState};

#[utoipa::path(
    post,
    path = "/api/v1/auth/password-reset/complete",
    tag = "认证",
    request_body = CompletePasswordResetRequest,
    responses(
        (status = 200, description = "密码已重置", body = crate::http::ApiEmptyResponse),
        (status = 400, description = "参数校验失败"),
        (status = 401, description = "重置令牌无效")
    )
)]
pub async fn complete_password_reset(
    State(state): State<AppState>,
    Json(req): Json<CompletePasswordResetRequest>,
) -> HttpResult<Json<ApiResponse<()>>> {
    req.validate()?;
    ryframe_auth::password::validate_with_policy(
        &req.new_password,
        &state.settings.password_policy,
    )?;
    let request_id = crate::handler_utils::parse_id(&req.request_id, "无效的重置请求ID")?;
    let tenant_id = match state.settings.multi_tenancy.fixed_tenant_id() {
        Some(fixed_tenant_id) => match req.tenant_id.as_deref() {
            None => fixed_tenant_id,
            Some(requested_tenant_id) if requested_tenant_id == fixed_tenant_id => fixed_tenant_id,
            Some(_) => {
                return Err(AppError::Validation(format!(
                    "单租户模式只允许使用 {fixed_tenant_id} 租户"
                ))
                .into());
            }
        },
        None => req
            .tenant_id
            .as_deref()
            .ok_or_else(|| AppError::Validation("缺少租户信息".into()))?,
    };
    state
        .services
        .identity
        .user
        .complete_password_reset_request(tenant_id, request_id, &req.token, &req.new_password)
        .await?;
    Ok(Json(ApiResponse::success_no_data()))
}
