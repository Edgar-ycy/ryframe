use crate::RequestPrincipal;
use crate::http::{ApiResponse, HttpResult};
use axum::{
    Json, Router,
    extract::{DefaultBodyLimit, Multipart, State, multipart::MultipartRejection},
};
use ryframe_kernel::AppError;
use ryframe_macro::{get, put, route};
use validator::Validate;

use crate::{
    dto::{
        multipart_dto::FileUploadForm,
        profile_dto::{AvatarResponse, ChangePasswordRequest, UpdateProfileRequest},
        public_dto::{UploadResponse, UserProfileResponse},
    },
    state::AppState,
};

/// 个人中心路由
///
/// 不内嵌 `.with_state()`，由父路由统一注入 AppState。
/// 认证和操作日志中间件在父路由 (auth_router) 中统一注册。
pub fn profile_router() -> Router<AppState> {
    Router::new()
        .merge(route!(get_profile))
        .merge(route!(update_profile))
        .merge(route!(change_password))
        .merge(route!(update_avatar).layer(DefaultBodyLimit::disable()))
}

/// 获取个人信息
#[get("/")]
#[utoipa::path(get, path = "/api/v1/auth/profile", tag = "个人中心",
    responses((status = 200, description = "个人信息", body = ApiResponse<UserProfileResponse>)), security(("bearer" = [])))]
pub async fn get_profile(
    State(state): State<AppState>,
    current_user: RequestPrincipal,
) -> HttpResult<Json<ApiResponse<UserProfileResponse>>> {
    let profile = state
        .services
        .identity
        .profile
        .get_profile(&current_user)
        .await?;

    Ok(Json(ApiResponse::success(profile.into())))
}

/// 更新个人信息
#[put("/")]
#[utoipa::path(put, path = "/api/v1/auth/profile", tag = "个人中心",
    request_body = UpdateProfileRequest, responses((status = 200, description = "更新成功", body = crate::http::ApiEmptyResponse)), security(("bearer" = [])))]
pub async fn update_profile(
    State(state): State<AppState>,
    current_user: RequestPrincipal,
    Json(req): Json<UpdateProfileRequest>,
) -> HttpResult<Json<ApiResponse<()>>> {
    req.validate()?;
    state
        .services
        .identity
        .profile
        .update_profile(
            &current_user,
            req.nickname,
            req.email.unwrap_or_default(),
            req.phone.unwrap_or_default(),
            req.preferred_locale,
        )
        .await?;

    Ok(Json(ApiResponse::success_no_data()))
}

/// 修改密码
#[put("/password")]
#[utoipa::path(put, path = "/api/v1/auth/profile/password", tag = "个人中心",
    request_body = ChangePasswordRequest, responses((status = 200, description = "修改成功", body = crate::http::ApiEmptyResponse)), security(("bearer" = [])))]
pub async fn change_password(
    State(state): State<AppState>,
    current_user: RequestPrincipal,
    Json(req): Json<ChangePasswordRequest>,
) -> HttpResult<Json<ApiResponse<()>>> {
    req.validate()?;
    ryframe_auth::password::validate_with_policy(
        &req.new_password,
        &state.settings.password_policy,
    )?;

    state
        .services
        .identity
        .profile
        .change_password(&current_user, &req.old_password, &req.new_password)
        .await?;

    let sessions = state.services.identity.auth.refresh_sessions();
    for sid in sessions
        .session_sids_for_user(&current_user.tenant_id, current_user.user_id)
        .await?
    {
        sessions
            .revoke_for_user(&current_user.tenant_id, current_user.user_id, &sid)
            .await?;
    }

    Ok(Json(ApiResponse::success_no_data()))
}

/// 更新头像（直接接受文件上传）
///
/// 请求格式: multipart/form-data，字段名 `file`。
/// 上传后自动写入 sys_file 元数据表并更新 sys_user.avatar。
#[put("/avatar")]
#[utoipa::path(put, path = "/api/v1/auth/profile/avatar", tag = "个人中心",
    request_body(content = FileUploadForm, content_type = "multipart/form-data"),
    responses(
        (status = 200, description = "头像更新成功", body = ApiResponse<AvatarResponse>),
        (status = 400, description = "上传表单或头像内容无效"),
        (status = 413, description = "上传内容超过配置的头像大小限制"),
        (status = 503, description = "数据库或对象存储暂不可用")
    ),
    security(("bearer" = [])))]
pub async fn update_avatar(
    State(state): State<AppState>,
    current_user: RequestPrincipal,
    multipart: Result<Multipart, MultipartRejection>,
) -> HttpResult<Json<ApiResponse<AvatarResponse>>> {
    let mut multipart = multipart?;
    let mut avatar_upload = None;

    while let Some(field) = multipart.next_field().await? {
        let filename = match field.file_name() {
            Some(name) => name.to_string(),
            None => continue,
        };

        let data = field.bytes().await?;

        // 委托 FileService 处理上传逻辑
        avatar_upload = Some(
            state
                .services
                .content
                .file
                .upload_avatar(
                    &current_user,
                    filename,
                    data.to_vec(),
                    state.settings.upload.avatar_max_bytes as u64,
                )
                .await?,
        );
        break;
    }

    let avatar_upload =
        avatar_upload.ok_or_else(|| AppError::Validation("未找到上传的头像文件".into()))?;
    let avatar_upload = UploadResponse::from(avatar_upload);
    let avatar_file_id = crate::handler_utils::parse_id(&avatar_upload.file_id, "头像文件标识无效")
        .map_err(|_| AppError::Internal("头像文件标识无效".into()))?;
    let avatar_url = avatar_upload.file_url;

    if let Err(error) = state
        .services
        .identity
        .profile
        .update_avatar(&current_user, avatar_url.clone(), avatar_file_id)
        .await
    {
        if let Err(cleanup_error) = state
            .services
            .identity
            .profile
            .schedule_unreferenced_avatar_cleanup(&current_user, avatar_file_id)
            .await
        {
            tracing::error!(
                file_id = avatar_file_id,
                %cleanup_error,
                "头像关联失败后无法安排孤儿文件回收"
            );
        }
        return Err(error.into());
    }

    Ok(Json(ApiResponse::success(AvatarResponse { avatar_url })))
}
