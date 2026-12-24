//! SQLite queries for [`super::idle_strm_probe::IdleStrmProbeTask`].

use ferrofin_db::Database;
use ferrofin_traits::error::ServiceError;

use crate::db_error::db_err;

/// Lists non-folder, non-virtual `.strm` video/audio items that currently have
/// no cached rows in `MediaStreamInfos`, newest first.
pub(crate) async fn unprobed_strm_items(
    db: &Database,
) -> Result<Vec<(String, String)>, ServiceError> {
    sqlx::query_as(
        r#"SELECT "Id", "Path"
           FROM "BaseItems"
           WHERE "IsFolder" = 0
             AND COALESCE("IsVirtualItem", 0) = 0
             AND "MediaType" IN ('Video', 'Audio')
             AND "Path" IS NOT NULL
             AND LOWER("Path") LIKE '%.strm'
             AND NOT EXISTS (
                 SELECT 1 FROM "MediaStreamInfos" m WHERE m."ItemId" = "BaseItems"."Id"
             )
           ORDER BY "DateCreated" DESC"#,
    )
    .fetch_all(db.pool())
    .await
    .map_err(db_err)
}

/// Returns whether `item_id` already has at least one cached row in
/// `MediaStreamInfos`.
pub(crate) async fn has_cached_streams(db: &Database, item_id: &str) -> Result<bool, ServiceError> {
    let exists: i64 = sqlx::query_scalar(
        r#"SELECT EXISTS(SELECT 1 FROM "MediaStreamInfos" WHERE "ItemId" = ?1)"#,
    )
    .bind(item_id)
    .fetch_one(db.pool())
    .await
    .map_err(db_err)?;
    Ok(exists != 0)
}
