//! Admin dynamic library cover generator routes (`/Ferrofin/LibraryCover/*`).
//!
//! Non-contract Ferrofin core endpoints (`RequireAdmin`, listed in
//! `UNLISTED_ROUTES`) exposing the 16 cover styles ported from
//! `wio-ki/MoviePilot-Plugins`, live preview rendering, and one-click cover
//! generation & application onto a library's `Primary` image.

use std::sync::Arc;

use axum::extract::{Path, State};
use axum::routing::{get, post};
use axum::{Json, Router};
use ferrofin_model::cover_generator::{
    CoverCatalogDto, CoverGenerateRequestDto, CoverGenerateResultDto,
};
use ferrofin_traits::cover_generator::CoverGenerator;
use ferrofin_traits::error::ServiceError;

use crate::auth::RequireAdmin;
use crate::error::ApiError;
use crate::extract::{DotnetGuid, JsonBody};
use crate::state::AppState;

fn service(state: &AppState) -> Result<&Arc<dyn CoverGenerator>, ApiError> {
    state
        .cover_generator
        .as_ref()
        .ok_or_else(|| ApiError::Service(ServiceError::backend("cover generator not configured")))
}

/// `GET /Ferrofin/LibraryCover/Styles` — returns all 16 styles and fonts.
#[utoipa::path(
    get,
    path = "/Ferrofin/LibraryCover/Styles",
    responses(
        (status = 200, description = "Cover style and font catalog", body = CoverCatalogDto),
        (status = 401, description = "Unauthorized"),
        (status = 403, description = "Administrator access required")
    ),
    tag = "ferrofin"
)]
async fn get_styles(
    State(state): State<AppState>,
    RequireAdmin(_): RequireAdmin,
) -> Result<Json<CoverCatalogDto>, ApiError> {
    Ok(Json(service(&state)?.catalog()))
}

/// `GET /Ferrofin/LibraryCover/{libraryId}/Config` — returns saved cover settings.
#[utoipa::path(
    get,
    path = "/Ferrofin/LibraryCover/{libraryId}/Config",
    params(("libraryId" = String, Path, description = "Library item id")),
    responses(
        (status = 200, description = "Library cover generator config", body = CoverGenerateRequestDto),
        (status = 401, description = "Unauthorized"),
        (status = 403, description = "Administrator access required"),
        (status = 404, description = "Library not found")
    ),
    tag = "ferrofin"
)]
async fn get_config(
    State(state): State<AppState>,
    RequireAdmin(_): RequireAdmin,
    Path(DotnetGuid(library_id)): Path<DotnetGuid>,
) -> Result<Json<CoverGenerateRequestDto>, ApiError> {
    let cfg = service(&state)?.get_config(library_id).await?;
    Ok(Json(cfg))
}

/// `POST /Ferrofin/LibraryCover/{libraryId}/Config` — saves cover & auto-rotation settings.
#[utoipa::path(
    post,
    path = "/Ferrofin/LibraryCover/{libraryId}/Config",
    params(("libraryId" = String, Path, description = "Library item id")),
    request_body = CoverGenerateRequestDto,
    responses(
        (status = 200, description = "Saved library cover generator config", body = CoverGenerateRequestDto),
        (status = 400, description = "Invalid rotation interval"),
        (status = 401, description = "Unauthorized"),
        (status = 403, description = "Administrator access required"),
        (status = 404, description = "Library not found")
    ),
    tag = "ferrofin"
)]
async fn save_config(
    State(state): State<AppState>,
    RequireAdmin(_): RequireAdmin,
    Path(DotnetGuid(library_id)): Path<DotnetGuid>,
    JsonBody(req): JsonBody<CoverGenerateRequestDto>,
) -> Result<Json<CoverGenerateRequestDto>, ApiError> {
    let cfg = service(&state)?.save_config(library_id, req).await?;
    Ok(Json(cfg))
}

/// `POST /Ferrofin/LibraryCover/{libraryId}/Preview` — renders a fast preview.
#[utoipa::path(
    post,
    path = "/Ferrofin/LibraryCover/{libraryId}/Preview",
    params(("libraryId" = String, Path, description = "Library item id")),
    request_body = CoverGenerateRequestDto,
    responses(
        (status = 200, description = "Rendered preview image", body = CoverGenerateResultDto),
        (status = 400, description = "No artwork available in library"),
        (status = 401, description = "Unauthorized"),
        (status = 403, description = "Administrator access required"),
        (status = 404, description = "Library not found")
    ),
    tag = "ferrofin"
)]
async fn preview_cover(
    State(state): State<AppState>,
    RequireAdmin(_): RequireAdmin,
    Path(DotnetGuid(library_id)): Path<DotnetGuid>,
    JsonBody(req): JsonBody<CoverGenerateRequestDto>,
) -> Result<Json<CoverGenerateResultDto>, ApiError> {
    let res = service(&state)?.preview(library_id, req).await?;
    Ok(Json(res))
}

/// `POST /Ferrofin/LibraryCover/{libraryId}/Generate` — renders and saves the cover.
#[utoipa::path(
    post,
    path = "/Ferrofin/LibraryCover/{libraryId}/Generate",
    params(("libraryId" = String, Path, description = "Library item id")),
    request_body = CoverGenerateRequestDto,
    responses(
        (status = 200, description = "Generated and applied library cover", body = CoverGenerateResultDto),
        (status = 400, description = "No artwork available in library"),
        (status = 401, description = "Unauthorized"),
        (status = 403, description = "Administrator access required"),
        (status = 404, description = "Library not found")
    ),
    tag = "ferrofin"
)]
async fn generate_cover(
    State(state): State<AppState>,
    RequireAdmin(_): RequireAdmin,
    Path(DotnetGuid(library_id)): Path<DotnetGuid>,
    JsonBody(req): JsonBody<CoverGenerateRequestDto>,
) -> Result<Json<CoverGenerateResultDto>, ApiError> {
    let res = service(&state)?.generate_and_apply(library_id, req).await?;
    Ok(Json(res))
}

/// Registers `/Ferrofin/LibraryCover/*` onto `router`.
pub fn register(router: Router<AppState>) -> Router<AppState> {
    router
        .route("/Ferrofin/LibraryCover/Styles", get(get_styles))
        .route(
            "/Ferrofin/LibraryCover/{libraryId}/Config",
            get(get_config).post(save_config),
        )
        .route(
            "/Ferrofin/LibraryCover/{libraryId}/Preview",
            post(preview_cover),
        )
        .route(
            "/Ferrofin/LibraryCover/{libraryId}/Generate",
            post(generate_cover),
        )
}
