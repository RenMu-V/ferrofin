//! The E2 capability implementations behind the `ferrofin:plugin/host`
//! interface: host-mediated HTTP, read-only item queries, and media-segment
//! writes. Each is called synchronously from a plugin's runtime thread (a
//! plain OS thread — safe to block); async manager calls go through the
//! runtime `Handle` captured at wiring time.

use std::io::Read as _;
use std::path::Path;
use std::sync::Arc;

use serde::Deserialize;
use tracing::debug;
use uuid::Uuid;

use ferrofin_model::data::BaseItemKind;
use ferrofin_model::media_segments::{MediaSegmentDto, MediaSegmentType};
use ferrofin_providers::destination::{
    DestinationRefused, PublicOnlyResolver, environment_proxies, is_private_address,
};
use ferrofin_traits::library::LibraryManager;
use ferrofin_traits::media_segments::MediaSegmentManager;
use ferrofin_traits::options::InternalItemsQuery;
use ferrofin_util::file_helper::FileStamp;
use ferrofin_util::ticks::TICKS_PER_SECOND_F64;

use crate::bindings::types::{HttpRequest, HttpResponse, ItemQuery, ItemSummary, MediaSegment};

/// The most rows one `query-items` call may return, regardless of the
/// guest's requested limit. Documented in the WIT contract; a plugin that
/// needs more should issue narrower queries (by parent id or kind).
/// Self-protective cap, not a tuning knob.
pub const MAX_QUERY_ROWS: u32 = 1000;

/// What a host function answers once the guest call it serves has no time
/// left. The guest's epoch deadline falls at or before that moment, so the
/// guest is interrupted at its next check and the call fails as an overrun;
/// only a guest that returns without one sees this text.
pub const OUT_OF_TIME: &str = "the plugin call is out of time";

/// `cx.handle.block_on(work)`, held to the guest call's `deadline`, so a host
/// wait never outlives the call it serves (and never trips the runtime's
/// watchdog). Past the deadline `work` is
/// dropped: a permit wait is abandoned, an ffmpeg child is killed. For reads
/// only: a write cancelled half-way is worse than one that runs over, so
/// writes keep their own bound and the runtime's watchdog covers them.
///
/// # Errors
/// [`OUT_OF_TIME`] once the deadline passes.
fn block_on_until<T>(
    cx: &Collaborators,
    deadline: std::time::Instant,
    work: impl std::future::Future<Output = T>,
) -> Result<T, String> {
    if deadline <= std::time::Instant::now() {
        return Err(OUT_OF_TIME.to_owned());
    }
    // The timer is made inside the runtime: the plugin thread has no context.
    cx.handle
        .block_on(async { tokio::time::timeout_at(deadline.into(), work).await })
        .map_err(|_| OUT_OF_TIME.to_owned())
}

/// The manager handles a plugin's host functions call into. Installed once
/// by the composition root after the managers exist (plugin **loading**
/// happens earlier, so a guest calling these during its own load gets a
/// clean "not available" error, not a hang).
pub struct Collaborators {
    /// Runtime handle for blocking on the async manager traits.
    pub handle: tokio::runtime::Handle,
    /// Read-only item queries.
    pub library: Arc<dyn LibraryManager>,
    /// Media-segment persistence.
    pub media_segments: Arc<dyn MediaSegmentManager>,
    /// Enabled-flag reads for the dynamic-metadata adapter (and any future
    /// host path that must self-gate outside a task run).
    pub plugins: Arc<dyn ferrofin_traits::plugins::PluginManager>,
    /// User lookups, so a user-scoped query applies parental limits.
    pub users: Arc<dyn ferrofin_traits::library::UserManager>,
    /// Per-user item data (played/favorite/resume) for enriched summaries.
    pub user_data: Arc<dyn ferrofin_traits::library::UserDataManager>,
    /// The NextUp algorithm behind the `next-up` host function.
    pub tv: Arc<dyn ferrofin_traits::tv::TvSeriesManager>,
    /// Stream rows behind `media-info` (has-audio/has-video).
    pub media_streams: Arc<dyn ferrofin_traits::persistence::MediaStreamRepository>,
    /// The decoder behind `extract-audio`/`extract-frames`.
    pub extractor: Arc<dyn ferrofin_traits::media_analysis::MediaExtractor>,
    /// Lyric persistence behind `write-lyrics`.
    pub lyrics: Arc<dyn ferrofin_traits::stubs::LyricManager>,
    /// Subtitle persistence behind `write-subtitles`.
    pub subtitles: Arc<dyn ferrofin_traits::subtitles::SubtitleManager>,
    /// Collection creation/updates behind the plugin-owned collection fns.
    pub collections: Arc<dyn ferrofin_traits::collections::CollectionManager>,
    /// Global analysis-decode budget shared by every plugin (per-plugin
    /// concurrency is already 1 — each plugin's calls serialize on its own
    /// runtime thread).
    pub analysis: Arc<tokio::sync::Semaphore>,
}

/// A plugin's declared public-egress allowlist, parsed once at load from
/// its `declared-egress` export. DENY BY DEFAULT: an empty policy grants no
/// public destination at all.
#[derive(Debug, Clone, Default)]
pub struct EgressPolicy {
    /// The plugin declared `*` — any public host (logged loudly at load).
    pub allow_any: bool,
    /// Exact hosts (lowercased) the plugin may contact.
    pub hosts: Vec<String>,
    /// `*.suffix` wildcard entries, stored as the lowercased suffix
    /// including the leading dot (`.fanart.tv`).
    pub suffixes: Vec<String>,
    // Some(empty) denies all destinations, even with the private-IP grant.
    origins: Option<std::collections::BTreeMap<String, Vec<String>>>,
    // Revoked origins remain here only to stop a stale manual chooser URL
    // falling through to the generic server downloader. This is never egress.
    artwork_origin_history: Vec<String>,
    proxies: std::collections::BTreeMap<String, PrivateProxy>,
}

#[derive(Clone)]
struct PrivateProxy(String);

impl std::fmt::Debug for PrivateProxy {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("[private proxy]")
    }
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
#[expect(
    clippy::struct_field_names,
    reason = "Private WASM host JSON uses the documented http-prefixed field names"
)]
struct PrivateHttpData {
    #[serde(default)]
    http_origins: Vec<PrivateHttpOrigin>,
    #[serde(default)]
    http_credentials: std::collections::HashMap<String, PrivateHttpCredential>,
    #[serde(default)]
    http_origin_history: Vec<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PrivateHttpOrigin {
    origin: String,
    #[serde(default)]
    credential_ids: Vec<String>,
    #[serde(default)]
    proxy_url: Option<String>,
}

#[derive(Deserialize)]
struct PrivateHttpCredential {
    origin: String,
    token: String,
}

const MAX_PRIVATE_HTTP_TOKEN_BYTES: usize = 4096;
const MAX_HTTP_POST_JSON_BODY_BYTES: usize = 1024 * 1024;

fn canonical_http_origin(raw: &str, require_https: bool) -> Result<String, String> {
    if raw.trim() != raw || raw.len() > 512 || raw.contains(['*', '@', '\\']) {
        return Err("invalid exact HTTP origin".into());
    }
    let url = reqwest::Url::parse(raw).map_err(|_| "invalid HTTP origin")?;
    if !matches!(url.scheme(), "http" | "https")
        || (require_https && url.scheme() != "https")
        || url.host_str().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.path() != "/"
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err("expected an exact HTTP origin".into());
    }
    Ok(url.origin().ascii_serialization())
}

fn valid_http_credential_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-'))
}

/// Merge admin-approved origins from `{private_data_dir}/{plugin_uuid}/private.json`
/// with the guest's static 0.6 declaration. The credential map is read too so
/// orphaned or cross-origin secret bindings fail closed during startup.
pub(crate) fn merge_private_http_policy(
    mut policy: EgressPolicy,
    private_data_dir: Option<&Path>,
    plugin_id: Uuid,
) -> Result<EgressPolicy, String> {
    let private = if let Some(directory) = private_data_dir {
        let path = directory.join(plugin_id.to_string()).join("private.json");
        match std::fs::read(path) {
            Ok(bytes) => serde_json::from_slice::<PrivateHttpData>(&bytes)
                .map_err(|_| "invalid private HTTP origin data")?,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                PrivateHttpData::default()
            }
            Err(_) => return Err("could not read private HTTP origin data".into()),
        }
    } else {
        PrivateHttpData::default()
    };
    policy.merge_approved_origins(&private.http_origins)?;
    for raw in private.http_origin_history {
        let origin = canonical_http_origin(&raw, true)?;
        if !policy.artwork_origin_history.contains(&origin) {
            policy.artwork_origin_history.push(origin);
        }
    }
    let mut credential_ids = std::collections::HashSet::new();
    for (id, credential) in private.http_credentials {
        if !valid_http_credential_id(&id)
            || !credential_ids.insert(id.clone())
            || credential.token.is_empty()
            || credential.token.len() > MAX_PRIVATE_HTTP_TOKEN_BYTES
            || !credential.token.bytes().all(|byte| byte.is_ascii_graphic())
        {
            return Err("invalid private HTTP credential".into());
        }
        let origin = canonical_http_origin(&credential.origin, true)?;
        let url = reqwest::Url::parse(&origin).map_err(|_| "invalid private HTTP origin")?;
        policy
            .check_origin(&url, Some(&id))
            .map_err(|_| "private HTTP credential is not bound to an approved origin")?;
    }
    Ok(policy)
}

impl EgressPolicy {
    pub(crate) fn proxy_configured(&self, url: &str) -> bool {
        reqwest::Url::parse(url).is_ok_and(|url| {
            self.check_origin(&url, None).is_ok()
                && self
                    .proxies
                    .contains_key(&url.origin().ascii_serialization())
        })
    }

    pub(crate) fn from_origins(
        grants: &[crate::bindings::metadata_v2::metadata_v2::HttpOriginGrant],
    ) -> Result<Self, String> {
        let mut origins = std::collections::BTreeMap::new();
        let mut credential_bindings = std::collections::HashMap::<String, String>::new();
        for grant in grants {
            let key = canonical_http_origin(&grant.origin, false)?;
            if !grant.credential_ids.is_empty()
                && reqwest::Url::parse(&key).map_or(true, |url| url.scheme() != "https")
            {
                return Err("credential-bearing HTTP origins must use HTTPS".into());
            }
            if origins.contains_key(&key) {
                return Err("duplicate HTTP origin".into());
            }
            let mut seen = std::collections::HashSet::new();
            for id in &grant.credential_ids {
                if !valid_http_credential_id(id)
                    || !seen.insert(id.clone())
                    || credential_bindings
                        .insert(id.clone(), key.clone())
                        .is_some_and(|previous| previous != key)
                {
                    return Err("invalid or multiply-bound HTTP credential id".into());
                }
            }
            origins.insert(key, grant.credential_ids.clone());
        }
        Ok(Self {
            origins: Some(origins),
            ..Self::default()
        })
    }

    fn merge_approved_origins(&mut self, grants: &[PrivateHttpOrigin]) -> Result<(), String> {
        let Some(origins) = &mut self.origins else {
            if grants.is_empty() {
                return Ok(());
            }
            return Err("admin HTTP origins apply only to the 0.6 origin policy".into());
        };
        let mut bindings = std::collections::HashMap::<String, String>::new();
        for (origin, ids) in origins.iter() {
            for id in ids {
                bindings.insert(id.clone(), origin.clone());
            }
        }
        let mut seen_origins = std::collections::HashSet::new();
        for grant in grants {
            let origin = canonical_http_origin(&grant.origin, true)?;
            if let Some(value) = &grant.proxy_url {
                let proxy = reqwest::Url::parse(value).map_err(|_| "invalid private HTTP proxy")?;
                if value.len() > MAX_PRIVATE_HTTP_TOKEN_BYTES
                    || value.trim() != value
                    || value.contains(['\\', '?', '#'])
                    || !matches!(proxy.scheme(), "http" | "https")
                    || proxy.host_str().is_none()
                    || proxy.path() != "/"
                {
                    return Err("invalid private HTTP proxy".into());
                }
                self.proxies
                    .insert(origin.clone(), PrivateProxy(value.clone()));
            }
            if !seen_origins.insert(origin.clone()) {
                return Err("duplicate administrator-approved HTTP origin".into());
            }
            let mut seen_ids = std::collections::HashSet::new();
            for id in &grant.credential_ids {
                if !valid_http_credential_id(id)
                    || !seen_ids.insert(id.clone())
                    || bindings
                        .insert(id.clone(), origin.clone())
                        .is_some_and(|previous| previous != origin)
                {
                    return Err("invalid or multiply-bound administrator credential id".into());
                }
            }
            let ids = origins.entry(origin).or_default();
            for id in &grant.credential_ids {
                if !ids.contains(id) {
                    ids.push(id.clone());
                }
            }
        }
        Ok(())
    }

    pub(crate) fn check_origin(
        &self,
        url: &reqwest::Url,
        credential: Option<&str>,
    ) -> Result<(), String> {
        let Some(origins) = &self.origins else {
            return Err("no HTTP origin grants".into());
        };
        if !url.username().is_empty() || url.password().is_some() {
            return Err("URL credentials are forbidden".into());
        }
        let allowed = origins
            .get(&url.origin().ascii_serialization())
            .ok_or("undeclared HTTP origin")?;
        if credential.is_some_and(|id| !allowed.iter().any(|allowed| id == allowed)) {
            return Err("credential not granted for this origin".into());
        }
        Ok(())
    }

    /// Whether a URL belongs to an origin ever approved for this plugin.
    /// Historical origins only block generic manual-download fallback.
    #[must_use]
    pub fn claims_origin(&self, url: &reqwest::Url) -> bool {
        let origin = url.origin().ascii_serialization();
        self.origins
            .as_ref()
            .is_some_and(|origins| origins.contains_key(&origin))
            || self.artwork_origin_history.contains(&origin)
    }

    /// Parses the guest's declared entries (invalid/empty entries dropped).
    #[must_use]
    pub fn parse(declared: &[String]) -> Self {
        let mut policy = Self::default();
        for entry in declared {
            let entry = entry.trim().to_lowercase();
            if entry.is_empty() {
                continue;
            }
            if entry == "*" {
                policy.allow_any = true;
            } else if let Some(suffix) = entry.strip_prefix("*.") {
                policy.suffixes.push(format!(".{suffix}"));
            } else {
                policy.hosts.push(entry);
            }
        }
        policy
    }

    /// Whether `host` (a URL host string — name or IP literal) is declared.
    #[must_use]
    pub fn allows(&self, host: &str) -> bool {
        if self.allow_any {
            return true;
        }
        // url.host_str() brackets IPv6 literals (`[2001:db8::1]`) — strip
        // so a declared v6 literal can match.
        let host = host.trim_matches(['[', ']']).to_lowercase();
        self.hosts.contains(&host) || self.suffixes.iter().any(|s| host.ends_with(s.as_str()))
    }
}

/// A deterministic response source for host integration tests. Requests have
/// already passed the plugin's scheme, exact-origin, credential-reference,
/// and literal-IP checks. Production `WasmPluginHost::load` never installs one.
pub trait GuestHttpFixture: Send + Sync {
    /// Answers one fixture request. The caller still enforces response caps
    /// and rejects redirects on the 0.6 operations.
    /// # Errors
    /// Returns a fixture-defined transport failure.
    fn respond(
        &self,
        method: &str,
        url: &str,
        headers: &[(String, String)],
        body: Option<&[u8]>,
    ) -> Result<GuestHttpFixtureResponse, String>;
}

/// The status, headers, and body a host integration fixture serves.
#[derive(Debug, Clone)]
pub struct GuestHttpFixtureResponse {
    /// HTTP status code.
    pub status: u16,
    /// Response headers.
    pub headers: Vec<(String, String)>,
    /// Response body bytes.
    pub body: Vec<u8>,
}

/// The guest HTTP clients, built once per plugin host and shared by every
/// plugin and every call, so connections are pooled and no call spawns a
/// client runtime of its own.
///
/// Every client refuses redirects (any destination policy would be bypassed
/// by a 302; a guest can follow `Location` itself) and presents the plugin
/// user agent. They differ in how a hostname is resolved:
/// - `open` resolves as the system does and honours an environment proxy.
///   It serves plugins the admin granted private-network access
///   (`FERROFIN_WASM_PRIVATE_HTTP_ALLOW`).
/// - `vetted` resolves through [`PublicOnlyResolver`] (the guard the image
///   downloads share), which refuses a name with any private or loopback
///   address, and never uses a proxy. The resolver vets every resolution the
///   client makes, new pooled connections included, and the client connects
///   only to the addresses it returned, so a short-TTL record that alternates
///   public and private cannot win a re-resolve race (the DNS-rebinding
///   TOCTOU).
///
/// A proxy resolves the destination itself, out of the resolver's sight. So
/// when the environment configures one (`environment_proxies`), a hostname
/// fetch under the policy is vetted before it is sent, and goes through a
/// third client, `proxied`, whose resolver
/// ([`PublicOnlyResolver::except_proxies`], the image downloads' too) vets
/// every name it resolves (a host it reaches directly: one `NO_PROXY` lists,
/// or of a scheme no proxy variable covers) the way `vetted`'s does; only the
/// proxies' own names resolve as the system does.
///
/// MUST be built on a blocking thread: `reqwest::blocking::Client`
/// construction (and drop) panics inside an async runtime context.
#[derive(Clone)]
pub struct GuestHttp {
    open: reqwest::blocking::Client,
    vetted: reqwest::blocking::Client,
    /// Built only when the environment configures a proxy.
    proxied: Option<reqwest::blocking::Client>,
    /// The address test both the vetted resolver and the proxied path refuse on.
    refused: fn(std::net::IpAddr) -> bool,
    fixture: Option<Arc<dyn GuestHttpFixture>>,
    javdb_next: Arc<std::sync::Mutex<Option<std::time::Instant>>>,
    origin_clients:
        Arc<std::sync::Mutex<std::collections::HashMap<String, reqwest::blocking::Client>>>,
}

impl std::fmt::Debug for GuestHttp {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("GuestHttp")
            .field("has_fixture", &self.fixture.is_some())
            .finish_non_exhaustive()
    }
}

impl GuestHttp {
    /// Builds the clients, each bounded by `call_timeout` unless a
    /// request sets its own.
    ///
    /// # Errors
    /// The HTTP client could not be built (its TLS backend failed to
    /// initialise).
    pub fn new(call_timeout: std::time::Duration) -> Result<Self, String> {
        Self::with_policy(
            call_timeout,
            is_private_address,
            environment_proxies(|name: &str| std::env::var_os(name)),
        )
    }

    /// Builds a loopback-free fixture client for deterministic host integration
    /// tests. The fixture replaces transport only after host-side URL policy
    /// checks. It is never used by the production composition root.
    ///
    /// # Errors
    /// Returns an invalid test-client timeout or builder configuration error.
    pub fn with_fixture(
        call_timeout: std::time::Duration,
        fixture: Arc<dyn GuestHttpFixture>,
    ) -> Result<Self, String> {
        let mut client = Self::with_policy(call_timeout, is_private_address, None)?;
        client.fixture = Some(fixture);
        Ok(client)
    }

    /// [`new`](Self::new) with the address test the vetted client and the
    /// proxied path's vet refuse on, and the configured proxies' hosts if
    /// any, so a test can point the clients at a loopback server or take the
    /// proxied path.
    fn with_policy(
        call_timeout: std::time::Duration,
        refused: fn(std::net::IpAddr) -> bool,
        proxy_hosts: Option<Vec<String>>,
    ) -> Result<Self, String> {
        let build = |builder: reqwest::blocking::ClientBuilder| {
            builder
                .timeout(call_timeout)
                .redirect(reqwest::redirect::Policy::none())
                // The guest gets the body as sent: nothing decoded for it.
                .no_gzip()
                .no_brotli()
                .no_deflate()
                .user_agent(format!(
                    "ferrofin-wasm/{}",
                    ferrofin_health::RELEASE_VERSION
                ))
                .build()
                .map_err(|e| format!("building the guest http client: {e}"))
        };
        let proxied = proxy_hosts
            .map(|proxy_hosts| {
                build(reqwest::blocking::Client::builder().dns_resolver(Arc::new(
                    PublicOnlyResolver::except_proxies(Arc::new(refused), proxy_hosts),
                )))
            })
            .transpose()?;
        Ok(Self {
            open: build(reqwest::blocking::Client::builder())?,
            vetted: build(
                reqwest::blocking::Client::builder()
                    .no_proxy()
                    .dns_resolver(Arc::new(PublicOnlyResolver::new(Arc::new(refused)))),
            )?,
            proxied,
            refused,
            fixture: None,
            javdb_next: Arc::default(),
            origin_clients: Arc::default(),
        })
    }

    fn wait_for_javdb(&self, deadline: std::time::Instant) -> Result<(), String> {
        use std::time::{Duration, Instant};

        loop {
            let mut next = self.javdb_next.lock().map_err(|_| "cooldown unavailable")?;
            let now = Instant::now();
            let ready = next.unwrap_or(now);
            if now >= deadline || ready >= deadline {
                return Err(OUT_OF_TIME.to_owned());
            }
            if ready <= now {
                *next = Some(now + Duration::from_secs(10));
                return Ok(());
            }
            drop(next);
            std::thread::sleep(ready - now);
        }
    }

    fn origin_client(
        &self,
        origin: &str,
        proxy: &str,
    ) -> Result<reqwest::blocking::Client, String> {
        let mut clients = self
            .origin_clients
            .lock()
            .map_err(|_| "proxy client unavailable")?;
        let key = format!("{origin}|{proxy}");
        if let Some(client) = clients.get(&key) {
            return Ok(client.clone());
        }
        let proxy_url = reqwest::Url::parse(proxy).map_err(|_| "invalid private HTTP proxy")?;
        if proxy_url.host_str().is_some_and(|host| {
            host.trim_matches(['[', ']'])
                .parse::<std::net::IpAddr>()
                .is_ok_and(self.refused)
        }) {
            return Err("private proxy address refused".into());
        }
        let client = reqwest::blocking::Client::builder()
            .no_proxy()
            .proxy(reqwest::Proxy::all(proxy).map_err(|_| "invalid private HTTP proxy")?)
            .dns_resolver(Arc::new(PublicOnlyResolver::new(Arc::new(self.refused))))
            .redirect(reqwest::redirect::Policy::none())
            .no_gzip()
            .no_brotli()
            .no_deflate()
            .user_agent(format!(
                "ferrofin-wasm/{}",
                ferrofin_health::RELEASE_VERSION
            ))
            .build()
            .map_err(|_| "proxy client unavailable")?;
        if clients.len() >= 128 {
            clients.clear();
        }
        clients.insert(key, client.clone());
        Ok(client)
    }
}

/// Enforces the private-destination policy for one hostname before a
/// proxied request: every address the host resolves to must be public.
fn check_destination(
    url: &reqwest::Url,
    plugin_name: &str,
    refused: fn(std::net::IpAddr) -> bool,
) -> Result<(), String> {
    let host = url.host_str().ok_or("url has no host")?;
    let port = url.port_or_known_default().unwrap_or(443);
    // shortcut: this lookup is bounded by the system resolver, not by the
    // guest call's deadline (http-fetch's request is); resolve under the
    // deadline if a slow resolver behind a proxy ever trips the watchdog.
    let addrs: Vec<std::net::SocketAddr> = std::net::ToSocketAddrs::to_socket_addrs(&(host, port))
        .map_err(|e| format!("could not resolve `{host}`: {e}"))?
        .collect();
    if addrs.is_empty() {
        return Err(format!("`{host}` resolved to no addresses"));
    }
    if let Some(private) = addrs.iter().find(|a| refused(a.ip())) {
        return Err(private_destination(host, private.ip(), plugin_name));
    }
    Ok(())
}

/// The guest-visible refusal of a private destination: the address class
/// and the setting that grants access.
fn private_destination(host: &str, address: std::net::IpAddr, plugin_name: &str) -> String {
    format!(
        "destination `{host}` resolves to the private/loopback address {address}, which \
         plugins may not reach by default. If you trust the plugin `{plugin_name}`, add \
         its id to FERROFIN_WASM_PRIVATE_HTTP_ALLOW"
    )
}

/// The guest-visible text for a failed request: the resolver's refusal when
/// the vetted client refused the destination, the transport error otherwise.
/// A refusal or a failed lookup for a name other than the request's, which
/// can only be the proxy's own, is the server's business: the transport
/// error.
fn request_failure(error: &reqwest::Error, plugin_name: &str) -> String {
    let requested = error
        .url()
        .and_then(reqwest::Url::host_str)
        .unwrap_or_default();
    let mut cause: Option<&(dyn std::error::Error + 'static)> = Some(error);
    while let Some(current) = cause {
        if let Some(refusal) = current.downcast_ref::<DestinationRefused>() {
            return match refusal {
                DestinationRefused::Private { host, address }
                    if host.eq_ignore_ascii_case(requested) =>
                {
                    private_destination(host, *address, plugin_name)
                }
                DestinationRefused::Unresolvable { host: name, .. }
                | DestinationRefused::Empty { host: name }
                    if name.eq_ignore_ascii_case(requested) =>
                {
                    refusal.to_string()
                }
                _ => break,
            };
        }
        cause = current.source();
    }
    format!("request failed: {error}")
}

/// Executes `http-fetch` for a guest: http/https only, private/loopback
/// destinations denied unless the plugin is allowlisted
/// (`private_http_allowed`), response body capped at the plugin's memory
/// limit, destination debug-logged. `call_timeout` bounds the whole request.
///
/// # Errors
/// Invalid URL/method/scheme, a denied private destination, a transport
/// failure, or an over-cap body — all as the guest-visible error string of
/// the WIT `result`.
#[expect(
    clippy::too_many_lines,
    reason = "One checked request path centralizes DNS, redirect and response-size policy"
)]
pub fn http_fetch(
    http: &GuestHttp,
    plugin_name: &str,
    body_cap_bytes: usize,
    private_http_allowed: bool,
    egress: &EgressPolicy,
    call_timeout: std::time::Duration,
    request: &HttpRequest,
) -> Result<HttpResponse, String> {
    let url: reqwest::Url = request
        .url
        .parse()
        .map_err(|e| format!("invalid url: {e}"))?;
    if url.scheme() != "http" && url.scheme() != "https" {
        return Err(format!(
            "scheme `{}` is not allowed (http/https only)",
            url.scheme()
        ));
    }
    // The declared-egress gate runs on the HOST STRING, before any DNS
    // resolution — a denied fetch must not leak data through the query
    // itself. A plugin the admin granted private-network access is exempt
    // (that grant is the larger, explicit trust); everyone else may only
    // contact what their artifact declares. Deny-by-default.
    let host = url.host_str().ok_or("url has no host")?;
    if egress.origins.is_some() {
        egress.check_origin(&url, None)?;
    } else if !private_http_allowed && !egress.allows(host) {
        return Err(format!(
            "destination `{host}` is not in the plugin's declared egress allowlist \
             (the plugin `{plugin_name}` declares its reachable hosts in its own \
             manifest; an empty list means no public network access)"
        ));
    }
    // An allowlisted plugin is exempt from the private-address policy. For
    // everyone else:
    // - an IP literal never reaches a resolver, so it is vetted here;
    // - a hostname is vetted by the vetted client's resolver at connect time;
    // - unless a proxy is configured, which resolves the hostname itself:
    //   then it is vetted here, before sending (and by the proxied client's
    //   resolver at connect, if the proxy settings do not cover the host).
    let literal = host
        .trim_matches(['[', ']'])
        .parse::<std::net::IpAddr>()
        .ok();
    if !private_http_allowed
        && let Some(literal) = literal
        && is_private_address(literal)
    {
        return Err(private_destination(host, literal, plugin_name));
    }
    let origin_client = if let Some(proxy) = egress.proxies.get(&url.origin().ascii_serialization())
    {
        check_destination(&url, plugin_name, http.refused)?;
        Some(http.origin_client(&url.origin().ascii_serialization(), &proxy.0)?)
    } else {
        None
    };
    let client = if let Some(client) = &origin_client {
        client
    } else {
        match &http.proxied {
            Some(proxied) if !private_http_allowed && literal.is_none() => {
                check_destination(&url, plugin_name, http.refused)?;
                proxied
            }
            Some(_) => &http.open,
            None if private_http_allowed => &http.open,
            None => &http.vetted,
        }
    };
    let method: reqwest::Method = request
        .method
        .parse()
        .map_err(|_| format!("invalid method `{}`", request.method))?;
    debug!(
        plugin = plugin_name,
        method = %method,
        url = %url,
        "wasm plugin http-fetch"
    );
    if let Some(fixture) = &http.fixture {
        let response = fixture.respond(
            method.as_str(),
            url.as_str(),
            &request.headers,
            request.body.as_deref(),
        )?;
        if response.body.len() > body_cap_bytes {
            return Err(format!(
                "response body exceeds the plugin memory limit ({body_cap_bytes} bytes)"
            ));
        }
        return Ok(HttpResponse {
            status: response.status,
            headers: response.headers,
            body: response.body,
        });
    }

    let mut builder = client.request(method, url).timeout(call_timeout);
    for (name, value) in &request.headers {
        builder = builder.header(name, value);
    }
    if let Some(body) = &request.body {
        builder = builder.body(body.clone());
    }
    let response = builder.send().map_err(|error| {
        if origin_client.is_some() {
            "proxied request failed".to_owned()
        } else {
            request_failure(&error, plugin_name)
        }
    })?;

    let status = response.status().as_u16();
    let headers = response
        .headers()
        .iter()
        .map(|(n, v)| {
            (
                n.to_string(),
                String::from_utf8_lossy(v.as_bytes()).into_owned(),
            )
        })
        .collect();
    // Refuse bodies that could not fit in guest memory anyway — an unbounded
    // read here would balloon HOST memory on the guest's behalf.
    let mut body = Vec::new();
    let mut limited = response.take(body_cap_bytes as u64 + 1);
    limited
        .read_to_end(&mut body)
        .map_err(|e| format!("reading response body failed: {e}"))?;
    if body.len() > body_cap_bytes {
        return Err(format!(
            "response body exceeds the plugin memory limit ({body_cap_bytes} bytes)"
        ));
    }
    Ok(HttpResponse {
        status,
        headers,
        body,
    })
}

// Both the guest declaration and the operator's private, per-plugin entry
// must name the same normalized HTTPS origin. Only the host sees the token.
fn private_http_token(data: &[u8], url: &reqwest::Url, id: &str) -> Result<String, String> {
    let private: serde_json::Value =
        serde_json::from_slice(data).map_err(|_| "invalid credential store")?;
    let entry = &private["httpCredentials"][id];
    if url.scheme() != "https"
        || entry["origin"].as_str() != Some(url.origin().ascii_serialization().as_str())
    {
        return Err("credential origin mismatch".into());
    }
    let token = entry["token"]
        .as_str()
        .filter(|token| {
            !token.is_empty()
                && token.len() <= MAX_PRIVATE_HTTP_TOKEN_BYTES
                && token.bytes().all(|c| c.is_ascii_graphic())
        })
        .ok_or("invalid bearer credential")?;
    Ok(token.to_owned())
}

fn catalog_cookie(id: &str) -> bool {
    matches!(
        id,
        "javdb_cookie" | "javdb_www_cookie" | "carib_cookie" | "javlibrary_cookie"
    )
}

fn bearer_token(data: &[u8], url: &reqwest::Url, id: &str) -> Result<String, String> {
    if catalog_cookie(id) {
        return Err("cookie credentials require GET".into());
    }
    let token = private_http_token(data, url, id)?;
    Ok(format!("Bearer {token}"))
}

fn get_credential_header(
    data: &[u8],
    url: &reqwest::Url,
    id: &str,
) -> Result<(String, String), String> {
    if !catalog_cookie(id) {
        return Ok(("Authorization".into(), bearer_token(data, url, id)?));
    }
    let token = private_http_token(data, url, id)?;
    if !token.split(';').all(|part| {
        part.split_once('=')
            .is_some_and(|(name, _)| !name.is_empty() && !name.contains([':', ',']))
    }) {
        return Err("invalid cookie credential".into());
    }
    Ok(("Cookie".into(), token.replace(';', "; ")))
}

fn default_catalog_headers(url: &reqwest::Url) -> Vec<(String, String)> {
    match url.host_str() {
        Some("api.theporndb.net") => vec![("Accept".into(), "application/json".into())],
        Some("www.javbus.com" | "javbus.com") => vec![("Cookie".into(), "dv=1".into())],
        Some("www.mgstage.com") => vec![("Cookie".into(), "adc=1".into())],
        Some("xchina.co") => vec![("Referer".into(), "https://xchina.co/".into())],
        _ => Vec::new(),
    }
}

pub(crate) fn metadata_get(
    state: &crate::bindings::HostState,
    url: &str,
    credential: Option<&str>,
) -> Result<crate::bindings::metadata_v2::http::Response, String> {
    let cx = state
        .collaborators
        .get()
        .ok_or("HTTP unavailable during plugin load")?;
    let mut parsed = reqwest::Url::parse(url).map_err(|_| "invalid URL")?;
    state.egress.check_origin(&parsed, credential)?;
    let mut headers = default_catalog_headers(&parsed);
    if let Some(id) = credential {
        let plugin_id = state.plugin_id.parse().map_err(|_| "no plugin identity")?;
        let data = block_on_until(
            cx,
            state.call_deadline,
            cx.plugins.get_plugin_private_data(plugin_id),
        )?
        .map_err(|_| "credential store unavailable")?
        .ok_or("missing credentials")?;
        headers.push(get_credential_header(&data, &parsed, id)?);
    }
    if matches!(parsed.host_str(), Some("javdb.com" | "www.javdb.com")) {
        state.http.wait_for_javdb(state.call_deadline)?;
    }
    for _ in 0..4 {
        let response = http_fetch(
            &state.http,
            &state.plugin_name,
            state.memory_limit_bytes,
            state.private_http_allowed,
            &state.egress,
            crate::bindings::fetch_timeout(state.http_timeout, state.call_deadline)?,
            &HttpRequest {
                method: "GET".into(),
                url: parsed.to_string(),
                headers: headers.clone(),
                body: None,
            },
        )?;
        if !(300..400).contains(&response.status) {
            return Ok(crate::bindings::metadata_v2::http::Response {
                status: response.status,
                body: response.body,
            });
        }
        if !matches!(
            parsed.host_str(),
            Some("www.javlibrary.com" | "missav123.com")
        ) {
            return Err("HTTP redirect refused".into());
        }
        parsed = same_origin_redirect(&parsed, &response)?;
        state.egress.check_origin(&parsed, credential)?;
    }
    Err("HTTP redirect limit reached".into())
}

fn same_origin_redirect(
    parsed: &reqwest::Url,
    response: &HttpResponse,
) -> Result<reqwest::Url, String> {
    if !matches!(response.status, 301..=303 | 307..=308) {
        return Err("HTTP redirect refused".into());
    }
    let location = response
        .headers
        .iter()
        .find(|(name, _)| name.eq_ignore_ascii_case("location"))
        .map(|(_, value)| value)
        .ok_or("HTTP redirect missing location")?;
    let next = parsed.join(location).map_err(|_| "invalid HTTP redirect")?;
    if next.origin() != parsed.origin() {
        return Err("cross-origin HTTP redirect refused".into());
    }
    Ok(next)
}

/// The only 0.6 POST operation. It fixes Content-Type and exposes no generic
/// guest-controlled header channel. The same origin, DNS/private-address,
/// timeout, response-size, and no-redirect checks as GET run in `http_fetch`.
#[expect(
    clippy::too_many_arguments,
    reason = "Carry the same host-side HTTP policy for POST as the shared GET path"
)]
fn http_post_json(
    http: &GuestHttp,
    plugin_name: &str,
    body_cap_bytes: usize,
    private_http_allowed: bool,
    egress: &EgressPolicy,
    call_timeout: std::time::Duration,
    url: String,
    authorization: Option<String>,
    body: Vec<u8>,
) -> Result<HttpResponse, String> {
    if body.len() > MAX_HTTP_POST_JSON_BODY_BYTES || body.len() > body_cap_bytes {
        return Err("JSON request body exceeds the plugin limit".into());
    }
    let mut headers = vec![("Content-Type".to_owned(), "application/json".to_owned())];
    if let Some(value) = authorization {
        headers.push(("Authorization".to_owned(), value));
    }
    let response = http_fetch(
        http,
        plugin_name,
        body_cap_bytes,
        private_http_allowed,
        egress,
        call_timeout,
        &HttpRequest {
            method: "POST".to_owned(),
            url,
            headers,
            body: Some(body),
        },
    )?;
    if (300..400).contains(&response.status) {
        return Err("HTTP redirect refused".into());
    }
    Ok(response)
}

pub(crate) fn metadata_post_form(
    state: &crate::bindings::HostState,
    url: &str,
    credential: Option<&str>,
    body: Vec<u8>,
) -> Result<crate::bindings::metadata_v2::http::Response, String> {
    if body.len() > 16 * 1024 || body.len() > state.memory_limit_bytes {
        return Err("form request body exceeds the plugin limit".into());
    }
    let cx = state
        .collaborators
        .get()
        .ok_or("HTTP unavailable during plugin load")?;
    let mut parsed = reqwest::Url::parse(url).map_err(|_| "invalid URL")?;
    state.egress.check_origin(&parsed, credential)?;
    let mut headers = vec![(
        "Content-Type".to_owned(),
        "application/x-www-form-urlencoded".to_owned(),
    )];
    if let Some(id) = credential {
        let plugin_id = state.plugin_id.parse().map_err(|_| "no plugin identity")?;
        let data = block_on_until(
            cx,
            state.call_deadline,
            cx.plugins.get_plugin_private_data(plugin_id),
        )?
        .map_err(|_| "credential store unavailable")?
        .ok_or("missing credentials")?;
        headers.push((
            "Authorization".to_owned(),
            bearer_token(&data, &parsed, id)?,
        ));
    }
    let mut method = "POST".to_owned();
    let mut body = Some(body);
    for _ in 0..4 {
        let response = http_fetch(
            &state.http,
            &state.plugin_name,
            state.memory_limit_bytes,
            state.private_http_allowed,
            &state.egress,
            crate::bindings::fetch_timeout(state.http_timeout, state.call_deadline)?,
            &HttpRequest {
                method: method.clone(),
                url: parsed.to_string(),
                headers: headers.clone(),
                body: body.clone(),
            },
        )?;
        if !(300..400).contains(&response.status) {
            return Ok(crate::bindings::metadata_v2::http::Response {
                status: response.status,
                body: response.body,
            });
        }
        let next = same_origin_redirect(&parsed, &response)?;
        state.egress.check_origin(&next, credential)?;
        parsed = next;
        if matches!(response.status, 301..=303) {
            method = "GET".into();
            body = None;
        }
    }
    Err("HTTP redirect limit reached".into())
}

pub(crate) fn metadata_post_json(
    state: &crate::bindings::HostState,
    url: String,
    credential: Option<&str>,
    body: Vec<u8>,
) -> Result<crate::bindings::metadata_v2::http::Response, String> {
    if body.len() > MAX_HTTP_POST_JSON_BODY_BYTES || body.len() > state.memory_limit_bytes {
        return Err("JSON request body exceeds the plugin limit".into());
    }
    let body_text = std::str::from_utf8(&body).map_err(|_| "invalid JSON request body")?;
    let json: serde_json::Value =
        serde_json::from_str(body_text).map_err(|_| "invalid JSON request body")?;
    let parsed = reqwest::Url::parse(&url).map_err(|_| "invalid URL")?;
    let catalog_array = json.is_array()
        && credential.is_none()
        && matches!(parsed.host_str(), Some("avmoo.shop" | "avsox.shop"))
        && matches!(
            parsed.path(),
            "/javu/data/api/search" | "/javu/data/api/getMovie"
        );
    if !json.is_object() && !catalog_array {
        return Err("JSON request body must be an object".into());
    }
    let cx = state
        .collaborators
        .get()
        .ok_or("HTTP unavailable during plugin load")?;
    state.egress.check_origin(&parsed, credential)?;
    let authorization = if let Some(id) = credential {
        let plugin_id = state.plugin_id.parse().map_err(|_| "no plugin identity")?;
        let data = block_on_until(
            cx,
            state.call_deadline,
            cx.plugins.get_plugin_private_data(plugin_id),
        )?
        .map_err(|_| "credential store unavailable")?
        .ok_or("missing credentials")?;
        Some(bearer_token(&data, &parsed, id)?)
    } else {
        None
    };
    let response = http_post_json(
        &state.http,
        &state.plugin_name,
        state.memory_limit_bytes,
        state.private_http_allowed,
        &state.egress,
        crate::bindings::fetch_timeout(state.http_timeout, state.call_deadline)?,
        url,
        authorization,
        body,
    )?;
    Ok(crate::bindings::metadata_v2::http::Response {
        status: response.status,
        body: response.body,
    })
}

/// Downloads one remote-artwork candidate ON THE PLUGIN'S BEHALF — the
/// guest only names URLs; bytes never enter guest memory. The download runs
/// through the exact same gate and the same shared clients as `http-fetch`:
/// declared-egress allowlist checked pre-DNS, private-address vetting at
/// connect time, redirects off. `size_cap` bounds the body
/// (`FERROFIN_WASM_IMAGE_DOWNLOAD_MB`) and `timeout` the whole GET
/// (`FERROFIN_WASM_IMAGE_TIMEOUT_SECS`).
///
/// # Errors
/// The same refusals as [`http_fetch`], a non-200 status, or an over-cap
/// body — as a plain string for the scan warn line.
pub fn download_image(
    http: &GuestHttp,
    plugin_name: &str,
    private_http_allowed: bool,
    egress: &EgressPolicy,
    size_cap: usize,
    timeout: std::time::Duration,
    url: &str,
) -> Result<Vec<u8>, String> {
    let response = http_fetch(
        http,
        plugin_name,
        size_cap,
        private_http_allowed,
        egress,
        timeout,
        &HttpRequest {
            method: String::from("GET"),
            url: url.to_owned(),
            headers: Vec::new(),
            body: None,
        },
    )?;
    if response.status != 200 {
        return Err(format!("image download returned HTTP {}", response.status));
    }
    if response.body.is_empty() {
        return Err(String::from("image download returned an empty body"));
    }
    Ok(response.body)
}

/// Executes `query-items` for a guest: filters → `InternalItemsQuery`,
/// entities → the small stable [`ItemSummary`] projection.
///
/// The reads are held to `deadline`, the guest call's.
///
/// # Errors
/// Unknown kind names, an unparsable parent id, a repository failure, or
/// [`OUT_OF_TIME`] — as the guest-visible error string.
pub fn query_items(
    cx: &Collaborators,
    deadline: std::time::Instant,
    query: &ItemQuery,
) -> Result<Vec<ItemSummary>, String> {
    let mut internal = InternalItemsQuery::default();
    for kind in &query.kinds {
        let parsed: BaseItemKind = serde_json::from_value(serde_json::Value::String(kind.clone()))
            .map_err(|_| format!("unknown item kind `{kind}`"))?;
        internal.include_item_types.push(parsed);
    }
    if let Some(parent) = &query.parent_id {
        internal.parent_id = parent
            .parse()
            .map_err(|_| format!("parent-id `{parent}` is not a valid UUID"))?;
    }
    internal.search_term = query.search_term.clone().filter(|s| !s.is_empty());
    let limit = query.limit.unwrap_or(MAX_QUERY_ROWS).min(MAX_QUERY_ROWS);
    internal.limit = Some(i32::try_from(limit).unwrap_or(i32::MAX));
    internal.is_played = query.is_played;
    internal.is_favorite = query.is_favorite;
    internal.is_resumable = query.is_resumable;
    internal.genres.clone_from(&query.genres);
    for id in &query.ids {
        internal.item_ids.push(
            id.parse()
                .map_err(|_| format!("item id `{id}` is not a valid UUID"))?,
        );
    }
    if let Some(sort) = query.sort_by.as_deref().filter(|s| !s.is_empty()) {
        let key = parse_sort_by(sort)?;
        let order = if query.sort_descending {
            ferrofin_model::dto::SortOrder::Descending
        } else {
            ferrofin_model::dto::SortOrder::Ascending
        };
        internal.order_by = vec![(key, order)];
    }
    // A user-scoped query applies the user's parental limits and unlocks
    // the per-user summary fields below.
    let user_id: Option<Uuid> = match query.user_id.as_deref().filter(|u| !u.is_empty()) {
        Some(raw) => {
            let uid: Uuid = raw
                .parse()
                .map_err(|_| format!("user-id `{raw}` is not a valid UUID"))?;
            let user = block_on_until(cx, deadline, cx.users.get_user_by_id(uid))?
                .map_err(|e| format!("user lookup failed: {e}"))?
                .ok_or_else(|| format!("no such user {uid}"))?;
            internal.set_user(Arc::new(user));
            Some(uid)
        }
        None => None,
    };

    let entities = block_on_until(cx, deadline, cx.library.get_item_list(&internal))?
        .map_err(|e| format!("item query failed: {e}"))?;

    // Per-user enrichment: one batch read for all returned items.
    let user_data = match user_id {
        Some(uid) => {
            let ids: Vec<Uuid> = entities
                .iter()
                .filter_map(|e| Uuid::parse_str(&e.id).ok())
                .collect();
            block_on_until(cx, deadline, cx.user_data.get_user_data_batch(&ids, uid))?
                .map_err(|e| format!("user data read failed: {e}"))?
        }
        None => std::collections::HashMap::new(),
    };

    Ok(entities
        .into_iter()
        .map(|e| {
            let ud = Uuid::parse_str(&e.id).ok().and_then(|u| user_data.get(&u));
            summarize(&e, ud)
        })
        .collect())
}

/// Maps a WIT `sort-by` string onto the repository sort key.
fn parse_sort_by(sort: &str) -> Result<ferrofin_model::live_tv::ItemSortBy, String> {
    use ferrofin_model::live_tv::ItemSortBy;
    Ok(match sort {
        "SortName" => ItemSortBy::SortName,
        "DateCreated" => ItemSortBy::DateCreated,
        "DatePlayed" => ItemSortBy::DatePlayed,
        "PremiereDate" => ItemSortBy::PremiereDate,
        "CommunityRating" => ItemSortBy::CommunityRating,
        "Random" => ItemSortBy::Random,
        other => return Err(format!("unknown sort-by `{other}`")),
    })
}

/// Projects one entity (+ optional per-user data) into the WIT summary.
pub(crate) fn summarize(
    e: &ferrofin_db::entities::base_items::BaseItemEntity,
    user_data: Option<&ferrofin_model::dto::UserItemDataDto>,
) -> ItemSummary {
    ItemSummary {
        id: Uuid::parse_str(&e.id).map_or_else(|_| e.id.clone(), |u| u.to_string()),
        name: e.name.clone().unwrap_or_default(),
        kind: ferrofin_model::data::BaseItemKind::from_stored_type_name(&e.type_)
            .map_or_else(|| e.type_.clone(), |k| format!("{k:?}")),
        path: e.path.clone(),
        parent_id: e
            .parent_id
            .as_deref()
            .and_then(|p| Uuid::parse_str(p).ok())
            .map(|u| u.to_string()),
        run_time_ticks: e.run_time_ticks,
        genres: e.genres.as_deref().map_or_default(|g| {
            g.split('|')
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .collect()
        }),
        premiere_date: e.premiere_date.map(|d| d.to_rfc3339()),
        date_created: e.date_created.map(|d| d.to_rfc3339()),
        community_rating: e.community_rating,
        production_year: e.production_year.and_then(|y| i32::try_from(y).ok()),
        is_folder: e.is_folder,
        played: user_data.map(|u| u.played),
        is_favorite: user_data.map(|u| u.is_favorite),
        playback_position_ticks: user_data.map(|u| u.playback_position_ticks),
    }
}

/// Executes `next-up` for a guest: the user's next episodes, in order.
///
/// The reads are held to `deadline`, the guest call's.
///
/// # Errors
/// Invalid user id, a manager failure, or [`OUT_OF_TIME`] — as the
/// guest-visible string.
pub fn next_up(
    cx: &Collaborators,
    deadline: std::time::Instant,
    user_id: &str,
    limit: u32,
) -> Result<Vec<ItemSummary>, String> {
    let uid: Uuid = user_id
        .parse()
        .map_err(|_| format!("user-id `{user_id}` is not a valid UUID"))?;
    let query = ferrofin_traits::tv::NextUpQuery {
        user_id: uid,
        limit: Some(i32::try_from(limit.min(MAX_QUERY_ROWS)).unwrap_or(i32::MAX)),
        ..Default::default()
    };
    let result = block_on_until(
        cx,
        deadline,
        cx.tv
            .get_next_up(&query, &ferrofin_traits::options::DtoOptions::default()),
    )?
    .map_err(|e| format!("next-up failed: {e}"))?;
    // The NextUp trait returns wire DTOs; re-fetch the entities by id so the
    // projection stays entity-based (one code path for summaries).
    let ids: Vec<String> = result.items.iter().map(|d| d.id.to_string()).collect();
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let ordered = query_items(
        cx,
        deadline,
        &ItemQuery {
            kinds: Vec::new(),
            parent_id: None,
            search_term: None,
            limit: Some(MAX_QUERY_ROWS),
            user_id: Some(uid.to_string()),
            is_played: None,
            is_favorite: None,
            is_resumable: None,
            genres: Vec::new(),
            sort_by: None,
            sort_descending: false,
            ids: ids.clone(),
        },
    )?;
    // Restore NextUp's ordering (the id-fetch does not preserve it).
    let by_id: std::collections::HashMap<String, ItemSummary> =
        ordered.into_iter().map(|s| (s.id.clone(), s)).collect();
    Ok(ids.iter().filter_map(|id| by_id.get(id).cloned()).collect())
}

/// Host-only result of a validated producer write.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SegmentWriteOutcome {
    /// Producer output and served projection were persisted.
    Written,
    /// Live library or plugin policy suppressed output; analyzers must retain the item.
    PolicySkipped,
}

/// Executes `write-media-segments` for a guest: replaces the segments this
/// plugin previously wrote for the item (its provider id scopes the delete),
/// leaving other providers' and user-authored segments alone.
///
/// # Errors
/// An unparsable item id, an unknown segment type, an invalid tick range,
/// or a persistence failure — as the guest-visible error string.
pub fn write_media_segments(
    cx: &Collaborators,
    provider_id: &str,
    item_id: &str,
    segments: &[MediaSegment],
) -> Result<(), String> {
    write_media_segments_using_provider(cx, provider_id, provider_id, None, item_id, segments)
        .map(|_| ())
}

/// Persist output from the authenticated loaded guest and register its real identity.
/// A task-only producer is advertised only after a successful output write.
///
/// # Errors
/// The same validation/persistence errors as `write_media_segments`, plus plugin state/cache errors.
pub fn write_media_segments_from_plugin(
    cx: &Collaborators,
    provider_name: &str,
    provider_id: &str,
    state_path: Option<&Path>,
    item_id: &str,
    segments: &[MediaSegment],
) -> Result<SegmentWriteOutcome, String> {
    write_media_segments_using_provider(
        cx,
        provider_name,
        provider_id,
        state_path,
        item_id,
        segments,
    )
}

/// Playable kinds accepted by task-only segment producers without analyzer targets.
#[must_use]
pub(crate) fn segment_item_kinds() -> Vec<ferrofin_model::data::BaseItemKind> {
    use ferrofin_model::data::BaseItemKind;
    vec![
        BaseItemKind::Video,
        BaseItemKind::Movie,
        BaseItemKind::Episode,
        BaseItemKind::MusicVideo,
        BaseItemKind::Trailer,
        BaseItemKind::Audio,
        BaseItemKind::AudioBook,
    ]
}

fn write_media_segments_using_provider(
    cx: &Collaborators,
    provider_name: &str,
    provider_id: &str,
    state_path: Option<&Path>,
    item_id: &str,
    segments: &[MediaSegment],
) -> Result<SegmentWriteOutcome, String> {
    let item: Uuid = item_id
        .parse()
        .map_err(|_| format!("item-id `{item_id}` is not a valid UUID"))?;
    let mut parsed = Vec::with_capacity(segments.len());
    for segment in segments {
        let type_ = parse_segment_type(&segment.segment_type)?;
        if segment.start_ticks < 0 || segment.end_ticks <= segment.start_ticks {
            return Err(format!(
                "invalid segment range [{}, {})",
                segment.start_ticks, segment.end_ticks
            ));
        }
        parsed.push(MediaSegmentDto {
            id: Uuid::new_v4(),
            item_id: item,
            type_,
            start_ticks: segment.start_ticks,
            end_ticks: segment.end_ticks,
        });
    }

    cx.handle.block_on(async {
        if !cx
            .media_segments
            .is_provider_enabled(item, provider_name)
            .await
            .map_err(|error| format!("media-segment library policy: {error}"))?
        {
            return Ok(SegmentWriteOutcome::PolicySkipped);
        }
        let producer = if let Some(state_path) = state_path {
            let id: Uuid = provider_id
                .strip_prefix("wasm:")
                .ok_or("invalid loaded producer namespace")?
                .parse()
                .map_err(|_| "invalid loaded producer id")?;
            if !cx
                .plugins
                .get_plugin(id)
                .await
                .map_err(|error| error.to_string())?
                .is_some_and(|plugin| plugin.enabled)
            {
                return Ok(SegmentWriteOutcome::PolicySkipped);
            }
            Some(std::sync::Arc::new(
                ferrofin_providers::cached_media_segment_provider::CachedMediaSegmentProvider::new(
                    provider_name.to_owned(),
                    id,
                    std::sync::Arc::clone(&cx.plugins),
                    segment_item_kinds(),
                    state_path.with_file_name(format!("{id}.segments")),
                )
                .with_legacy_ids(vec![provider_id.to_owned()]),
            ))
        } else {
            None
        };
        if let Some(producer) = producer {
            cx.media_segments
                .replace_loaded_producer_segments(item, producer, &parsed)
                .await
                .map_err(|error| format!("persisting producer output failed: {error}"))?;
        } else {
            cx.media_segments
                .replace_producer_segments(item, provider_id, None, &parsed)
                .await
                .map_err(|error| format!("writing segments failed: {error}"))?;
        }
        Ok(SegmentWriteOutcome::Written)
    })
}

/// Parses the WIT `segment-type` name into the model enum (strict names,
/// matching the API's serde spelling).
fn parse_segment_type(name: &str) -> Result<MediaSegmentType, String> {
    match name {
        "Intro" => Ok(MediaSegmentType::Intro),
        "Outro" => Ok(MediaSegmentType::Outro),
        "Recap" => Ok(MediaSegmentType::Recap),
        "Preview" => Ok(MediaSegmentType::Preview),
        "Commercial" => Ok(MediaSegmentType::Commercial),
        other => Err(format!(
            "unknown segment-type `{other}` (expected Intro/Outro/Recap/Preview/Commercial)"
        )),
    }
}

/// Analysis caps — hardcoded abuse guards (PLAN_MEDIA_ANALYSIS_CAPABILITY):
/// longest audio window per call, in seconds.
const AUDIO_WINDOW_MAX_SECS: f64 = 60.0;
/// Most frames per `extract-frames` call.
const FRAMES_PER_CALL_MAX: usize = 16;
/// Longest output edge for a sampled frame, in pixels.
const FRAME_DIMENSION_MAX: u32 = 320;

/// Resolves a guest-named library item to its filesystem path — the ONLY
/// way media bytes are ever addressed (a guest never supplies paths).
fn resolve_media_path(
    cx: &Collaborators,
    deadline: std::time::Instant,
    item_id: &str,
) -> Result<String, String> {
    let id: Uuid = item_id
        .parse()
        .map_err(|_| format!("item-id `{item_id}` is not a valid UUID"))?;
    let entity = block_on_until(cx, deadline, cx.library.get_item_by_id(id))?
        .map_err(|e| format!("item lookup failed: {e}"))?
        .ok_or_else(|| format!("no such library item {id}"))?;
    let path = entity
        .path
        .filter(|p| !p.is_empty())
        .ok_or_else(|| format!("item {id} has no media path"))?;
    Ok(path)
}

/// Executes `media-info` for a guest.
///
/// The reads are held to `deadline`, the guest call's.
///
/// # Errors
/// Unknown/pathless item, repository failure, or [`OUT_OF_TIME`], as the
/// guest-visible string.
pub fn media_info(
    cx: &Collaborators,
    deadline: std::time::Instant,
    item_id: &str,
) -> Result<crate::bindings::types::MediaTechnicalInfo, String> {
    let id: Uuid = item_id
        .parse()
        .map_err(|_| format!("item-id `{item_id}` is not a valid UUID"))?;
    let entity = block_on_until(cx, deadline, cx.library.get_item_by_id(id))?
        .map_err(|e| format!("item lookup failed: {e}"))?
        .ok_or_else(|| format!("no such library item {id}"))?;
    let streams = block_on_until(
        cx,
        deadline,
        cx.media_streams
            .get_media_streams(&ferrofin_traits::persistence::MediaStreamQuery {
                item_id: id,
                stream_type: None,
                index: None,
            }),
    )?
    .map_err(|e| format!("stream lookup failed: {e}"))?;
    // Stream-type discriminants per the DB mapping: 0 = Audio, 1 = Video.
    Ok(crate::bindings::types::MediaTechnicalInfo {
        duration_ticks: entity.run_time_ticks.unwrap_or(0),
        has_audio: streams.iter().any(|s| s.stream_type == 0),
        has_video: streams.iter().any(|s| s.stream_type == 1),
        container: entity
            .path
            .as_deref()
            .and_then(|p| std::path::Path::new(p).extension())
            .and_then(|e| e.to_str())
            .unwrap_or_default()
            .to_lowercase(),
    })
}

/// Executes `extract-audio` for a guest: caps the window, clamps the spec,
/// resolves the item, and decodes under the global analysis budget.
///
/// The permit wait and the decode are held to `deadline`, the guest call's.
///
/// # Errors
/// Cap violations, unknown items, decode failures, or [`OUT_OF_TIME`].
#[allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss
)] // tick↔second conversions: values are bounded (≤60 s windows) long before
// any cast, so precision/truncation cannot bite.
pub fn extract_audio(
    cx: &Collaborators,
    deadline: std::time::Instant,
    memory_limit_bytes: usize,
    window: &crate::bindings::types::AudioWindow,
) -> Result<crate::bindings::types::AudioChunk, String> {
    let duration_secs = window.duration_ticks as f64 / TICKS_PER_SECOND_F64;
    if !(0.0..=AUDIO_WINDOW_MAX_SECS).contains(&duration_secs) || duration_secs == 0.0 {
        return Err(format!(
            "audio window must be 0..{AUDIO_WINDOW_MAX_SECS} seconds (got {duration_secs:.1})"
        ));
    }
    let spec = ferrofin_traits::media_analysis::AudioSpec {
        sample_rate: window.spec.sample_rate.clamp(8_000, 48_000),
        channels: window.spec.channels.clamp(1, 2),
    };
    // Refuse windows whose decoded size cannot fit the byte budget (a
    // quarter of the plugin's memory limit) BEFORE decoding anything.
    let bytes_cap = memory_limit_bytes / 4;
    let decoded_bytes =
        (duration_secs * f64::from(spec.sample_rate) * f64::from(spec.channels) * 2.0) as usize;
    if decoded_bytes > bytes_cap {
        return Err(format!(
            "decoded window (~{decoded_bytes} bytes) exceeds the plugin's analysis budget ({bytes_cap} bytes) — request a shorter window or lower rate"
        ));
    }
    let path = resolve_media_path(cx, deadline, &window.item_id)?;
    let start_secs = (window.start_ticks.max(0)) as f64 / TICKS_PER_SECOND_F64;
    let samples = block_on_until(cx, deadline, async {
        let _permit = cx.analysis.acquire().await;
        cx.extractor
            .extract_audio(&path, start_secs, duration_secs, spec)
            .await
    })?
    .map_err(|e| format!("audio extraction failed: {e}"))?;
    Ok(crate::bindings::types::AudioChunk {
        spec: crate::bindings::types::AudioSpec {
            sample_rate: spec.sample_rate,
            channels: spec.channels,
        },
        start_ticks: window.start_ticks,
        samples,
    })
}

/// Executes `extract-frames` for a guest. The permit wait and the decode
/// are held to `deadline`, the guest call's.
///
/// # Errors
/// Cap violations, unknown items, decode failures, or [`OUT_OF_TIME`].
#[allow(clippy::cast_precision_loss, clippy::cast_possible_truncation)]
// tick↔second conversions on bounded timestamps.
pub fn extract_frames(
    cx: &Collaborators,
    deadline: std::time::Instant,
    request: &crate::bindings::types::FrameRequest,
) -> Result<Vec<crate::bindings::types::VideoFrame>, String> {
    if request.timestamps_ticks.is_empty() {
        return Ok(Vec::new());
    }
    if request.timestamps_ticks.len() > FRAMES_PER_CALL_MAX {
        return Err(format!(
            "at most {FRAMES_PER_CALL_MAX} frames per call (got {})",
            request.timestamps_ticks.len()
        ));
    }
    let max_dimension = request.max_dimension.clamp(16, FRAME_DIMENSION_MAX);
    let jpeg = matches!(request.format, crate::bindings::types::FrameFormat::Jpeg);
    let path = resolve_media_path(cx, deadline, &request.item_id)?;
    let timestamps: Vec<f64> = request
        .timestamps_ticks
        .iter()
        .map(|t| (*t).max(0) as f64 / TICKS_PER_SECOND_F64)
        .collect();
    let frames = block_on_until(cx, deadline, async {
        let _permit = cx.analysis.acquire().await;
        cx.extractor
            .extract_frames(&path, &timestamps, max_dimension, jpeg)
            .await
    })?
    .map_err(|e| format!("frame extraction failed: {e}"))?;
    Ok(frames
        .into_iter()
        .map(|f| crate::bindings::types::VideoFrame {
            ticks: (f.seconds * TICKS_PER_SECOND_F64) as i64,
            width: f.width,
            height: f.height,
            format: if f.jpeg {
                crate::bindings::types::FrameFormat::Jpeg
            } else {
                crate::bindings::types::FrameFormat::Gray8
            },
            data: f.data,
        })
        .collect())
}

/// Executes `extract-subtitle-track`. `size_cap` bounds the extracted
/// track (`FERROFIN_WASM_SUBTITLE_EXTRACT_MB`); the permit wait and the
/// decode are held to `deadline`, the guest call's.
///
/// # Errors
/// Unknown item, decode failure, an over-cap track, or [`OUT_OF_TIME`].
pub fn extract_subtitle_track(
    cx: &Collaborators,
    deadline: std::time::Instant,
    size_cap: usize,
    item_id: &str,
    stream_index: u32,
) -> Result<Vec<u8>, String> {
    let path = resolve_media_path(cx, deadline, item_id)?;
    let bytes = block_on_until(cx, deadline, async {
        let _permit = cx.analysis.acquire().await;
        cx.extractor.extract_subtitle(&path, stream_index).await
    })?
    .map_err(|e| format!("subtitle extraction failed: {e}"))?;
    if bytes.len() > size_cap {
        return Err(format!("extracted track exceeds the {size_cap}-byte cap"));
    }
    Ok(bytes)
}

/// The plugin key/value state caps — hardcoded abuse guards in the
/// manifest-cap tradition (state is for settings/cursors, not blobs).
const STATE_KEY_MAX: usize = 256;
/// Max bytes for one state value.
const STATE_VALUE_MAX: usize = 1024 * 1024;
/// Default max total logical bytes (keys + values) for one plugin's
/// state (`FERROFIN_WASM_STATE_LIMIT_MB` overrides).
pub const STATE_TOTAL_DEFAULT: usize = 8 * 1024 * 1024;

/// Hex-encodes a state value (values are stored as hex strings — a JSON
/// `Vec<u8>` would serialize as a number array, ~4× the logical size).
fn to_hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        let _ = write!(out, "{b:02x}");
    }
    out
}

/// Decodes a hex-encoded state value (`None` on malformed input).
fn from_hex(text: &str) -> Option<Vec<u8>> {
    if !text.len().is_multiple_of(2) {
        return None;
    }
    (0..text.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&text[i..i + 2], 16).ok())
        .collect()
}

/// Reads a plugin's state map from disk, with the CRC-32 of the bytes it
/// was parsed from; `None` when the file is missing, unreadable or corrupt,
/// which READS treat as empty. Writes go through [`read_state_for_write`]
/// instead.
fn read_state(path: &std::path::Path) -> Option<(std::collections::BTreeMap<String, String>, u32)> {
    let bytes = std::fs::read(path).ok()?;
    let map = serde_json::from_slice(&bytes).ok()?;
    Some((map, crc32fast::hash(&bytes)))
}

/// Reads the state map for a WRITE: only a genuinely-absent file may read
/// as empty — any other failure (permissions, fd exhaustion, torn write)
/// must ERROR, or a transient fault would silently wipe the plugin's
/// state on the rewrite and report success. `kept`, the map last read
/// from or written to the file, stands in for parsing it while the file
/// holds the bytes that map came from.
fn read_state_for_write(
    path: &std::path::Path,
    kept: Option<KeptState>,
) -> Result<std::collections::BTreeMap<String, String>, String> {
    match std::fs::read(path) {
        Ok(bytes) => {
            if let Some(kept) = kept
                && kept.crc == crc32fast::hash(&bytes)
            {
                return Ok(kept.map);
            }
            // A kept map that did not match was dropped with the `if let`,
            // so it and the parsed one are never held at once.
            serde_json::from_slice(&bytes)
                .map_err(|e| format!("plugin state file is corrupt; refusing to overwrite: {e}"))
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(std::collections::BTreeMap::new()),
        Err(e) => Err(format!("reading plugin state: {e}")),
    }
}

/// Executes `get-state` for a guest. A missing or corrupt state file reads
/// as empty. The parsed map is kept between calls and used while the file's
/// length, modified time and (on unix) inode are unchanged, so polling a key
/// costs a `stat`, not a read and parse of the whole file.
#[must_use]
pub fn get_state(path: Option<&std::path::Path>, key: &str) -> Option<Vec<u8>> {
    let path = path?;
    let slot = state_slot(path);
    let mut kept = slot
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let Some(stamp) = state_stamp(path) else {
        // Missing (an uninstall removes it), or no modified time to check a
        // kept map against: read it and keep nothing.
        *kept = None;
        return from_hex(read_state(path)?.0.get(key)?);
    };
    if kept.as_ref().is_none_or(|old| old.stamp != stamp) {
        // Drop the stale map first, so it and the new one are never held at
        // once. An unreadable or corrupt file is not kept: it reads as empty
        // now and is read again next time.
        *kept = None;
        *kept = read_state(path).map(|(map, crc)| KeptState { stamp, crc, map });
    }
    from_hex(kept.as_ref()?.map.get(key)?)
}

/// Executes `set-state` for a guest: `None` deletes; writes are atomic
/// (a temporary file of their own, renamed in), serialised with another
/// server on the same data directory (a lock file), and capped
/// (key/value/total).
///
/// # Errors
/// Cap violations or I/O failures, as the guest-visible string.
pub fn set_state(
    path: Option<&std::path::Path>,
    key: &str,
    value: Option<Vec<u8>>,
) -> Result<(), String> {
    set_state_capped(path, key, value, STATE_TOTAL_DEFAULT)
}

/// The stamp of the state file at `path`, without its change time (a write
/// stamps its temporary file before the rename, which moves it): what
/// [`get_state`] checks a kept map against before using it. `None` when the
/// file is missing or has no modified time.
///
/// A write made here replaces the kept map itself ([`set_state_capped`]), so
/// the stamp only has to notice the file changing elsewhere: a backup restore
/// rewrites it, an uninstall removes it, and while a rolling update runs two
/// servers the other one's `set-state` renames a new file over it, which the
/// inode tells apart even inside one modified-time tick.
fn state_stamp(path: &Path) -> Option<FileStamp> {
    let meta = std::fs::metadata(path).ok()?;
    meta.modified().is_ok().then(|| FileStamp::of(&meta))
}

/// A state map as read from, or last written to, the file with `stamp`.
struct KeptState {
    stamp: FileStamp,
    /// The CRC-32 of the file bytes `map` was parsed from or serialised to.
    /// A write builds on `map` only while the file's bytes have this CRC (an
    /// equal CRC is taken as equal bytes), so it still sees a change the
    /// stamp cannot show.
    crc: u32,
    map: std::collections::BTreeMap<String, String>,
}

/// One state file's lock, taken by its reads and writes alike, guarding the
/// map last read or written there.
type StateSlot = Arc<std::sync::Mutex<Option<KeptState>>>;

type StateSlots = std::collections::HashMap<std::path::PathBuf, StateSlot>;

/// The slot for the state file at `path`. Slots live as long as the
/// process, one per state path (one per plugin), so each plugin keeps about
/// the size of its state file in memory, plus per-entry overhead; a removed
/// plugin's map stays until the process exits or its path is read again.
/// Reads take the slot's lock too: a read racing a write cannot keep the
/// older map after the write replaced it, which the stamp alone cannot tell
/// apart when both files have the same length, modified time and inode (a
/// freed inode number can be reused).
fn state_slot(path: &Path) -> StateSlot {
    static SLOTS: std::sync::OnceLock<std::sync::Mutex<StateSlots>> = std::sync::OnceLock::new();
    let mut slots = SLOTS
        .get_or_init(|| std::sync::Mutex::new(StateSlots::new()))
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some(slot) = slots.get(path) {
        return Arc::clone(slot);
    }
    let slot = StateSlot::default();
    slots.insert(path.to_path_buf(), Arc::clone(&slot));
    slot
}

/// [`set_state`] with an explicit total cap (the host passes the
/// operator-configured limit; the default wrapper serves tests/tools).
///
/// # Errors
/// Cap violations or I/O failures, as the guest-visible string.
pub fn set_state_capped(
    path: Option<&std::path::Path>,
    key: &str,
    value: Option<Vec<u8>>,
    total_cap: usize,
) -> Result<(), String> {
    let path = path.ok_or("state is not available in this context")?;
    let slot = state_slot(path);
    let mut kept = slot
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    // The slot serialises this process's writers; the lock file, another
    // server's on the same data directory too (a rolling update runs two).
    let _other_servers = lock_state_file(path);
    let map = state_after_set(path, &mut kept, key, value, total_cap)?;
    let bytes = serde_json::to_vec(&map).map_err(|e| format!("serialize state: {e}"))?;
    let crc = crc32fast::hash(&bytes);
    let mut written = None;
    // A temporary file of this write's own, renamed over the state file.
    ferrofin_util::file_helper::atomic_write_with(path, |file| {
        use std::io::Write as _;
        file.write_all(&bytes)?;
        // Stamped before the rename, which keeps length, modified time and
        // inode: the stamp is this write's file even if a server without the
        // lock file (an older version) renames its own over it straight after.
        written = file.metadata().ok();
        Ok(())
    })
    .map_err(|e| format!("write state: {e}"))?;
    // Keep what was just written: the next read or write needs no parse, and a
    // rewrite inside one modified-time tick cannot pass for the old file.
    *kept = written
        .filter(|meta| meta.modified().is_ok())
        .map(|meta| KeptState {
            stamp: FileStamp::of(&meta),
            crc,
            map,
        });
    Ok(())
}

/// Locks `{id}.state.lock` beside the state file at `path` for one write,
/// released when the returned file drops. `None` when the lock cannot be
/// taken (a filesystem without `flock`): the write goes ahead under the
/// in-process lock alone, so a plugin's state never stops saving over it.
fn lock_state_file(path: &Path) -> Option<std::fs::File> {
    static WARNED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    let lock = path.with_extension("lock");
    let taken = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(&lock)
        .and_then(|file| file.lock().map(|()| file));
    match taken {
        Ok(file) => Some(file),
        Err(error) if !WARNED.swap(true, std::sync::atomic::Ordering::Relaxed) => {
            tracing::warn!(
                path = %lock.display(),
                %error,
                "cannot lock a plugin state file; its writes are not serialised with \
                 another server sharing this data directory"
            );
            None
        }
        Err(error) => {
            debug!(path = %lock.display(), %error, "cannot lock a plugin state file");
            None
        }
    }
}

/// The would-be state map after setting `key` to `value`, refused at the
/// same caps as [`set_state_capped`] — WITHOUT writing. `create-collection`
/// pre-flights its ledger append through this, so a cap refusal happens
/// before the collection exists rather than after (which would orphan an
/// unowned, unmanageable collection). Past the key and value caps it takes
/// the map kept for the file out of `kept` (the pre-flight, which holds no
/// slot lock, passes none), so a write refused at the total cap or failing
/// on disk keeps nothing and the next call reads the file.
fn state_after_set(
    path: &std::path::Path,
    kept: &mut Option<KeptState>,
    key: &str,
    value: Option<Vec<u8>>,
    total_cap: usize,
) -> Result<std::collections::BTreeMap<String, String>, String> {
    if key.len() > STATE_KEY_MAX {
        return Err(format!("state key exceeds {STATE_KEY_MAX} bytes"));
    }
    if let Some(v) = &value
        && v.len() > STATE_VALUE_MAX
    {
        return Err(format!("state value exceeds {STATE_VALUE_MAX} bytes"));
    }
    let mut map = read_state_for_write(path, kept.take())?;
    match value {
        Some(v) => {
            map.insert(key.to_owned(), to_hex(&v));
        }
        None => {
            map.remove(key);
        }
    }
    // Logical size: hex stores two chars per byte.
    let total: usize = map.iter().map(|(k, v)| k.len() + v.len() / 2).sum();
    if total > total_cap {
        return Err(format!(
            "plugin state would exceed {total_cap} bytes in total"
        ));
    }
    Ok(map)
}

/// Cap on collection membership operations per call.
const COLLECTION_IDS_MAX: usize = 1000;
/// Cap on a created collection's name — the one guest string in the write
/// family that had no bound (same abuse-guard size as state keys).
const COLLECTION_NAME_MAX: usize = 256;
/// The host-reserved state key listing collection ids a plugin owns.
const OWNED_COLLECTIONS_KEY: &str = "host:collections";

fn parse_uuid(what: &str, raw: &str) -> Result<Uuid, String> {
    raw.parse()
        .map_err(|_| format!("{what} `{raw}` is not a valid UUID"))
}

/// Executes `set-user-data` — the strongest write a plugin has; logged at
/// debug with the plugin named, and counted in the guest call's info line
/// ([`HostState::log_user_data_writes`](crate::bindings::HostState::log_user_data_writes);
/// see the WIT trust note).
///
/// # Errors
/// Invalid ids or a manager failure, as the guest-visible string.
pub fn set_user_data(
    cx: &Collaborators,
    plugin_name: &str,
    user_id: &str,
    item_id: &str,
    update: &crate::bindings::types::UserDataUpdate,
) -> Result<(), String> {
    let uid = parse_uuid("user-id", user_id)?;
    let iid = parse_uuid("item-id", item_id)?;
    tracing::debug!(
        plugin = plugin_name,
        user_id = %uid,
        item_id = %iid,
        played = ?update.played,
        favorite = ?update.favorite,
        position = ?update.playback_position_ticks,
        "wasm plugin writes user data"
    );
    let dto = ferrofin_model::dto::UpdateUserItemDataDto {
        played: update.played,
        is_favorite: update.favorite,
        playback_position_ticks: update.playback_position_ticks,
        ..Default::default()
    };
    cx.handle
        .block_on(cx.user_data.save_user_data(uid, iid, &dto))
        .map_err(|e| format!("user-data write failed: {e}"))
}

/// Executes `write-lyrics`. `size_cap` bounds the payload
/// (`FERROFIN_WASM_WRITE_CONTENT_MB` — settings-class writes, not media).
///
/// # Errors
/// Cap/format violations or a manager failure.
pub fn write_lyrics(
    cx: &Collaborators,
    size_cap: usize,
    item_id: &str,
    format: &str,
    content: &[u8],
) -> Result<(), String> {
    if content.len() > size_cap {
        return Err(format!("lyrics exceed the {size_cap}-byte cap"));
    }
    let iid = parse_uuid("item-id", item_id)?;
    let text = std::str::from_utf8(content).map_err(|_| "lyrics must be UTF-8".to_owned())?;
    cx.handle
        .block_on(cx.lyrics.save_lyric(iid, format, text.as_bytes()))
        .map(|_| ())
        .map_err(|e| format!("lyric write failed: {e}"))
}

/// Executes `write-subtitles`. `size_cap` bounds the payload
/// (`FERROFIN_WASM_WRITE_CONTENT_MB`). The save records no stream, so the
/// item's refresh is queued after it, as the subtitle upload route does: its
/// probe records the file. A refresh that cannot be queued is logged and the
/// write still succeeds: the file is saved, and the next scan records it.
///
/// # Errors
/// Cap violations or a failed save.
pub fn write_subtitles(
    cx: &Collaborators,
    size_cap: usize,
    item_id: &str,
    language: &str,
    format: &str,
    content: &[u8],
) -> Result<(), String> {
    if content.len() > size_cap {
        return Err(format!("subtitles exceed the {size_cap}-byte cap"));
    }
    let iid = parse_uuid("item-id", item_id)?;
    let response = ferrofin_traits::subtitles::SubtitleResponse {
        language: language.to_owned(),
        format: format.to_owned(),
        is_forced: false,
        is_hearing_impaired: false,
        content: content.to_vec(),
    };
    cx.handle
        .block_on(cx.subtitles.upload_subtitle(iid, &response))
        .map_err(|e| format!("subtitle write failed: {e}"))?;
    // A retry after a saved file would write a second one (`{name}.0.srt`).
    let queued = cx.handle.block_on(async {
        match cx.library.get_item_by_id(iid).await? {
            Some(item) => {
                let options = ferrofin_traits::providers::MetadataRefreshOptions::default();
                cx.library.queue_item_refresh(&item, &options).await
            }
            None => Ok(()),
        }
    });
    if let Err(error) = queued {
        tracing::warn!(item_id = %iid, %error, "subtitle saved, but its item refresh was not queued");
    }
    Ok(())
}

/// The plugin's owned-collection ledger (host-reserved state).
fn owned_collections(state_path: Option<&std::path::Path>) -> Vec<String> {
    state_path
        .and_then(|p| get_state(Some(p), OWNED_COLLECTIONS_KEY))
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}

/// Executes `create-collection` (plugin-owned; recorded in the ledger).
///
/// # Errors
/// Cap violations, missing state, or a manager failure.
pub fn create_collection(
    cx: &Collaborators,
    state_path: Option<&std::path::Path>,
    total_cap: usize,
    name: &str,
    item_ids: &[String],
) -> Result<String, String> {
    if item_ids.len() > COLLECTION_IDS_MAX {
        return Err(format!("at most {COLLECTION_IDS_MAX} items per call"));
    }
    if name.len() > COLLECTION_NAME_MAX {
        return Err(format!(
            "collection name exceeds {COLLECTION_NAME_MAX} bytes"
        ));
    }
    let ids: Vec<Uuid> = item_ids
        .iter()
        .map(|s| parse_uuid("item id", s))
        .collect::<Result<_, _>>()?;
    // Pre-flight the ledger append with a same-size placeholder (every
    // canonical UUID renders to 36 chars), so a refusal — no state in this
    // context, or the state cap — happens BEFORE the collection exists.
    let p = state_path.ok_or("state is not available in this context")?;
    let mut prospective = owned_collections(state_path);
    prospective.push(Uuid::nil().to_string());
    let bytes = serde_json::to_vec(&prospective).map_err(|e| format!("ledger: {e}"))?;
    state_after_set(p, &mut None, OWNED_COLLECTIONS_KEY, Some(bytes), total_cap)?;
    let options = ferrofin_traits::collections::CollectionCreationOptions {
        name: name.to_owned(),
        parent_id: None,
        is_locked: false,
        item_id_list: ids,
        user_ids: Vec::new(),
    };
    let entity = cx
        .handle
        .block_on(cx.collections.create_collection(&options))
        .map_err(|e| format!("collection create failed: {e}"))?;
    let id = Uuid::parse_str(&entity.id)
        .map(|u| u.to_string())
        .unwrap_or(entity.id);
    let mut owned = owned_collections(state_path);
    owned.push(id.clone());
    let bytes = serde_json::to_vec(&owned).map_err(|e| format!("ledger: {e}"))?;
    set_state_capped(state_path, OWNED_COLLECTIONS_KEY, Some(bytes), total_cap)?;
    Ok(id)
}

/// Executes `update-collection` — refused for collections the plugin does
/// not own (the ledger is host-reserved state a guest cannot edit).
///
/// # Errors
/// Ownership/cap violations or a manager failure.
pub fn update_collection(
    cx: &Collaborators,
    state_path: Option<&std::path::Path>,
    collection_id: &str,
    add: &[String],
    remove: &[String],
) -> Result<(), String> {
    if add.len() > COLLECTION_IDS_MAX || remove.len() > COLLECTION_IDS_MAX {
        return Err(format!("at most {COLLECTION_IDS_MAX} items per call"));
    }
    let cid = parse_uuid("collection-id", collection_id)?;
    // Compare the canonical rendering, not the raw guest string, so a
    // valid-but-unhyphenated UUID is not spuriously refused (the ledger
    // stores canonical ids).
    let canonical = cid.to_string();
    if !owned_collections(state_path)
        .iter()
        .any(|c| c.eq_ignore_ascii_case(&canonical))
    {
        return Err(format!(
            "collection {collection_id} is not owned by this plugin — plugins may only \
modify collections they created"
        ));
    }
    let to_uuid = |v: &[String]| -> Result<Vec<Uuid>, String> {
        v.iter().map(|s| parse_uuid("item id", s)).collect()
    };
    let add = to_uuid(add)?;
    let remove = to_uuid(remove)?;
    if !add.is_empty() {
        cx.handle
            .block_on(cx.collections.add_to_collection(cid, &add))
            .map_err(|e| format!("collection add failed: {e}"))?;
    }
    if !remove.is_empty() {
        cx.handle
            .block_on(cx.collections.remove_from_collection(cid, &remove))
            .map_err(|e| format!("collection remove failed: {e}"))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::io::{Read as _, Write as _};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    use super::{EgressPolicy, GuestHttp, http_fetch, http_post_json, merge_private_http_policy};
    use crate::bindings::types::HttpRequest;
    use uuid::Uuid;

    #[test]
    fn catalog_cookies_are_get_only_and_origin_bound() {
        let data = br#"{"httpCredentials":{
            "javdb_cookie":{"origin":"https://javdb.com","token":"sid=one;lang=cn"},
            "theporndb":{"origin":"https://api.theporndb.net","token":"test-only"}
        }}"#;
        let db = reqwest::Url::parse("https://javdb.com/search").unwrap();
        let api = reqwest::Url::parse("https://api.theporndb.net/jav").unwrap();
        assert_eq!(
            super::get_credential_header(data, &db, "javdb_cookie").unwrap(),
            ("Cookie".into(), "sid=one; lang=cn".into())
        );
        assert_eq!(
            super::get_credential_header(data, &api, "theporndb").unwrap(),
            ("Authorization".into(), "Bearer test-only".into())
        );
        assert!(super::get_credential_header(data, &api, "javdb_cookie").is_err());
        assert!(super::get_credential_header(data, &db, "theporndb").is_err());
        assert!(super::bearer_token(data, &db, "javdb_cookie").is_err());
    }

    #[test]
    fn default_catalog_headers_apply_per_host_requirements() {
        let tpdb = reqwest::Url::parse("https://api.theporndb.net/jav").unwrap();
        let bus = reqwest::Url::parse("https://www.javbus.com/SSIS-001").unwrap();
        let mgs = reqwest::Url::parse("https://www.mgstage.com/product/product_detail/SIRO-4500/")
            .unwrap();
        let xhs = reqwest::Url::parse("https://xchina.co/video/6ae1be5bb1940").unwrap();
        let other = reqwest::Url::parse("https://www.jav321.com/").unwrap();
        assert_eq!(
            super::default_catalog_headers(&tpdb),
            vec![("Accept".into(), "application/json".into())]
        );
        assert_eq!(
            super::default_catalog_headers(&bus),
            vec![("Cookie".into(), "dv=1".into())]
        );
        assert_eq!(
            super::default_catalog_headers(&mgs),
            vec![("Cookie".into(), "adc=1".into())]
        );
        assert_eq!(
            super::default_catalog_headers(&xhs),
            vec![("Referer".into(), "https://xchina.co/".into())]
        );
        assert_eq!(super::default_catalog_headers(&other), Vec::new());
    }

    #[test]
    fn javdb_cooldown_is_shared_and_respects_deadlines() {
        let http = GuestHttp::new(Duration::from_secs(30)).unwrap();
        let other = http.clone();
        let start = std::time::Instant::now();
        let deadline = start + Duration::from_secs(3);
        http.wait_for_javdb(deadline).unwrap();
        assert!(other.wait_for_javdb(deadline).is_err());
        assert!(other.javdb_next.lock().unwrap().unwrap() >= start + Duration::from_secs(10));
    }

    #[test]
    fn catalog_redirect_stays_on_original_https_origin() {
        let url = reqwest::Url::parse("https://www.javlibrary.com/cn/").unwrap();
        let redirect = |location: &str| super::HttpResponse {
            status: 302,
            headers: vec![("Location".into(), location.into())],
            body: Vec::new(),
        };
        assert!(super::same_origin_redirect(&url, &redirect("./?v=abc")).is_ok());
        assert!(super::same_origin_redirect(&url, &redirect("//other.example/")).is_err());
    }

    #[test]
    fn exact_origins_and_private_credentials_are_independent_grants() {
        use crate::bindings::metadata_v2::metadata_v2::HttpOriginGrant;
        let grant = |origin: &str| HttpOriginGrant {
            origin: origin.into(),
            credential_ids: vec!["catalog".into()],
        };
        for bad in [
            "https://*.example.org",
            "https://u:p@example.org",
            "https://example.org/path",
            "https://example.org?token=foo",
            "http://example.org",
            "file:///",
        ] {
            assert!(EgressPolicy::from_origins(&[grant(bad)]).is_err(), "{bad}");
        }
        let policy = EgressPolicy::from_origins(&[grant("https://EXAMPLE.org:443")]).unwrap();
        let target = reqwest::Url::parse("https://example.org/metadata").unwrap();
        policy.check_origin(&target, Some("catalog")).unwrap();
        assert!(policy.check_origin(&target, Some("other")).is_err());
        let data =
            br#"{"httpCredentials":{"catalog":{"origin":"https://example.org","token":"opaque"}}}"#;
        assert_eq!(
            super::bearer_token(data, &target, "catalog").unwrap(),
            "Bearer opaque"
        );
        for bad in [
            "http://example.org",
            "https://example.org:444",
            "https://sub.example.org",
        ] {
            let url = reqwest::Url::parse(bad).unwrap();
            assert!(policy.check_origin(&url, Some("catalog")).is_err());
            assert!(super::bearer_token(data, &url, "catalog").is_err());
        }
        let url = reqwest::Url::parse("https://user:pass@example.org").unwrap();
        assert!(policy.check_origin(&url, None).is_err());
    }

    #[test]
    fn admin_origins_join_static_origins_and_revoked_origins_only_block_fallback() {
        use crate::bindings::metadata_v2::metadata_v2::HttpOriginGrant;
        let plugin = Uuid::from_u128(0x1234);
        let directory = tempfile::tempdir().unwrap();
        let private_dir = directory.path().join(plugin.to_string());
        std::fs::create_dir_all(&private_dir).unwrap();
        std::fs::write(
            private_dir.join("private.json"),
            br#"{
                "httpOrigins":[{"origin":"https://api.example:443","credentialIds":["metatube"]}],
                "httpCredentials":{"metatube":{"origin":"https://api.example","token":"private-token"}},
                "httpOriginHistory":["https://revoked.example"]
            }"#,
        )
        .unwrap();
        let static_policy = EgressPolicy::from_origins(&[HttpOriginGrant {
            origin: "https://static.example".into(),
            credential_ids: vec![],
        }])
        .unwrap();
        let policy =
            merge_private_http_policy(static_policy, Some(directory.path()), plugin).unwrap();
        policy
            .check_origin(
                &reqwest::Url::parse("https://api.example/post").unwrap(),
                Some("metatube"),
            )
            .expect("approved credential binding");
        policy
            .check_origin(
                &reqwest::Url::parse("https://static.example/lookup").unwrap(),
                None,
            )
            .expect("static guest declaration remains active");
        let revoked = reqwest::Url::parse("https://revoked.example/post").unwrap();
        assert!(policy.claims_origin(&revoked));
        assert!(
            policy.check_origin(&revoked, None).is_err(),
            "history is not egress"
        );
        assert!(
            policy
                .check_origin(
                    &reqwest::Url::parse("https://api.example:444/post").unwrap(),
                    Some("metatube")
                )
                .is_err()
        );

        std::fs::write(
            private_dir.join("private.json"),
            br#"{"httpOrigins":[{"origin":"https://api.example","credentialIds":["metatube"]}],
                "httpCredentials":{"metatube":{"origin":"https://other.example","token":"private-token"}}}"#,
        )
        .unwrap();
        let static_policy = EgressPolicy::from_origins(&[]).unwrap();
        assert!(merge_private_http_policy(static_policy, Some(directory.path()), plugin).is_err());
    }

    #[test]
    fn post_json_sets_only_host_owned_headers_and_enforces_bounds_and_origin() {
        use crate::bindings::metadata_v2::metadata_v2::HttpOriginGrant;
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let policy = EgressPolicy::from_origins(&[HttpOriginGrant {
            origin: origin.clone(),
            credential_ids: vec![],
        }])
        .unwrap();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut request = Vec::new();
            let mut chunk = [0_u8; 1024];
            loop {
                let count = stream.read(&mut chunk).unwrap();
                if count == 0 {
                    break;
                }
                request.extend_from_slice(&chunk[..count]);
                let text = String::from_utf8_lossy(&request);
                let Some(header_end) = text.find("\r\n\r\n") else {
                    continue;
                };
                let content_length = text[..header_end]
                    .lines()
                    .find_map(|line| {
                        let (name, value) = line.split_once(':')?;
                        name.eq_ignore_ascii_case("content-length")
                            .then(|| value.trim().parse::<usize>().ok())
                            .flatten()
                    })
                    .unwrap_or_default();
                if request.len() >= header_end + 4 + content_length {
                    break;
                }
            }
            let request = String::from_utf8_lossy(&request).to_ascii_lowercase();
            assert!(request.starts_with("post / "), "{request}");
            assert!(
                request.contains("content-type: application/json"),
                "{request}"
            );
            assert!(!request.contains("authorization:"), "{request}");
            assert!(request.ends_with("{}"), "{request}");
            stream
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok")
                .unwrap();
        });
        let client = GuestHttp::with_policy(Duration::from_secs(3), |_| false, None).unwrap();
        let response = http_post_json(
            &client,
            "test",
            1024,
            true,
            &policy,
            Duration::from_secs(3),
            origin,
            None,
            b"{}".to_vec(),
        )
        .unwrap();
        assert_eq!(response.body, b"ok");
        server.join().unwrap();

        assert!(
            http_post_json(
                &client,
                "test",
                1,
                true,
                &policy,
                Duration::from_secs(3),
                "http://127.0.0.1:9/".into(),
                None,
                b"{}".to_vec(),
            )
            .unwrap_err()
            .contains("body exceeds")
        );
        assert!(
            http_post_json(
                &client,
                "test",
                1024,
                true,
                &policy,
                Duration::from_secs(3),
                "http://127.0.0.1:9/".into(),
                None,
                b"{}".to_vec(),
            )
            .unwrap_err()
            .contains("undeclared HTTP origin")
        );
    }

    #[test]
    fn no_authorization_is_forwarded_on_redirect_even_with_private_http_enabled() {
        use crate::bindings::metadata_v2::metadata_v2::HttpOriginGrant;
        let origin = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let other = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", origin.local_addr().unwrap());
        let redirected = format!("http://{}", other.local_addr().unwrap());
        let policy = EgressPolicy::from_origins(&[HttpOriginGrant {
            origin: base.clone(),
            credential_ids: vec![],
        }])
        .unwrap();
        let location = redirected.clone();
        let server = std::thread::spawn(move || {
            let mut conn = origin.accept().unwrap().0;
            let mut buf = [0; 4096];
            let count = conn.read(&mut buf).unwrap();
            assert!(
                String::from_utf8_lossy(&buf[..count])
                    .to_lowercase()
                    .contains("authorization: bearer test")
            );
            write!(conn, "HTTP/1.1 302 Found\r\nLocation: {location}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").unwrap();
        });
        let client = GuestHttp::new(Duration::from_secs(3)).unwrap();
        let mut request = get(base);
        request
            .headers
            .push(("Authorization".into(), "Bearer test".into()));
        let response = http_fetch(
            &client,
            "test",
            1024,
            true,
            &policy,
            Duration::from_secs(3),
            &request,
        )
        .unwrap();
        assert_eq!(response.status, 302);
        server.join().unwrap();
        request.url = redirected;
        assert!(
            http_fetch(
                &client,
                "test",
                1024,
                true,
                &policy,
                Duration::from_secs(3),
                &request
            )
            .unwrap_err()
            .contains("undeclared")
        );
        other.set_nonblocking(true).unwrap();
        assert_eq!(
            other.accept().unwrap_err().kind(),
            std::io::ErrorKind::WouldBlock
        );
    }

    /// A listener on `127.0.0.1`, and a socket that holds the same port on
    /// `::1` (gl-1522; `ferrofin-providers`' `mock_http::loopback_listener`).
    /// Keep the socket as long as the listener.
    ///
    /// A client given `localhost` tries `::1` first. The held port is bound and
    /// never listening, so it refuses that connection at once, and the client
    /// goes on to `127.0.0.1`. A free port there could be another test
    /// process's listener, or a host service that listens on IPv6 only, and
    /// that one would get the request instead.
    ///
    /// The hold is exclusive only while its socket does not set
    /// `SO_REUSEADDR`, which a `TcpSocket` does not. The socket is `None` on a
    /// host with no IPv6 loopback, where no listener can take the port either.
    fn loopback_listener() -> (std::net::TcpListener, Option<tokio::net::TcpSocket>) {
        loop {
            let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
            let port = listener.local_addr().expect("addr").port();
            let Ok(held) = tokio::net::TcpSocket::new_v6() else {
                return (listener, None);
            };
            match held.bind((std::net::Ipv6Addr::LOCALHOST, port).into()) {
                Ok(()) => return (listener, Some(held)),
                // Already taken on `::1`: take another port.
                Err(error) if error.kind() == std::io::ErrorKind::AddrInUse => {}
                Err(_) => return (listener, None),
            }
        }
    }

    /// A loopback HTTP/1.1 server that keeps connections open and answers
    /// every request `200 ok`. Returns its port, how many connections it has
    /// accepted, and its port's hold on `::1` ([`loopback_listener`]), which
    /// the caller keeps while it fetches.
    fn keep_alive_server() -> (u16, Arc<AtomicUsize>, Option<tokio::net::TcpSocket>) {
        let (listener, ipv6) = loopback_listener();
        let port = listener.local_addr().expect("addr").port();
        let accepted = Arc::new(AtomicUsize::new(0));
        let counter = Arc::clone(&accepted);
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { break };
                counter.fetch_add(1, Ordering::SeqCst);
                std::thread::spawn(move || {
                    let mut pending = Vec::new();
                    let mut chunk = [0_u8; 4096];
                    loop {
                        let Ok(read) = stream.read(&mut chunk) else {
                            return;
                        };
                        if read == 0 {
                            return;
                        }
                        pending.extend_from_slice(&chunk[..read]);
                        while let Some(end) = pending.windows(4).position(|w| w == b"\r\n\r\n") {
                            pending.drain(..end + 4);
                            if stream
                                .write_all(b"HTTP/1.1 200 OK\r\ncontent-length: 2\r\n\r\nok")
                                .is_err()
                            {
                                return;
                            }
                        }
                    }
                });
            }
        });
        (port, accepted, ipv6)
    }

    fn get(url: String) -> HttpRequest {
        HttpRequest {
            method: "GET".to_owned(),
            url,
            headers: Vec::new(),
            body: None,
        }
    }

    struct StaticFixture;

    impl super::GuestHttpFixture for StaticFixture {
        fn respond(
            &self,
            method: &str,
            url: &str,
            _headers: &[(String, String)],
            _body: Option<&[u8]>,
        ) -> Result<super::GuestHttpFixtureResponse, String> {
            assert_eq!(method, "GET");
            assert_eq!(url, "https://fixture.invalid/v1/movies/search");
            Ok(super::GuestHttpFixtureResponse {
                status: 200,
                headers: Vec::new(),
                body: b"ok".to_vec(),
            })
        }
    }

    #[test]
    fn fixture_client_never_resolves_through_a_proxied_transport() {
        use crate::bindings::metadata_v2::metadata_v2::HttpOriginGrant;
        let client = GuestHttp::with_fixture(Duration::from_secs(3), Arc::new(StaticFixture))
            .expect("fixture client");
        assert!(
            client.proxied.is_none(),
            "a fixture must not select the proxied path and resolve a test hostname first"
        );
        let policy = EgressPolicy::from_origins(&[HttpOriginGrant {
            origin: "https://fixture.invalid".to_owned(),
            credential_ids: Vec::new(),
        }])
        .unwrap();
        let response = http_fetch(
            &client,
            "test-plugin",
            1024,
            false,
            &policy,
            Duration::from_secs(3),
            &get("https://fixture.invalid/v1/movies/search".to_owned()),
        )
        .expect("the fixture replaces transport after policy checks");
        assert_eq!(response.status, 200);
        assert_eq!(response.body, b"ok");
    }

    /// The point of the shared vetted client: hostname fetches under the
    /// private-address policy reuse a pooled connection instead of building a
    /// client (and a connection) per call. The address test is relaxed here so
    /// the vetted client may reach the loopback server; everything else is
    /// the production path.
    #[test]
    fn vetted_fetches_to_one_host_share_a_connection() {
        let (port, accepted, _ipv6) = keep_alive_server();
        let http =
            GuestHttp::with_policy(Duration::from_secs(5), |_| false, None).expect("clients");
        let egress = EgressPolicy::parse(&["localhost".to_owned()]);
        for path in ["first", "second"] {
            let response = http_fetch(
                &http,
                "test-plugin",
                1024,
                false,
                &egress,
                Duration::from_secs(5),
                &get(format!("http://localhost:{port}/{path}")),
            )
            .expect("fetch");
            assert_eq!(response.body, b"ok");
        }
        assert_eq!(
            accepted.load(Ordering::SeqCst),
            1,
            "the second fetch reuses the first one's connection"
        );
    }

    /// With a proxy configured, hostname fetches under the policy go through
    /// one client too, so the second reuses the first's connection instead of
    /// building a client per call; each is still vetted first. (No proxy is set
    /// in the test's environment, so the client reaches the host directly, as
    /// one the proxy settings do not cover, and its resolver vets it.)
    #[test]
    fn proxied_fetches_to_one_host_share_a_connection() {
        let (port, accepted, _ipv6) = keep_alive_server();
        let http = GuestHttp::with_policy(Duration::from_secs(5), |_| false, Some(Vec::new()))
            .expect("clients");
        let egress = EgressPolicy::parse(&["localhost".to_owned()]);
        for path in ["first", "second"] {
            let response = http_fetch(
                &http,
                "test-plugin",
                1024,
                false,
                &egress,
                Duration::from_secs(5),
                &get(format!("http://localhost:{port}/{path}")),
            )
            .expect("fetch");
            assert_eq!(response.body, b"ok");
        }
        assert_eq!(
            accepted.load(Ordering::SeqCst),
            1,
            "the second fetch reuses the first one's connection"
        );
    }

    /// gl-1795: the proxied client vets every name it resolves itself (a host
    /// it reaches directly) at connect, so nothing is kept per host the guest
    /// names: a loopback name is refused, and nothing is sent. (No proxy is
    /// set in the test's environment, so the client reaches `localhost`
    /// directly.)
    #[test]
    fn the_proxied_client_vets_a_name_it_connects_to() {
        let (port, accepted, _ipv6) = keep_alive_server();
        let http = GuestHttp::with_policy(
            Duration::from_secs(5),
            super::is_private_address,
            Some(Vec::new()),
        )
        .expect("clients");
        let proxied = http.proxied.as_ref().expect("a proxied client");
        let error = proxied
            .get(format!("http://localhost:{port}/x"))
            .send()
            .expect_err("a loopback name is refused");
        let text = super::request_failure(&error, "test-plugin");
        assert!(
            text.starts_with("destination `localhost` resolves to the private/loopback address"),
            "{text}"
        );
        assert_eq!(accepted.load(Ordering::SeqCst), 0);
    }

    /// A proxy whose own name does not resolve, or is refused because the
    /// proxied resolver was not told it is the proxy's, fails the request with
    /// the transport error: the proxy's name, which the guest never chose, is
    /// not told to it.
    #[test]
    fn a_proxy_that_fails_is_not_named_to_the_guest() {
        for (proxy, exempt) in [
            (
                "http://proxy.invalid:3128",
                vec!["proxy.invalid".to_owned()],
            ),
            ("http://localhost:9", Vec::new()),
        ] {
            let client = reqwest::blocking::Client::builder()
                .proxy(reqwest::Proxy::all(proxy).expect("proxy"))
                .dns_resolver(Arc::new(super::PublicOnlyResolver::except_proxies(
                    Arc::new(super::is_private_address as fn(std::net::IpAddr) -> bool),
                    exempt,
                )))
                .build()
                .expect("client");
            let error = client
                .get("http://example.test/")
                .send()
                .expect_err("the proxy fails");
            let text = super::request_failure(&error, "test-plugin");
            assert!(
                text.starts_with("request failed:")
                    && !text.contains("proxy.invalid")
                    && !text.contains("localhost"),
                "{proxy}: {text}"
            );
        }
    }

    /// With a proxy configured, the proxy would resolve a hostname out of the
    /// resolver's sight, so it is vetted before anything is sent.
    #[test]
    fn a_proxied_hostname_is_vetted_before_sending() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
        listener.set_nonblocking(true).expect("nonblocking");
        let port = listener.local_addr().expect("addr").port();
        let http = GuestHttp::with_policy(
            Duration::from_secs(5),
            super::is_private_address,
            Some(Vec::new()),
        )
        .expect("clients");
        let err = http_fetch(
            &http,
            "untrusted-plugin",
            1024,
            false,
            &EgressPolicy::parse(&["localhost".to_owned()]),
            Duration::from_secs(5),
            &get(format!("http://localhost:{port}/x")),
        )
        .expect_err("refused");
        assert!(
            err.contains("destination `localhost` resolves to the private/loopback address")
                && err.contains("FERROFIN_WASM_PRIVATE_HTTP_ALLOW"),
            "got: {err}"
        );
        assert!(
            matches!(listener.accept(), Err(e) if e.kind() == std::io::ErrorKind::WouldBlock),
            "nothing was sent"
        );
    }

    /// Puts `key` into the map kept for `path` and nowhere else, so a write
    /// that builds on the kept map shows it and one that parses the file
    /// does not.
    fn mark_kept_map(path: &std::path::Path, key: &str) {
        super::state_slot(path)
            .lock()
            .expect("slot")
            .as_mut()
            .expect("a kept map")
            .map
            .insert(key.to_owned(), "6b".to_owned());
    }

    fn read(path: &std::path::Path) -> String {
        std::fs::read_to_string(path).expect("read")
    }

    /// A `set-state` builds on the map kept for the file while the file
    /// holds the bytes that map came from, instead of reading and parsing
    /// the whole file again: for a map a write just made, and for one a
    /// `get-state` read from the file.
    #[test]
    fn set_state_builds_on_the_kept_map_while_the_file_is_unchanged() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("plugin.state.json");
        super::set_state(Some(&path), "a", Some(b"1".to_vec())).expect("set a");
        mark_kept_map(&path, "kept");
        super::set_state(Some(&path), "b", Some(b"2".to_vec())).expect("set b");
        assert_eq!(read(&path), r#"{"a":"31","b":"32","kept":"6b"}"#);

        std::fs::write(&path, br#"{"c":"33"}"#).expect("rewrite");
        assert_eq!(super::get_state(Some(&path), "c"), Some(b"3".to_vec()));
        mark_kept_map(&path, "kept");
        super::set_state(Some(&path), "d", Some(b"4".to_vec())).expect("set d");
        assert_eq!(read(&path), r#"{"c":"33","d":"34","kept":"6b"}"#);
    }

    /// A write refused at the key or value cap reads nothing and leaves the
    /// kept map in place; one refused at the total cap keeps nothing, so the
    /// next write reads the file; and with the file removed, a write starts
    /// from an empty map, not from the kept one.
    #[test]
    fn set_state_keeps_the_kept_map_only_while_it_matches_the_file() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("plugin.state.json");
        super::set_state(Some(&path), "a", Some(b"1".to_vec())).expect("set a");
        mark_kept_map(&path, "m1");
        let long_key = "k".repeat(super::STATE_KEY_MAX + 1);
        super::set_state(Some(&path), &long_key, None).expect_err("key cap");
        let big = vec![0; super::STATE_VALUE_MAX + 1];
        super::set_state(Some(&path), "v", Some(big)).expect_err("value cap");
        super::set_state(Some(&path), "b", Some(b"2".to_vec())).expect("set b");
        assert_eq!(read(&path), r#"{"a":"31","b":"32","m1":"6b"}"#);

        mark_kept_map(&path, "m2");
        super::set_state_capped(Some(&path), "c", Some(vec![0; 64]), 16).expect_err("total cap");
        super::set_state(Some(&path), "d", Some(b"4".to_vec())).expect("set d");
        assert_eq!(read(&path), r#"{"a":"31","b":"32","d":"34","m1":"6b"}"#);

        mark_kept_map(&path, "m3");
        std::fs::remove_file(&path).expect("remove");
        super::set_state(Some(&path), "e", Some(b"5".to_vec())).expect("set e");
        assert_eq!(read(&path), r#"{"e":"35"}"#);
    }

    /// gl-1155: two servers on one data directory (a rolling update) write
    /// one plugin's state under two per-process locks. The second spelling
    /// of the path, through a symlinked directory, gets a lock of its own as
    /// the other server's process would, while naming the same files. Every
    /// write lands, none tears the file, and no temporary file is left.
    #[cfg(unix)]
    #[test]
    fn set_state_holds_between_two_servers_writing_one_file() {
        const WRITES: usize = 100;
        let dir = tempfile::tempdir().expect("tempdir");
        std::os::unix::fs::symlink(dir.path(), dir.path().join("other")).expect("symlink");
        let paths = [
            dir.path().join("plugin.state.json"),
            dir.path().join("other").join("plugin.state.json"),
        ];
        std::thread::scope(|scope| {
            for (server, path) in paths.iter().enumerate() {
                scope.spawn(move || {
                    for write in 0..WRITES {
                        super::set_state(Some(path), &format!("{server}-{write}"), Some(vec![1]))
                            .expect("set");
                    }
                });
            }
        });
        let map: std::collections::BTreeMap<String, String> =
            serde_json::from_str(&read(&paths[0])).expect("a whole file");
        assert_eq!(map.len(), 2 * WRITES, "every write kept");
        let mut names: Vec<_> = std::fs::read_dir(dir.path())
            .expect("dir")
            .map(|entry| entry.expect("entry").file_name())
            .collect();
        names.sort();
        assert_eq!(names, ["other", "plugin.state.json", "plugin.state.lock"]);
    }

    /// gl-1155: a lock file that cannot be taken (here a directory, which no
    /// open for writing gets) leaves each write to its process's own lock, as
    /// an older server without the lock file writes. Two such writers may
    /// drop each other's updates, but every write succeeds, the file stays
    /// whole, and no temporary file is left: each write has a temporary file
    /// of its own.
    #[cfg(unix)]
    #[test]
    fn set_state_stays_whole_without_the_lock_file() {
        const WRITES: usize = 100;
        let dir = tempfile::tempdir().expect("tempdir");
        std::os::unix::fs::symlink(dir.path(), dir.path().join("other")).expect("symlink");
        std::fs::create_dir(dir.path().join("plugin.state.lock")).expect("unlockable");
        let paths = [
            dir.path().join("plugin.state.json"),
            dir.path().join("other").join("plugin.state.json"),
        ];
        std::thread::scope(|scope| {
            for (server, path) in paths.iter().enumerate() {
                scope.spawn(move || {
                    for write in 0..WRITES {
                        super::set_state(Some(path), &format!("{server}-{write}"), Some(vec![1]))
                            .expect("set");
                    }
                });
            }
        });
        let map: std::collections::BTreeMap<String, String> =
            serde_json::from_str(&read(&paths[0])).expect("a whole file");
        assert!(!map.is_empty());
        let mut names: Vec<_> = std::fs::read_dir(dir.path())
            .expect("dir")
            .map(|entry| entry.expect("entry").file_name())
            .collect();
        names.sort();
        assert_eq!(names, ["other", "plugin.state.json", "plugin.state.lock"]);
    }
}
