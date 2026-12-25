//! Per-user outbound traffic accounting middleware.
//!
//! Wraps authenticated non-API-key response bodies to measure actual
//! transmitted bytes (not just `Content-Length`, so aborted range requests and
//! seeks report true egress) and periodically flushes chunks to
//! [`ferrofin_traits::playback_stats::PlaybackStats::record_traffic`].

use std::sync::Arc;

use axum::body::Body;
use axum::extract::{Request, State};
use axum::http::{Method, StatusCode, header};
use axum::middleware::Next;
use axum::response::Response;
use chrono::Utc;
use ferrofin_traits::options::AuthorizationInfo;
use ferrofin_traits::playback_stats::{PlaybackStats, TrafficSample};
use futures_util::StreamExt as _;
use uuid::Uuid;

use crate::error::ApiError;
use crate::state::AppState;

/// Flush streaming traffic every 4 MiB so live heavy downloads show up in the
/// admin dashboard without waiting for a long-running HTTP stream to close.
const FLUSH_THRESHOLD_BYTES: i64 = 4 * 1024 * 1024;

/// Returns `true` when `path` serves media streaming or file download bytes
/// (as opposed to JSON API metadata or poster thumbnails).
#[must_use]
pub fn is_media_traffic_path(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    if lower.starts_with("/videos/")
        || lower.starts_with("/audio/")
        || lower.starts_with("/livestreams/")
    {
        return true;
    }
    if lower.starts_with("/items/") {
        return lower.ends_with("/download")
            || lower.ends_with("/file")
            || lower.contains("/download/")
            || lower.contains("/file/");
    }
    false
}

struct TrafficAccountant {
    profile: ferrofin_traits::client_access::ClientProfile,
    recorder: Arc<dyn PlaybackStats>,
    user_id: Uuid,
    is_media: bool,
    unflushed_bytes: i64,
    request_counted: bool,
}

impl TrafficAccountant {
    fn add_bytes(&mut self, len: usize) {
        let delta = i64::try_from(len).unwrap_or(i64::MAX);
        self.unflushed_bytes = self.unflushed_bytes.saturating_add(delta);
        if self.unflushed_bytes >= FLUSH_THRESHOLD_BYTES {
            self.flush();
        }
    }

    fn flush(&mut self) {
        if self.unflushed_bytes <= 0 {
            return;
        }
        let bytes = self.unflushed_bytes;
        let requests = i64::from(!self.request_counted);
        self.unflushed_bytes = 0;
        self.request_counted = true;
        self.recorder.record_traffic(TrafficSample {
            profile: self.profile.clone(),
            user_id: self.user_id,
            bytes_sent: bytes,
            media_bytes_sent: if self.is_media { bytes } else { 0 },
            request_count: requests,
            at: Utc::now(),
        });
    }
}

impl Drop for TrafficAccountant {
    fn drop(&mut self) {
        self.flush();
    }
}

fn wrap_counting_body(body: Body, accountant: TrafficAccountant) -> Body {
    Body::from_stream(futures_util::stream::unfold(
        (body.into_data_stream(), accountant, false),
        |(mut stream, mut accountant, failed)| async move {
            if failed {
                return None;
            }
            match stream.next().await {
                Some(Ok(bytes)) => {
                    accountant.add_bytes(bytes.len());
                    Some((Ok::<_, axum::Error>(bytes), (stream, accountant, false)))
                }
                Some(Err(error)) => Some((Err(error), (stream, accountant, true))),
                None => None,
            }
        },
    ))
}

/// Middleware mounted inside [`crate::auth::auth_context_layer`] that counts
/// actual outbound response bytes per authenticated user.
///
/// Pass-through (zero body wrapping) when:
/// - `playback_stats` is not wired (e.g. isolated unit tests),
/// - the request is anonymous, uses a server API key (no user), or is a
///   WebSocket upgrade / `HEAD` / `204` / `304` / `101` response.
///
/// # Errors
///
/// Never returns `Err`; the signature carries [`ApiError`] only so it composes
/// with the router's other layers.
pub async fn traffic_accounting_layer(
    State(state): State<AppState>,
    request: Request,
    next: Next,
) -> Result<Response, ApiError> {
    let Some(recorder) = state.playback_stats.as_ref().map(Arc::clone) else {
        return Ok(next.run(request).await);
    };
    if request.method() == Method::HEAD || request.headers().contains_key(header::UPGRADE) {
        return Ok(next.run(request).await);
    }

    let auth = request
        .extensions()
        .get::<AuthorizationInfo>()
        .filter(|info| info.is_authenticated && !info.is_api_key && !info.user_id().is_nil());

    let Some(auth) = auth else {
        return Ok(next.run(request).await);
    };
    let user_id = auth.user_id();
    let profile = auth.client_profile();

    let is_media = is_media_traffic_path(request.uri().path());
    let response = next.run(request).await;
    let status = response.status();
    if status == StatusCode::SWITCHING_PROTOCOLS
        || status == StatusCode::NO_CONTENT
        || status == StatusCode::NOT_MODIFIED
    {
        return Ok(response);
    }

    let (parts, body) = response.into_parts();
    let accountant = TrafficAccountant {
        profile,
        recorder,
        user_id,
        is_media,
        unflushed_bytes: 0,
        request_counted: false,
    };
    Ok(Response::from_parts(
        parts,
        wrap_counting_body(body, accountant),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_media_and_metadata_paths() {
        assert!(is_media_traffic_path("/Videos/abc/stream"));
        assert!(is_media_traffic_path("/videos/abc/stream.mp4"));
        assert!(is_media_traffic_path("/Audio/abc/universal"));
        assert!(is_media_traffic_path("/Items/abc/Download"));
        assert!(is_media_traffic_path("/Items/abc/File"));
        assert!(is_media_traffic_path("/LiveStreams/123/stream.ts"));
        assert!(!is_media_traffic_path("/Items/abc/Images/Primary"));
        assert!(!is_media_traffic_path("/Users/abc/Items"));
        assert!(!is_media_traffic_path("/Sessions/Playing/Progress"));
    }
}
