//! Per-account concurrent video playback stream limiter.
//!
//! Enforces the administrator-configured maximum number of simultaneous video
//! playback streams per non-admin account while allowing multiple devices to
//! stay signed in and browse the library.
//!
//! Key invariants:
//! - Administrators and server API keys are always exempt.
//! - Concurrent HTTP `Range` requests, seeks, HLS segments, and same-device
//!   episode transitions share the device's single stream slot so normal
//!   playback is never falsely rejected.
//! - If the same `device_id` concurrently transfers two different items at the
//!   same time (`in_flight > 0` for another item), the second item claims a
//!   distinct slot and is subject to the limit.
//! - Active HTTP responses hold a RAII [`StreamLease`] attached to the response
//!   body so a live stream stays counted for its full transfer duration, then
//!   retains a short idle grace window (`45s`) for range/HLS gaps unless
//!   explicitly released by `POST /Sessions/Playing/Stopped`.

use std::collections::HashMap;
use std::net::IpAddr;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};
use std::time::{Duration, Instant};

use axum::body::{Body, BodyDataStream, Bytes};
use axum::http::{Extensions, HeaderMap, Method};
use axum::response::Response;
use ferrofin_traits::options::AuthorizationInfo;
use uuid::Uuid;

use crate::error::ApiError;
use crate::state::AppState;

/// Default idle grace window after an HTTP stream response finishes before a
/// quiet slot expires automatically (covers HLS segment gaps and pauses).
pub const DEFAULT_STREAM_IDLE_TTL: Duration = Duration::from_secs(45);

#[derive(Debug)]
struct StreamSlot {
    item_id: Uuid,
    last_seen: Instant,
    in_flight_items: HashMap<Uuid, usize>,
    released: bool,
}

impl StreamSlot {
    fn in_flight_total(&self) -> usize {
        self.in_flight_items.values().sum()
    }

    fn has_other_in_flight(&self, item_id: Uuid) -> bool {
        self.in_flight_items
            .iter()
            .any(|(&id, &count)| id != item_id && count > 0)
    }

    fn is_expired(&self, now: Instant, idle_ttl: Duration) -> bool {
        if self.in_flight_total() > 0 {
            return false;
        }
        self.released || now.saturating_duration_since(self.last_seen) >= idle_ttl
    }
}

/// Thread-safe tracker enforcing per-user concurrent video playback limits.
#[derive(Debug)]
pub struct StreamLimiter {
    idle_ttl: Duration,
    users: Mutex<HashMap<Uuid, HashMap<String, StreamSlot>>>,
}

impl Default for StreamLimiter {
    fn default() -> Self {
        Self::new()
    }
}

/// RAII lease holding an in-flight stream count until the HTTP body finishes
/// or the client disconnects.
#[derive(Debug)]
pub struct StreamLease {
    limiter: Arc<StreamLimiter>,
    user_id: Uuid,
    slot_key: String,
    item_id: Uuid,
}

impl Drop for StreamLease {
    fn drop(&mut self) {
        self.limiter
            .release_in_flight(self.user_id, &self.slot_key, self.item_id);
    }
}

struct GuardedBodyStream {
    inner: BodyDataStream,
    _lease: StreamLease,
    done: bool,
}

impl futures_core::Stream for GuardedBodyStream {
    type Item = Result<Bytes, axum::Error>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        if self.done {
            return Poll::Ready(None);
        }
        match Pin::new(&mut self.inner).poll_next(cx) {
            Poll::Ready(Some(Ok(bytes))) => Poll::Ready(Some(Ok(bytes))),
            Poll::Ready(Some(Err(err))) => {
                self.done = true;
                Poll::Ready(Some(Err(err)))
            }
            Poll::Ready(None) => {
                self.done = true;
                Poll::Ready(None)
            }
            Poll::Pending => Poll::Pending,
        }
    }
}

/// Attaches a [`StreamLease`] to an HTTP response body so the stream stays
/// counted as in-flight until transmission finishes or the client disconnects.
#[must_use]
pub fn attach_stream_lease(response: Response, lease: Option<StreamLease>) -> Response {
    let Some(lease) = lease else {
        return response;
    };
    let (parts, body) = response.into_parts();
    let wrapped = Body::from_stream(GuardedBodyStream {
        inner: body.into_data_stream(),
        _lease: lease,
        done: false,
    });
    Response::from_parts(parts, wrapped)
}

/// Resolves the effective concurrent stream limit for `auth` (`0` = unlimited).
#[must_use]
pub(crate) fn effective_limit(state: &AppState, auth: &AuthorizationInfo) -> u32 {
    let Some(user_id) = StreamLimiter::enforced_user(auth) else {
        return 0;
    };
    state
        .web_access
        .as_ref()
        .map_or(0, |policy| policy.effective_max_streams(user_id))
}

/// Enforces the per-account concurrent playback limit for a video stream or HLS
/// request. `HEAD` probes verify capacity without holding an in-flight lease.
///
/// # Errors
/// Returns `403 Forbidden` when the account has reached its concurrent playback
/// limit.
pub(crate) fn acquire_video_stream(
    state: &AppState,
    auth: &AuthorizationInfo,
    method: &Method,
    extensions: &Extensions,
    headers: &HeaderMap,
    item_id: Uuid,
) -> Result<Option<StreamLease>, ApiError> {
    let limit = effective_limit(state, auth);
    if limit == 0 {
        return Ok(None);
    }
    let remote_ip = Some(state.client_address_of(extensions, headers));
    if *method == Method::HEAD {
        state
            .stream_limiter
            .check_stream_head(auth, remote_ip, item_id, limit)?;
        return Ok(None);
    }
    state
        .stream_limiter
        .acquire_stream(auth, remote_ip, item_id, limit)
}

/// Enforces and refreshes a playback slot from `/Sessions/Playing` or active
/// (non-paused) `/Sessions/Playing/Progress` reports. Pure audio items are
/// skipped so music listening is unaffected by video stream limits.
///
/// # Errors
/// Returns `403 Forbidden` when the account has reached its concurrent playback
/// limit.
pub(crate) async fn touch_video_playback(
    state: &AppState,
    auth: &AuthorizationInfo,
    item_id: Uuid,
) -> Result<(), ApiError> {
    let limit = effective_limit(state, auth);
    if limit == 0 {
        return Ok(());
    }
    if !item_id.is_nil()
        && let Ok(Some(item)) = state.library.get_item_by_id(item_id).await
    {
        let short = item.type_.rsplit('.').next().unwrap_or(&item.type_);
        if matches!(short, "Audio" | "AudioBook") {
            return Ok(());
        }
    }
    state
        .stream_limiter
        .touch_playing(auth, None, item_id, limit)
}

/// Immediately frees the caller device's playback slot on stop.
pub(crate) fn release_playback_device(state: &AppState, auth: &AuthorizationInfo, item_id: Uuid) {
    state.stream_limiter.release_device(auth, item_id);
}

fn base_slot_key(device_id: Option<&str>, remote_ip: Option<IpAddr>, item_id: Uuid) -> String {
    if let Some(dev) = device_id.map(str::trim).filter(|s| !s.is_empty()) {
        return format!("dev:{dev}");
    }
    if let Some(ip) = remote_ip {
        return format!("ip:{ip}:{item_id}");
    }
    format!("anon:{item_id}")
}

fn limit_exceeded_error(limit: u32) -> ApiError {
    ApiError::Forbidden(format!(
        "同时播放路数已达上限（最多 {limit} 路），请先停止其他设备上的播放后再试"
    ))
}

impl StreamLimiter {
    /// Creates a limiter with the default `45s` idle grace window.
    #[must_use]
    pub fn new() -> Self {
        Self::with_idle_ttl(DEFAULT_STREAM_IDLE_TTL)
    }

    /// Creates a limiter with a custom idle grace window (used by unit tests).
    #[must_use]
    pub fn with_idle_ttl(idle_ttl: Duration) -> Self {
        Self {
            idle_ttl,
            users: Mutex::new(HashMap::new()),
        }
    }

    /// Returns `None` when the caller is exempt (API key, administrator, or
    /// unauthenticated/zero user id); otherwise returns the target `user_id`.
    fn enforced_user(auth: &AuthorizationInfo) -> Option<Uuid> {
        let is_admin = auth
            .user_policy
            .as_deref()
            .is_some_and(|policy| policy.is_administrator);
        if auth.is_api_key || is_admin || !auth.is_authenticated {
            return None;
        }
        let user_id = auth.user_id();
        (!user_id.is_nil()).then_some(user_id)
    }

    /// Acquires a stream lease for an active video stream/HLS request.
    ///
    /// Returns `Ok(None)` when the caller is exempt or `limit == 0`.
    ///
    /// # Errors
    /// Returns `403 Forbidden` when the account already occupies `limit` active
    /// playback slots on other devices or concurrent items.
    pub fn acquire_stream(
        self: &Arc<Self>,
        auth: &AuthorizationInfo,
        remote_ip: Option<IpAddr>,
        item_id: Uuid,
        limit: u32,
    ) -> Result<Option<StreamLease>, ApiError> {
        let Some(user_id) = Self::enforced_user(auth) else {
            return Ok(None);
        };
        if limit == 0 {
            return Ok(None);
        }
        let now = Instant::now();
        let base_key = base_slot_key(auth.device_id.as_deref(), remote_ip, item_id);
        let mut users = self.users.lock().expect("stream limiter lock");
        let slots = users.entry(user_id).or_default();
        slots.retain(|_, slot| !slot.is_expired(now, self.idle_ttl));

        let slot_key = resolve_slot_key(slots, &base_key, item_id, limit)?;
        let entry = slots.entry(slot_key.clone()).or_insert_with(|| StreamSlot {
            item_id,
            last_seen: now,
            in_flight_items: HashMap::new(),
            released: false,
        });
        entry.item_id = item_id;
        entry.last_seen = now;
        entry.released = false;
        *entry.in_flight_items.entry(item_id).or_insert(0) += 1;

        Ok(Some(StreamLease {
            limiter: Arc::clone(self),
            user_id,
            slot_key,
            item_id,
        }))
    }

    /// Checks whether a `HEAD` probe would exceed the concurrent playback cap
    /// without reserving an in-flight lease.
    ///
    /// # Errors
    /// Returns `403 Forbidden` when the account already occupies `limit` active
    /// playback slots on other devices or concurrent items.
    pub fn check_stream_head(
        &self,
        auth: &AuthorizationInfo,
        remote_ip: Option<IpAddr>,
        item_id: Uuid,
        limit: u32,
    ) -> Result<(), ApiError> {
        let Some(user_id) = Self::enforced_user(auth) else {
            return Ok(());
        };
        if limit == 0 {
            return Ok(());
        }
        let now = Instant::now();
        let base_key = base_slot_key(auth.device_id.as_deref(), remote_ip, item_id);
        let mut users = self.users.lock().expect("stream limiter lock");
        let Some(slots) = users.get_mut(&user_id) else {
            return Ok(());
        };
        slots.retain(|_, slot| !slot.is_expired(now, self.idle_ttl));
        let _ = resolve_slot_key(slots, &base_key, item_id, limit)?;
        Ok(())
    }

    /// Records and validates a playback start or active (non-paused) progress
    /// report for `auth`.
    ///
    /// # Errors
    /// Returns `403 Forbidden` when starting playback on a new device exceeds
    /// the account's concurrent stream limit.
    pub fn touch_playing(
        &self,
        auth: &AuthorizationInfo,
        remote_ip: Option<IpAddr>,
        item_id: Uuid,
        limit: u32,
    ) -> Result<(), ApiError> {
        let Some(user_id) = Self::enforced_user(auth) else {
            return Ok(());
        };
        if limit == 0 {
            return Ok(());
        }
        let now = Instant::now();
        let base_key = base_slot_key(auth.device_id.as_deref(), remote_ip, item_id);
        let mut users = self.users.lock().expect("stream limiter lock");
        let slots = users.entry(user_id).or_default();
        slots.retain(|_, slot| !slot.is_expired(now, self.idle_ttl));

        let slot_key = resolve_slot_key(slots, &base_key, item_id, limit)?;
        let entry = slots.entry(slot_key).or_insert_with(|| StreamSlot {
            item_id,
            last_seen: now,
            in_flight_items: HashMap::new(),
            released: false,
        });
        entry.item_id = item_id;
        entry.last_seen = now;
        entry.released = false;
        Ok(())
    }

    /// Immediately releases any playback slots held by the caller's device
    /// (called on `POST /Sessions/Playing/Stopped`).
    pub fn release_device(&self, auth: &AuthorizationInfo, item_id: Uuid) {
        let user_id = auth.user_id();
        if user_id.is_nil() {
            return;
        }
        let mut users = self.users.lock().expect("stream limiter lock");
        let Some(slots) = users.get_mut(&user_id) else {
            return;
        };
        let dev_prefix = auth
            .device_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|dev| format!("dev:{dev}"));

        slots.retain(|key, slot| {
            let matches_device = dev_prefix.as_deref().is_some_and(|prefix| {
                key == prefix
                    || key
                        .strip_prefix(prefix)
                        .is_some_and(|rest| rest.starts_with("#item:"))
            });
            let matches_item = !item_id.is_nil() && slot.item_id == item_id && dev_prefix.is_none();
            if !(matches_device || matches_item) {
                return true;
            }
            if slot.in_flight_total() > 0 {
                slot.released = true;
                true
            } else {
                false
            }
        });
        if slots.is_empty() {
            users.remove(&user_id);
        }
    }

    fn release_in_flight(&self, user_id: Uuid, slot_key: &str, item_id: Uuid) {
        let now = Instant::now();
        let mut users = self.users.lock().expect("stream limiter lock");
        let Some(slots) = users.get_mut(&user_id) else {
            return;
        };
        if let Some(slot) = slots.get_mut(slot_key) {
            if let Some(count) = slot.in_flight_items.get_mut(&item_id) {
                if *count <= 1 {
                    slot.in_flight_items.remove(&item_id);
                } else {
                    *count -= 1;
                }
            }
            slot.last_seen = now;
            if slot.released && slot.in_flight_total() == 0 {
                slots.remove(slot_key);
            }
        }
        if slots.is_empty() {
            users.remove(&user_id);
        }
    }
}

fn resolve_slot_key(
    slots: &HashMap<String, StreamSlot>,
    base_key: &str,
    item_id: Uuid,
    limit: u32,
) -> Result<String, ApiError> {
    if let Some(existing) = slots.get(base_key) {
        if !existing.has_other_in_flight(item_id) {
            return Ok(base_key.to_owned());
        }
        // Same device_id is actively transferring a different item in-flight:
        // isolate the second item so a spoofed/shared device_id cannot bypass
        // the concurrent stream cap.
        let split_key = format!("{base_key}#item:{item_id}");
        if slots.contains_key(&split_key) {
            return Ok(split_key);
        }
        let active = slots.values().filter(|s| !s.released).count();
        if active >= limit as usize {
            tracing::warn!(
                limit,
                active,
                slot = %split_key,
                "concurrent playback stream limit exceeded (multi-item on same device)"
            );
            return Err(limit_exceeded_error(limit));
        }
        return Ok(split_key);
    }

    let active = slots.values().filter(|s| !s.released).count();
    if active >= limit as usize {
        tracing::warn!(
            limit,
            active,
            slot = %base_key,
            "concurrent playback stream limit exceeded"
        );
        return Err(limit_exceeded_error(limit));
    }
    Ok(base_key.to_owned())
}

#[cfg(test)]
mod tests {
    use std::net::{IpAddr, Ipv4Addr};

    use ferrofin_model::users::UserPolicy;

    use super::*;

    fn user_auth(user_id: Uuid, device_id: Option<&str>, is_admin: bool) -> AuthorizationInfo {
        AuthorizationInfo {
            is_authenticated: true,
            is_api_key: false,
            device_id: device_id.map(ToOwned::to_owned),
            user_policy: Some(Arc::new(UserPolicy {
                is_administrator: is_admin,
                ..UserPolicy::default()
            })),
            user: Some(Arc::new(ferrofin_db::entities::users::UserEntity {
                id: user_id.hyphenated().to_string(),
                username: "alice".to_owned(),
                ..Default::default()
            })),
            ..AuthorizationInfo::default()
        }
    }

    #[test]
    fn enforces_per_user_cap_and_allows_same_device_parallel_ranges() {
        let limiter = Arc::new(StreamLimiter::new());
        let uid = Uuid::new_v4();
        let item_a = Uuid::new_v4();
        let item_b = Uuid::new_v4();
        let dev1 = user_auth(uid, Some("phone-1"), false);
        let dev2 = user_auth(uid, Some("tv-2"), false);

        // Device 1 opens two concurrent Range requests for the same movie: allowed.
        let lease1 = limiter.acquire_stream(&dev1, None, item_a, 1).unwrap();
        let lease1_range = limiter.acquire_stream(&dev1, None, item_a, 1).unwrap();
        assert!(lease1.is_some());
        assert!(lease1_range.is_some());

        // Device 2 tries to start playing while device 1 is active: blocked.
        let err = limiter.acquire_stream(&dev2, None, item_b, 1).unwrap_err();
        assert!(matches!(err, ApiError::Forbidden(_)));

        // Same device_id spoofing a second concurrent item while item_a is in-flight: blocked.
        let err_spoof = limiter.acquire_stream(&dev1, None, item_b, 1).unwrap_err();
        assert!(matches!(err_spoof, ApiError::Forbidden(_)));

        // Once device 1 finishes its in-flight requests and switches to next episode: allowed.
        drop(lease1);
        drop(lease1_range);
        let next_ep = limiter.acquire_stream(&dev1, None, item_b, 1).unwrap();
        assert!(next_ep.is_some());
        drop(next_ep);

        // Device 2 is still blocked during idle grace TTL until device 1 stops.
        assert!(limiter.acquire_stream(&dev2, None, item_b, 1).is_err());

        // Explicit playback stop releases device 1 immediately; device 2 is admitted at once.
        limiter.release_device(&dev1, item_b);
        let lease2 = limiter.acquire_stream(&dev2, None, item_b, 1).unwrap();
        assert!(lease2.is_some());
    }

    #[test]
    fn exempts_administrators_and_zero_limit_and_honors_multi_stream_cap() {
        let limiter = Arc::new(StreamLimiter::new());
        let uid = Uuid::new_v4();
        let item = Uuid::new_v4();
        let admin_dev1 = user_auth(uid, Some("d1"), true);
        let admin_dev2 = user_auth(uid, Some("d2"), true);
        assert!(
            limiter
                .acquire_stream(&admin_dev1, None, item, 1)
                .unwrap()
                .is_none()
        );
        assert!(
            limiter
                .acquire_stream(&admin_dev2, None, item, 1)
                .unwrap()
                .is_none()
        );

        let u1 = user_auth(uid, Some("d1"), false);
        let u2 = user_auth(uid, Some("d2"), false);
        let u3 = user_auth(uid, Some("d3"), false);
        let _l1 = limiter.acquire_stream(&u1, None, item, 2).unwrap();
        let _l2 = limiter.acquire_stream(&u2, None, item, 2).unwrap();
        assert!(limiter.acquire_stream(&u3, None, item, 2).is_err());
        assert!(
            limiter
                .acquire_stream(&u3, None, item, 0)
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn expires_idle_slots_after_ttl_and_handles_missing_device_id() {
        let limiter = Arc::new(StreamLimiter::with_idle_ttl(Duration::from_millis(20)));
        let uid = Uuid::new_v4();
        let item_a = Uuid::new_v4();
        let item_b = Uuid::new_v4();
        let ip1 = Some(IpAddr::V4(Ipv4Addr::new(10, 0, 0, 1)));
        let ip2 = Some(IpAddr::V4(Ipv4Addr::new(10, 0, 0, 2)));
        let anon = user_auth(uid, None, false);

        let lease = limiter.acquire_stream(&anon, ip1, item_a, 1).unwrap();
        assert!(limiter.acquire_stream(&anon, ip2, item_a, 1).is_err());
        assert!(limiter.acquire_stream(&anon, ip1, item_b, 1).is_err());
        drop(lease);

        std::thread::sleep(Duration::from_millis(30));
        let lease2 = limiter.acquire_stream(&anon, ip2, item_b, 1).unwrap();
        assert!(lease2.is_some());
    }
}
