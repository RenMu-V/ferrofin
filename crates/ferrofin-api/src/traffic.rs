//! Per-user outbound traffic and request frequency accounting middleware.
//!
//! Wraps authenticated non-API-key response bodies to measure actual
//! transmitted bytes (not just `Content-Length`, so aborted range requests and
//! seeks report true egress), and records classified client HTTP requests
//! (including `204`/`304`/`HEAD`/`4xx`/`5xx` and login endpoints) to
//! [`ferrofin_traits::playback_stats::PlaybackStats`].

use std::sync::Arc;

use axum::body::{Body, BodyDataStream, Bytes};
use axum::extract::{Request, State};
use axum::http::{Method, StatusCode, header};
use axum::middleware::Next;
use axum::response::Response;
use chrono::Utc;
use ferrofin_model::playback_stats::RequestCategory;
use ferrofin_traits::client_access::{ClientProfile, classify_client};
use ferrofin_traits::options::AuthorizationInfo;
use ferrofin_traits::playback_stats::{PlaybackStats, RequestSample, TrafficSample};
use ferrofin_traits::request_stats::classify_request;
use uuid::Uuid;

use crate::error::ApiError;
use crate::state::AppState;

/// Flush streaming traffic every 4 MiB so live heavy downloads show up in the
/// admin dashboard without waiting for a long-running HTTP stream to close.
const FLUSH_THRESHOLD_BYTES: i64 = 4 * 1024 * 1024;

/// Response extension attached by successful login handlers so
/// [`traffic_accounting_layer`] attributes the login request to the newly
/// authenticated user and client profile.
#[derive(Debug, Clone)]
pub(crate) struct AuthenticatedRequestUser {
    pub user_id: Uuid,
    pub user_name: String,
    pub profile: ClientProfile,
    pub device_id: Option<String>,
}

/// Response extension attached by playstate handlers (`POST /Sessions/Playing*`)
/// so [`traffic_accounting_layer`] can associate playstate calls with the item id.
#[derive(Debug, Clone, Copy)]
pub(crate) struct RequestTargetItem(pub Uuid);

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
    profile: ClientProfile,
    recorder: Arc<dyn PlaybackStats>,
    user_id: Uuid,
    is_media: bool,
    category: Option<RequestCategory>,
    endpoint: Option<String>,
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
            category: self.category,
            endpoint: self.endpoint.clone(),
            at: Utc::now(),
        });
    }
}

impl Drop for TrafficAccountant {
    fn drop(&mut self) {
        self.flush();
    }
}

struct CountingStream {
    inner: BodyDataStream,
    accountant: TrafficAccountant,
    done: bool,
}

impl futures_core::Stream for CountingStream {
    type Item = Result<Bytes, axum::Error>;

    fn poll_next(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Option<Self::Item>> {
        if self.done {
            return std::task::Poll::Ready(None);
        }
        match std::pin::Pin::new(&mut self.inner).poll_next(cx) {
            std::task::Poll::Ready(Some(Ok(bytes))) => {
                self.accountant.add_bytes(bytes.len());
                std::task::Poll::Ready(Some(Ok(bytes)))
            }
            std::task::Poll::Ready(Some(Err(error))) => {
                self.done = true;
                std::task::Poll::Ready(Some(Err(error)))
            }
            std::task::Poll::Ready(None) => {
                self.done = true;
                self.accountant.flush();
                std::task::Poll::Ready(None)
            }
            std::task::Poll::Pending => std::task::Poll::Pending,
        }
    }
}

fn wrap_counting_body(body: Body, accountant: TrafficAccountant) -> Body {
    Body::from_stream(CountingStream {
        inner: body.into_data_stream(),
        accountant,
        done: false,
    })
}

/// Middleware mounted inside [`crate::auth::auth_context_layer`] that records
/// client HTTP request frequency and counts actual outbound response bytes per
/// authenticated user.
///
/// Pass-through when `playback_stats` is not wired, the request is a WebSocket
/// upgrade, or the caller authenticated with a server API key.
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
    if request.headers().contains_key(header::UPGRADE) {
        return Ok(next.run(request).await);
    }

    let pre_auth = request.extensions().get::<AuthorizationInfo>().cloned();
    if pre_auth.as_ref().is_some_and(|info| info.is_api_key) {
        return Ok(next.run(request).await);
    }

    let is_head = request.method() == Method::HEAD;
    let method = request.method().as_str().to_owned();
    let path = request.uri().path().to_owned();
    let query = request.uri().query().map(str::to_owned);
    let fallback_ua = request
        .headers()
        .get(header::USER_AGENT)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_owned();

    let classified = classify_request(&method, &path, query.as_deref());
    let is_media = is_media_traffic_path(&path);

    let mut response = next.run(request).await;
    let status = response.status();
    if status == StatusCode::SWITCHING_PROTOCOLS {
        return Ok(response);
    }

    let login_user = response
        .extensions_mut()
        .remove::<AuthenticatedRequestUser>();
    let target_override = response
        .extensions_mut()
        .remove::<RequestTargetItem>()
        .map(|item| item.0);

    let (user_id, user_name, profile, device_id) = if let Some(login) = login_user {
        (
            (!login.user_id.is_nil()).then_some(login.user_id),
            (!login.user_name.is_empty()).then_some(login.user_name),
            login.profile,
            login.device_id,
        )
    } else if let Some(info) = pre_auth {
        let uid = (info.is_authenticated && !info.user_id().is_nil()).then(|| info.user_id());
        let profile = info.client_profile();
        (uid, None, profile, info.device_id)
    } else {
        (None, None, classify_client("", "", &fallback_ua), None)
    };

    if let Some(ref cls) = classified
        && (user_id.is_some() || cls.is_known_client_route)
    {
        recorder.record_request(RequestSample {
            profile: profile.clone(),
            user_id,
            user_name,
            device_id,
            category: cls.category,
            endpoint: cls.endpoint.clone(),
            target_item_id: target_override.or(cls.target_item_id),
            status_code: status.as_u16(),
            at: Utc::now(),
        });
    }

    let Some(uid) = user_id else {
        return Ok(response);
    };
    if is_head || status == StatusCode::NO_CONTENT || status == StatusCode::NOT_MODIFIED {
        return Ok(response);
    }

    let (parts, body) = response.into_parts();
    let accountant = TrafficAccountant {
        profile,
        recorder,
        user_id: uid,
        is_media,
        category: classified.as_ref().map(|c| c.category),
        endpoint: classified.map(|c| c.endpoint),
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
