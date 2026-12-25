//! In-memory per-minute rate counter and single-action request burst tracer.
//!
//! Keeps bounded, lock-brief state (< 256 KB) to answer:
//! - What is the peak requests-per-minute (RPM) per client app?
//! - When a user logged in, opened a library, or played a specific movie,
//!   exactly which endpoints were called and how many times?

use std::collections::{HashMap, VecDeque};
use std::sync::Mutex;

use chrono::{DateTime, TimeDelta, Utc};
use ferrofin_model::client_access::ClientPlatform;
use ferrofin_model::playback_stats::{ActionTraceKind, RequestCategory, TraceEndpointCountDto};
use ferrofin_traits::playback_stats::RequestSample;
use uuid::Uuid;

/// Maximum number of recent action bursts kept in memory.
const MAX_RECENT_TRACES: usize = 200;

/// Maximum distinct endpoint buckets tracked inside a single action burst.
const MAX_ENDPOINTS_PER_TRACE: usize = 32;

/// Window length for grouping post-login bootstrap requests.
const LOGIN_WINDOW_SECS: i64 = 15;

/// Window length for grouping requests triggered by opening a library.
const LIBRARY_WINDOW_SECS: i64 = 10;

/// Idle timeout for an active movie playback burst.
const PLAYBACK_IDLE_SECS: i64 = 300;

/// Window for attributing an anonymous image fetch to an immediately preceding burst.
const ANON_IMAGE_ATTACH_SECS: i64 = 5;

/// Raw captured action burst before resolving usernames and item titles from SQLite.
#[derive(Debug, Clone)]
pub(crate) struct RawActionTrace {
    pub kind: ActionTraceKind,
    pub user_id: Option<Uuid>,
    pub user_name: Option<String>,
    pub client_app: String,
    pub platform: ClientPlatform,
    pub device: String,
    pub target_id: Option<Uuid>,
    pub started_at: DateTime<Utc>,
    pub last_at: DateTime<Utc>,
    pub total_requests: i64,
    pub error_requests: i64,
    pub bytes_sent: i64,
    pub endpoints: Vec<TraceEndpointCountDto>,
}

struct ActiveTrace {
    kind: ActionTraceKind,
    user_key: String,
    user_id: Option<Uuid>,
    user_name: Option<String>,
    client_app: String,
    client_app_lower: String,
    platform: ClientPlatform,
    device: String,
    device_key: String,
    target_id: Option<Uuid>,
    started_at: DateTime<Utc>,
    last_at: DateTime<Utc>,
    total_requests: i64,
    error_requests: i64,
    bytes_sent: i64,
    stopped: bool,
    endpoints: HashMap<(RequestCategory, String), (i64, i64)>,
}

impl ActiveTrace {
    fn new(
        kind: ActionTraceKind,
        sample: &RequestSample,
        user_key: String,
        device_key: String,
    ) -> Self {
        let mut trace = Self {
            kind,
            user_key,
            user_id: sample.user_id,
            user_name: sample.user_name.clone(),
            client_app: sample.profile.app.clone(),
            client_app_lower: sample.profile.app.to_ascii_lowercase(),
            platform: sample.profile.platform,
            device: sample.profile.device.clone(),
            device_key,
            target_id: sample.target_item_id,
            started_at: sample.at,
            last_at: sample.at,
            total_requests: 0,
            error_requests: 0,
            bytes_sent: 0,
            stopped: false,
            endpoints: HashMap::new(),
        };
        trace.record(sample);
        trace
    }

    fn matches_actor(&self, user_key: &str, app_lower: &str, device_key: &str) -> bool {
        self.user_key == user_key
            && self.client_app_lower == app_lower
            && self.device_key == device_key
    }

    fn record(&mut self, sample: &RequestSample) {
        self.total_requests = self.total_requests.saturating_add(1);
        let is_err = i64::from(sample.status_code >= 400);
        self.error_requests = self.error_requests.saturating_add(is_err);
        if sample.at > self.last_at {
            self.last_at = sample.at;
        }
        if self.user_name.is_none() && sample.user_name.is_some() {
            self.user_name.clone_from(&sample.user_name);
        }
        if self.target_id.is_none() && sample.target_item_id.is_some() {
            self.target_id = sample.target_item_id;
        }
        let key = (sample.category, sample.endpoint.clone());
        if let Some(entry) = self.endpoints.get_mut(&key) {
            entry.0 = entry.0.saturating_add(1);
            entry.1 = entry.1.saturating_add(is_err);
        } else if self.endpoints.len() < MAX_ENDPOINTS_PER_TRACE {
            self.endpoints.insert(key, (1, is_err));
        }
    }

    fn to_raw(&self) -> RawActionTrace {
        let mut endpoints: Vec<TraceEndpointCountDto> = self
            .endpoints
            .iter()
            .map(
                |((category, endpoint), (count, errors))| TraceEndpointCountDto {
                    category: *category,
                    endpoint: endpoint.clone(),
                    count: *count,
                    errors: *errors,
                },
            )
            .collect();
        endpoints.sort_by(|a, b| {
            b.count
                .cmp(&a.count)
                .then_with(|| b.errors.cmp(&a.errors))
                .then_with(|| a.endpoint.cmp(&b.endpoint))
        });
        RawActionTrace {
            kind: self.kind,
            user_id: self.user_id,
            user_name: self.user_name.clone(),
            client_app: self.client_app.clone(),
            platform: self.platform,
            device: self.device.clone(),
            target_id: self.target_id,
            started_at: self.started_at,
            last_at: self.last_at,
            total_requests: self.total_requests,
            error_requests: self.error_requests,
            bytes_sent: self.bytes_sent,
            endpoints,
        }
    }
}

#[derive(Default)]
struct TrackerState {
    minute_counts: HashMap<(i64, ClientPlatform, String), i64>,
    last_pruned_minute: i64,
    traces: VecDeque<ActiveTrace>,
}

/// Thread-safe, bounded in-memory request rate and action burst tracker.
#[derive(Default)]
pub(crate) struct RequestTracker {
    state: Mutex<TrackerState>,
}

impl RequestTracker {
    /// Records one request observation, returning the current minute's RPM
    /// for `(sample.profile.platform, sample.profile.app)`.
    pub(crate) fn observe(&self, sample: &RequestSample) -> i64 {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let minute = sample.at.timestamp().div_euclid(60);
        if minute > state.last_pruned_minute {
            state.minute_counts.retain(|(m, _, _), _| *m >= minute - 1);
            state.last_pruned_minute = minute;
        }
        let app_lower = sample.profile.app.to_ascii_lowercase();
        let rpm = {
            let count = state
                .minute_counts
                .entry((minute, sample.profile.platform, app_lower.clone()))
                .or_insert(0);
            *count = count.saturating_add(1);
            *count
        };

        record_into_traces(&mut state.traces, sample, &app_lower);
        rpm
    }

    /// Credits streamed outbound bytes to the most recent matching active burst.
    pub(crate) fn add_bytes(
        &self,
        user_id: Uuid,
        client_app: &str,
        category: RequestCategory,
        at: DateTime<Utc>,
        bytes: i64,
    ) {
        if bytes <= 0 || user_id.is_nil() {
            return;
        }
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let app_lower = client_app.to_ascii_lowercase();
        let cutoff = at - TimeDelta::seconds(PLAYBACK_IDLE_SECS);
        let preferred_kind = match category {
            RequestCategory::Playback => Some(ActionTraceKind::Playback),
            RequestCategory::Library => Some(ActionTraceKind::Library),
            RequestCategory::Login => Some(ActionTraceKind::Login),
            _ => None,
        };
        if let Some(trace) = state.traces.iter_mut().rev().find(|t| {
            t.user_id == Some(user_id)
                && t.client_app_lower == app_lower
                && t.last_at >= cutoff
                && preferred_kind.is_none_or(|k| t.kind == k)
        }) {
            trace.bytes_sent = trace.bytes_sent.saturating_add(bytes);
        }
    }

    /// Returns a snapshot of recent action bursts matching the optional filters,
    /// ordered newest-first.
    pub(crate) fn snapshot(
        &self,
        client_app: Option<&str>,
        user_id: Option<Uuid>,
        kind: Option<ActionTraceKind>,
        limit: usize,
    ) -> Vec<RawActionTrace> {
        let state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let app_filter = client_app.map(str::to_ascii_lowercase);
        state
            .traces
            .iter()
            .rev()
            .filter(|t| {
                app_filter
                    .as_ref()
                    .is_none_or(|app| t.client_app_lower == *app)
                    && user_id.is_none_or(|uid| t.user_id == Some(uid))
                    && kind.is_none_or(|k| t.kind == k)
            })
            .take(limit)
            .map(ActiveTrace::to_raw)
            .collect()
    }
}

fn is_login_trigger(endpoint: &str, status_code: u16) -> bool {
    status_code < 400
        && matches!(
            endpoint,
            "POST /Users/AuthenticateByName" | "POST /Users/AuthenticateWithQuickConnect"
        )
}

fn is_playback_starter(endpoint: &str) -> bool {
    matches!(
        endpoint,
        "POST /Items/{id}/PlaybackInfo"
            | "GET /Items/{id}/PlaybackInfo"
            | "GET /Videos/{id}/stream"
            | "GET /Videos/{id}/hls.m3u8"
            | "GET /Audio/{id}/stream"
            | "GET /Items/{id}/Download"
            | "POST /Sessions/Playing"
            | "POST /PlayingItems/{id}"
    )
}

fn is_library_trigger(endpoint: &str) -> bool {
    matches!(
        endpoint,
        "GET /Users/{id}/Views"
            | "GET /Items (Library)"
            | "GET /Items/Latest"
            | "GET /Shows/{id}/Seasons"
            | "GET /Shows/{id}/Episodes"
    )
}

fn push_trace(traces: &mut VecDeque<ActiveTrace>, trace: ActiveTrace) {
    if traces.len() >= MAX_RECENT_TRACES {
        traces.pop_front();
    }
    traces.push_back(trace);
}

#[allow(clippy::too_many_lines)]
fn record_into_traces(traces: &mut VecDeque<ActiveTrace>, sample: &RequestSample, app_lower: &str) {
    let user_key = sample.user_id.map_or_else(String::new, |id| id.to_string());
    let device_key = sample
        .device_id
        .as_deref()
        .filter(|s| !s.is_empty())
        .unwrap_or(&sample.profile.device)
        .to_ascii_lowercase();

    // Anonymous browser/client image fetches right after a library/login/playback burst
    // are attached to the most recent matching client burst within 5 seconds.
    if sample.user_id.is_none() {
        if sample.category == RequestCategory::Images {
            let cutoff = sample.at - TimeDelta::seconds(ANON_IMAGE_ATTACH_SECS);
            if let Some(trace) = traces.iter_mut().rev().find(|t| {
                t.client_app_lower == app_lower
                    && t.last_at >= cutoff
                    && (t.kind != ActionTraceKind::Playback
                        || sample.target_item_id.is_none()
                        || t.target_id == sample.target_item_id)
            }) {
                trace.record(sample);
            }
        }
        return;
    }

    // 1. Fresh authentication starts a Login burst.
    if is_login_trigger(&sample.endpoint, sample.status_code) {
        push_trace(
            traces,
            ActiveTrace::new(ActionTraceKind::Login, sample, user_key, device_key),
        );
        return;
    }

    // 2. Playback requests attach to an active Playback trace or open a new one.
    if sample.category == RequestCategory::Playback {
        let idle_cutoff = sample.at - TimeDelta::seconds(PLAYBACK_IDLE_SECS);
        let is_stop = sample.endpoint == "POST /Sessions/Playing/Stopped";
        if let Some(trace) = traces.iter_mut().rev().find(|t| {
            t.kind == ActionTraceKind::Playback
                && !t.stopped
                && t.matches_actor(&user_key, app_lower, &device_key)
                && t.last_at >= idle_cutoff
                && match (t.target_id, sample.target_item_id) {
                    (Some(a), Some(b)) => a == b,
                    _ => true,
                }
        }) {
            trace.record(sample);
            if is_stop {
                trace.stopped = true;
            }
            return;
        }
        if is_playback_starter(&sample.endpoint) {
            push_trace(
                traces,
                ActiveTrace::new(ActionTraceKind::Playback, sample, user_key, device_key),
            );
        }
        return;
    }

    // 3. Requests within 15s of a Login belong to that Login bootstrap burst.
    let login_cutoff = sample.at - TimeDelta::seconds(LOGIN_WINDOW_SECS);
    if let Some(trace) = traces.iter_mut().rev().find(|t| {
        t.kind == ActionTraceKind::Login
            && t.matches_actor(&user_key, app_lower, &device_key)
            && t.started_at >= login_cutoff
    }) {
        trace.record(sample);
        return;
    }

    // 4. Item detail or artwork for an item currently being played attaches to Playback.
    if let Some(item_id) = sample.target_item_id
        && matches!(
            sample.category,
            RequestCategory::ItemDetail | RequestCategory::Images
        )
    {
        let pb_cutoff = sample.at - TimeDelta::seconds(LOGIN_WINDOW_SECS);
        if let Some(trace) = traces.iter_mut().rev().find(|t| {
            t.kind == ActionTraceKind::Playback
                && !t.stopped
                && t.matches_actor(&user_key, app_lower, &device_key)
                && t.target_id == Some(item_id)
                && t.started_at >= pb_cutoff
        }) {
            trace.record(sample);
            return;
        }
    }

    // 5. Active Library open burst within 10s absorbs follow-up list/filter/image requests.
    let lib_cutoff = sample.at - TimeDelta::seconds(LIBRARY_WINDOW_SECS);
    if matches!(
        sample.category,
        RequestCategory::Library | RequestCategory::Images | RequestCategory::ItemDetail
    ) && let Some(trace) = traces.iter_mut().rev().find(|t| {
        t.kind == ActionTraceKind::Library
            && t.matches_actor(&user_key, app_lower, &device_key)
            && t.started_at >= lib_cutoff
    }) {
        trace.record(sample);
        return;
    }

    // 6. Opening a library starts a new Library burst.
    if is_library_trigger(&sample.endpoint) {
        push_trace(
            traces,
            ActiveTrace::new(ActionTraceKind::Library, sample, user_key, device_key),
        );
    }
}

#[cfg(test)]
mod tests {
    use ferrofin_traits::client_access::classify_client;

    use super::*;

    fn sample(
        user_id: Option<Uuid>,
        app: &str,
        category: RequestCategory,
        endpoint: &str,
        target: Option<Uuid>,
        at: DateTime<Utc>,
    ) -> RequestSample {
        RequestSample {
            profile: classify_client(app, "iPhone", ""),
            user_id,
            user_name: None,
            device_id: Some("dev-1".to_owned()),
            category,
            endpoint: endpoint.to_owned(),
            target_item_id: target,
            status_code: 200,
            at,
        }
    }

    #[test]
    fn groups_login_library_and_playback_bursts_and_tracks_rpm() {
        let tracker = RequestTracker::default();
        let uid = Uuid::from_u128(1);
        let lib_id = Uuid::from_u128(2);
        let movie_id = Uuid::from_u128(3);
        let t0 = Utc::now();

        // Login burst (3 requests in 2 seconds).
        assert_eq!(
            tracker.observe(&sample(
                Some(uid),
                "Infuse",
                RequestCategory::Login,
                "POST /Users/AuthenticateByName",
                None,
                t0,
            )),
            1
        );
        assert_eq!(
            tracker.observe(&sample(
                Some(uid),
                "Infuse",
                RequestCategory::Library,
                "GET /Users/{id}/Views",
                None,
                t0 + TimeDelta::seconds(1),
            )),
            2
        );
        tracker.observe(&sample(
            Some(uid),
            "Infuse",
            RequestCategory::Images,
            "GET /Items/{id}/Images/Primary",
            Some(lib_id),
            t0 + TimeDelta::seconds(2),
        ));

        // 20 seconds later: open library (2 requests).
        let t1 = t0 + TimeDelta::seconds(20);
        tracker.observe(&sample(
            Some(uid),
            "Infuse",
            RequestCategory::Library,
            "GET /Items (Library)",
            Some(lib_id),
            t1,
        ));
        tracker.observe(&sample(
            None,
            "Infuse",
            RequestCategory::Images,
            "GET /Items/{id}/Images/Primary",
            Some(movie_id),
            t1 + TimeDelta::seconds(1),
        ));

        // 35 seconds later: play movie (4 requests).
        let t2 = t0 + TimeDelta::seconds(35);
        tracker.observe(&sample(
            Some(uid),
            "Infuse",
            RequestCategory::Playback,
            "POST /Items/{id}/PlaybackInfo",
            Some(movie_id),
            t2,
        ));
        tracker.observe(&sample(
            Some(uid),
            "Infuse",
            RequestCategory::Playback,
            "GET /Videos/{id}/stream",
            Some(movie_id),
            t2 + TimeDelta::seconds(1),
        ));
        tracker.observe(&sample(
            Some(uid),
            "Infuse",
            RequestCategory::Playback,
            "POST /Sessions/Playing/Progress",
            Some(movie_id),
            t2 + TimeDelta::seconds(10),
        ));
        tracker.observe(&sample(
            Some(uid),
            "Infuse",
            RequestCategory::Playback,
            "POST /Sessions/Playing/Stopped",
            Some(movie_id),
            t2 + TimeDelta::seconds(20),
        ));

        let traces = tracker.snapshot(None, None, None, 20);
        assert_eq!(traces.len(), 3);
        assert_eq!(traces[0].kind, ActionTraceKind::Playback);
        assert_eq!(traces[0].target_id, Some(movie_id));
        assert_eq!(traces[0].total_requests, 4);
        assert_eq!(traces[1].kind, ActionTraceKind::Library);
        assert_eq!(traces[1].target_id, Some(lib_id));
        assert_eq!(traces[1].total_requests, 2);
        assert_eq!(traces[2].kind, ActionTraceKind::Login);
        assert_eq!(traces[2].total_requests, 3);
    }
}
