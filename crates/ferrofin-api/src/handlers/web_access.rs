//! Admin web-client login control routes (`/Ferrofin/WebAccess`).
//!
//! Non-contract Ferrofin endpoints (`RequireAdmin`) allowing administrators to
//! toggle whether non-administrator users may log in and browse via web
//! browsers (`Jellyfin Web`, `Emby Web`, etc.).

use axum::extract::State;
use axum::routing::get;
use axum::{Json, Router};
use ferrofin_model::client_access::ClientAccessSettings;
use ferrofin_traits::error::ServiceError;
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::auth::RequireAdmin;
use crate::error::ApiError;
use crate::extract::JsonBody;
use crate::state::AppState;

/// Payload returned and accepted by `/Ferrofin/WebAccess`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "PascalCase")]
pub struct WebAccessDto {
    /// Whether non-administrator users may log in and browse via web clients.
    pub allow_web_login: bool,
}

/// `GET /Ferrofin/WebAccess` — reads the current web-client login toggle.
#[utoipa::path(
    get,
    path = "/Ferrofin/WebAccess",
    responses(
        (status = 200, description = "Current web access toggle", body = WebAccessDto),
        (status = 401, description = "Unauthorized"),
        (status = 403, description = "Administrator access required")
    ),
    tag = "ferrofin"
)]
async fn get_web_access(
    State(state): State<AppState>,
    RequireAdmin(_): RequireAdmin,
) -> Result<Json<WebAccessDto>, ApiError> {
    Ok(Json(WebAccessDto {
        allow_web_login: state.allow_web_login(),
    }))
}

/// `POST /Ferrofin/WebAccess` — updates and immediately applies the toggle.
#[utoipa::path(
    post,
    path = "/Ferrofin/WebAccess",
    request_body = WebAccessDto,
    responses(
        (status = 200, description = "Updated web access toggle", body = WebAccessDto),
        (status = 401, description = "Unauthorized"),
        (status = 403, description = "Administrator access required")
    ),
    tag = "ferrofin"
)]
async fn set_web_access(
    State(state): State<AppState>,
    RequireAdmin(_): RequireAdmin,
    JsonBody(body): JsonBody<WebAccessDto>,
) -> Result<Json<WebAccessDto>, ApiError> {
    let policy = state
        .web_access
        .as_ref()
        .ok_or_else(|| ApiError::Service(ServiceError::backend("web access policy not wired")))?;
    let allow_web_login = policy.set_allow_web_login(body.allow_web_login).await?;
    Ok(Json(WebAccessDto { allow_web_login }))
}

/// Registers `/Ferrofin/WebAccess` onto `router`.
pub fn register(router: Router<AppState>) -> Router<AppState> {
    router
        .route(
            "/Ferrofin/WebAccess",
            get(get_web_access).post(set_web_access),
        )
        .route(
            "/Ferrofin/ClientAccess",
            get(get_client_access).post(set_client_access),
        )
}

async fn get_client_access(
    State(state): State<AppState>,
    RequireAdmin(_): RequireAdmin,
) -> Result<Json<ClientAccessSettings>, ApiError> {
    Ok(Json(
        state
            .web_access
            .as_ref()
            .map_or_else(ClientAccessSettings::default, |policy| {
                policy.client_settings()
            }),
    ))
}

async fn set_client_access(
    State(state): State<AppState>,
    RequireAdmin(_): RequireAdmin,
    JsonBody(settings): JsonBody<ClientAccessSettings>,
) -> Result<Json<ClientAccessSettings>, ApiError> {
    let policy = state
        .web_access
        .as_ref()
        .ok_or_else(|| ServiceError::backend("client access policy not wired"))?;
    Ok(Json(policy.set_client_settings(settings).await?))
}
