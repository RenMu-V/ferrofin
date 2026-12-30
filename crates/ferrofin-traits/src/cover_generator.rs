//! Core library cover generator trait (`CoverGenerator`).
//!
//! Implemented in `ferrofin-core` and consumed directly by `ferrofin-api`
//! (`/Ferrofin/LibraryCover/*`). Built into Ferrofin core — not a plugin.

use async_trait::async_trait;
use ferrofin_model::cover_generator::{
    CoverCatalogDto, CoverGenerateRequestDto, CoverGenerateResultDto,
};
use uuid::Uuid;

use crate::error::ServiceError;

/// Dynamic library cover generator service.
#[async_trait]
pub trait CoverGenerator: Send + Sync {
    /// Returns the 16 built-in cover styles and selectable title fonts.
    fn catalog(&self) -> CoverCatalogDto;

    /// Reads the last saved cover configuration for `library_id`, or defaults.
    async fn get_config(&self, library_id: Uuid) -> Result<CoverGenerateRequestDto, ServiceError>;

    /// Saves per-library cover settings (including auto-rotation schedule)
    /// without re-rendering immediately.
    async fn save_config(
        &self,
        library_id: Uuid,
        req: CoverGenerateRequestDto,
    ) -> Result<CoverGenerateRequestDto, ServiceError>;

    /// Renders a fast single-frame preview without overwriting the library cover.
    async fn preview(
        &self,
        library_id: Uuid,
        req: CoverGenerateRequestDto,
    ) -> Result<CoverGenerateResultDto, ServiceError>;

    /// Renders a full static or animated cover and saves it as the library's
    /// `Primary` image, persisting the configuration for future edits.
    async fn generate_and_apply(
        &self,
        library_id: Uuid,
        req: CoverGenerateRequestDto,
    ) -> Result<CoverGenerateResultDto, ServiceError>;
}

fn _assert_object_safe(_: &dyn CoverGenerator) {}
