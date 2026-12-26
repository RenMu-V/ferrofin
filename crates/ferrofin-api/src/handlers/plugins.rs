//! `PluginsController` + `PackageController` — the Tier-1 plugin-manager surface.
//!
//! Ports the plugin/package/repository API over the
//! [`PluginManager`](ferrofin_traits::plugins::PluginManager) seam
//! (`AppState::plugins`), backed by the registry of compile-time plugins the
//! composition root registers (see `docs/PLUGINS_UPSTREAM.md`) plus the WASM
//! plugins staged in `{data_dir}/plugins`. Installing from a configured
//! repository and uninstalling a staged WASM plugin are real (restart-required
//! activation, Jellyfin's model); only uninstalling a *compiled-in* plugin is
//! rejected. Every mutating route (install/uninstall/repository-set/cancel/
//! enable/disable/configuration-write) requires an administrator, porting
//! Jellyfin's `RequiresElevation` policy; a WASM plugin's config JSON is
//! handed straight to the guest, so config writes are guest input. So do the
//! READS: `PluginsController` carries `[Authorize(Policy =
//! Policies.RequiresElevation)]` at CLASS level (v10.11.8
//! Jellyfin.Api/Controllers/PluginsController.cs:25, byte-identical on master)
//! with exactly one `[AllowAnonymous]` override, `GetPluginImage` (:221). A
//! plugin's configuration holds its credentials — Ferrofin used to hand
//! `{"ApiKey":…,"Username":…,"Password":…}` to any authenticated account,
//! guest profiles included.
//!
//! - `GET /Plugins` — installed plugins
//! - `GET|POST /Plugins/{id}/Configuration` — read/write a plugin's config
//!   JSON (write admin)
//! - `POST /Plugins/{id}/{version}/{Enable,Disable}` — toggle a plugin (admin)
//! - `DELETE /Plugins/{id}` / `/Plugins/{id}/{version}` — uninstall (admin;
//!   removes a staged WASM plugin, rejects a compiled-in one)
//! - `GET /Plugins/{id}/{version}/Image` — a plugin's bundled image
//! - `POST /Plugins/{id}/Manifest` — a plugin's manifest (read; `GetPluginManifest`)
//! - `GET /Repositories`, `POST /Repositories` — package-repository list (POST admin)
//! - `GET /Packages`, `GET /Packages/{name}` — the aggregated repository catalog
//! - `POST /Packages/Installed/{name}` — install from a repository (admin)
//! - `DELETE /Packages/Installing/{packageId}` — cancel an install (admin;
//!   none tracked — installs are synchronous)

use axum::body::Bytes;
use axum::extract::{FromRequest as _, Path, Request, State};
use axum::handler::Handler as _;
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use ferrofin_model::plugins::{PluginInfo, PluginManifest, PluginStatus};
use ferrofin_model::updates::{PackageInfo, RepositoryInfo};
use ferrofin_traits::error::ServiceError;
use ferrofin_traits::plugins::{PluginDescriptor, PluginImageSource};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use utoipa::ToSchema;
use uuid::Uuid;

use crate::auth::RequireAdmin;
use crate::error::ApiError;
use crate::extract::{
    DotnetGuid, JsonSeqBody, ProblemDetails, Query, RequiredRouteString, RouteParameter,
    blank_route_values, upload_body_limit,
};
use crate::handlers::streaming::serve_static_file_without_ranges;
use crate::state::AppState;

/// Ports Jellyfin's `RequiresElevation` policy for the plugin-mutating
/// endpoints: an API key, or a user whose policy grants `IsAdministrator`.
///
/// Without this gate, any authenticated account (a guest profile, a stolen
/// playback token) could stage arbitrary code for the next boot.
///
/// Deliberate: this controller gates **in-handler**. Its elevated routes take
/// [`RequireAdmin`], and the eight elevated `PluginsController` routes and the
/// mutating package routes call this check too (the read-only package routes rely on
/// the extractor, as other admin controllers do) — staging executable code is
/// not mutating metadata, and the gate must hold even if a route's extractor
/// changes.
/// Don't drop it for consistency.
///
/// The extractor is [`RequireAdmin`], not [`RequireAuth`](crate::auth::RequireAuth):
/// a bare `RequiresElevation` runs no `DefaultAuthorizationRequirement`, so an
/// administrator whose policy has remote access off is still served from a
/// remote address (v12.4 `ApiServiceCollectionExtensions.cs:86-89`).
async fn require_admin(
    state: &AppState,
    auth: &ferrofin_traits::options::AuthorizationInfo,
) -> Result<(), ApiError> {
    if auth.is_api_key {
        return Ok(());
    }
    if let Some(user) = &auth.user
        && super::users::is_administrator(state, user).await?
    {
        return Ok(());
    }
    Err(ApiError::Forbidden(
        "administrator access required".to_owned(),
    ))
}

/// Parses a .NET `Version` into its four components, `-1` for any the string
/// omitted — the shape `System.Version` itself holds.
///
/// Every versioned plugin route binds `[FromRoute, Required] Version version`,
/// so the framework parses before the action runs: a string that is not a
/// `Version` is a model-binding failure (`400`), never a lookup miss. `Version`
/// accepts **two to four** dot-separated non-negative `Int32`s, each read as
/// `NumberStyles.Integer` (ASCII white space around it and a leading sign
/// bind), so `"10"` and `"notaversion"` both fail here exactly as they do
/// upstream, and an absent component is `-1` — which is why a live 10.11.8
/// answers 404 for `10.11.8` against an installed `10.11.8.0` (v10.11.8
/// Emby.Server.Implementations/Plugins/PluginManager.cs:293-311).
fn parse_dotnet_version(raw: &str) -> Option<[i64; 4]> {
    let parts: Vec<&str> = raw.split('.').collect();
    if !(2..=4).contains(&parts.len()) {
        return None;
    }
    let mut out = [-1i64; 4];
    for (slot, part) in out.iter_mut().zip(parts) {
        // `i64::from_str` takes the sign; `NumberStyles` white space is ASCII only.
        let value: i64 = part
            .trim_matches(|c| matches!(c, '\t'..='\r' | ' '))
            .parse()
            .ok()?;
        if value < 0 || value > i64::from(i32::MAX) {
            return None;
        }
        *slot = value;
    }
    Some(out)
}

/// Binds a versioned route's `[FromRoute, Required] Version version` and
/// checks it addresses the installed plugin, porting `IPluginManager.GetPlugin(id,
/// version)`. Returns `Some(response)` when the binder refuses the version,
/// the model-state `400` it answers before the action (a blank version is
/// `[Required]`'s, one that is no `Version` [`not_a_version`]); a miss is `404`.
///
/// `GetPlugin` with a version is
/// `_plugins.FirstOrDefault(p => p.Id.Equals(id) && p.Version.Equals(version))`
/// (v10.11.8 `PluginManager.cs:300-310`), and `Version.Equals` compares **all
/// four** components — so `10.11.8` does not match an installed `10.11.8.0`.
/// Ferrofin ignored the path version entirely, which made every versioned route
/// succeed for any version a client cared to send. Measured on the lane-3 lab
/// pair against Jellyfin 10.11.8, `DELETE /Plugins/{omdb}/{version}`:
/// `10.11.8.0` -> 204 on both; `9.9.9.9` -> J 404 / F 204; `10.11.8` -> J 404 /
/// F 204; `notaversion` -> J 400 / F 204.
///
/// A WASM plugin's version is semver (`0.2.0-beta.1`, `1.0.0+git.abc`), which
/// no .NET `Version` can hold, and jellyfin-web sends it back verbatim. So a
/// path version that is not a `Version` still addresses the plugin whose
/// stored version is exactly that string; any other one stays the binder's
/// `400`. Upstream manifests are always a `Version`, so no Jellyfin-reachable
/// request changes answer.
async fn version_rejection(
    state: &AppState,
    plugin_id: Uuid,
    version: &str,
) -> Result<Option<Response>, ApiError> {
    if let Some(rejection) = blank_route_values([("version", version)]) {
        return Ok(Some(rejection));
    }
    let Some(requested) = parse_dotnet_version(version) else {
        return match state.plugins.get_plugin(plugin_id).await? {
            Some(descriptor) if descriptor.version == version => Ok(None),
            _ => Ok(Some(not_a_version(version))),
        };
    };
    let not_found = || ApiError::NotFound(format!("plugin {plugin_id} {version}"));
    let descriptor = state
        .plugins
        .get_plugin(plugin_id)
        .await?
        .ok_or_else(not_found)?;
    // A stored version that is not a `Version` can never equal one, so it is a
    // miss rather than a server error — the same answer upstream gives.
    if parse_dotnet_version(&descriptor.version) != Some(requested) {
        return Err(not_found());
    }
    Ok(None)
}

/// The model-state `400` for a `{version}` that is no `Version`: the binder's
/// own wording for `VersionConverter`'s failure, keyed `version`.
fn not_a_version(version: &str) -> Response {
    ProblemDetails::member_validation("version", format!("The value '{version}' is not valid."))
        .into_response()
}

/// Projects a manager [`PluginDescriptor`] into the `PluginInfo` wire DTO.
///
/// `LocalPlugin.GetPluginInfo`'s status: `Restart` while `restart_required`
/// (an enable turned the plugin on since the start), else the `enabled` flag
/// as `Active`/`Disabled`. TODO(gl-729): report `Restart` for a plugin whose
/// update is staged and `Malfunctioned` for a WASM plugin the loader skipped,
/// as upstream's `PluginManager` does.
fn to_plugin_info(
    d: PluginDescriptor,
    restart_required: bool,
    abi_info: Option<ferrofin_traits::plugins::PluginAbiInfo>,
) -> PluginInfo {
    PluginInfo {
        name: d.name,
        version: d.version,
        configuration_file_name: d.configuration_file_name,
        description: d.description,
        id: d.id,
        can_uninstall: d.can_uninstall,
        has_image: d.has_image,
        actual_abi: abi_info.as_ref().and_then(|info| info.actual_abi.clone()),
        abi_features: abi_info.map_or_else(Vec::new, |info| info.features),
        status: if restart_required {
            PluginStatus::Restart
        } else if d.enabled {
            PluginStatus::Active
        } else {
            PluginStatus::Disabled
        },
    }
}

/// `GET /Plugins` — list the installed plugins.
#[utoipa::path(
    get,
    path = "/Plugins",
    responses(
        (status = 200, description = "Installed plugins returned", body = [PluginInfo]),
        (status = 403, description = "Administrator access required")
    ),
    tag = "ferrofin"
)]
async fn get_plugins(
    State(state): State<AppState>,
    RequireAdmin(auth): RequireAdmin,
) -> Result<Json<Vec<PluginInfo>>, ApiError> {
    require_admin(&state, &auth).await?;
    let mut plugins = state.plugins.list_plugins().await?;
    // `PluginsController.GetPlugins` is `_pluginManager.Plugins.OrderBy(p => p.Name)`
    // (v12.4 PluginsController.cs:56-58). Registration order is not the wire
    // order: a stock Jellyfin answers AudioDB, MusicBrainz, OMDb, Studio Images,
    // TMDb for the same five plugins Ferrofin registers TMDb-first, and the
    // dashboard renders the list in the order it arrives. `OrderBy` compares
    // with `string.CompareTo`, in the request's culture, not bytewise.
    let comparer =
        ferrofin_util::current_culture::comparer(&ferrofin_util::current_culture::capture()).ok();
    plugins.sort_by(|a, b| {
        comparer
            .as_ref()
            .map_or_else(|| a.name.cmp(&b.name), |c| c.compare(&a.name, &b.name))
    });
    Ok(Json(
        plugins
            .into_iter()
            .map(|d| {
                let restart_required = state.plugins.restart_required(d.id);
                let abi_info = state.plugins.plugin_abi_info(d.id);
                to_plugin_info(d, restart_required, abi_info)
            })
            .collect(),
    ))
}

/// One administrator-approved exact HTTPS origin and its non-secret
/// credential references. Tokens are never included in this response.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "PascalCase")]
struct HttpOriginView {
    origin: String,
    credentials: Vec<HttpCredentialView>,
    proxy_configured: bool,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "PascalCase")]
struct HttpCredentialView {
    id: String,
    configured: bool,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
#[serde(rename_all = "PascalCase")]
struct HttpOriginsResponse {
    origins: Vec<HttpOriginView>,
    /// The WASM host snapshots this policy at startup. Restart the server to
    /// rebuild it after saving changes.
    restart_required: bool,
}

#[derive(Deserialize, ToSchema)]
#[serde(rename_all = "PascalCase", deny_unknown_fields)]
struct HttpOriginsUpdate {
    origins: Vec<HttpOriginInput>,
    credentials: Vec<HttpCredentialInput>,
    /// Credential deletion is explicit. Omitting an existing id preserves it
    /// only when the request still includes that id and its origin binding.
    clear_credentials: Vec<String>,
}

#[derive(Deserialize, ToSchema)]
#[serde(rename_all = "PascalCase", deny_unknown_fields)]
struct HttpOriginInput {
    origin: String,
    credential_ids: Vec<String>,
    #[serde(default)]
    proxy_url: Option<String>,
    #[serde(default)]
    clear_proxy: bool,
}

#[derive(Deserialize, ToSchema)]
#[serde(rename_all = "PascalCase", deny_unknown_fields)]
struct HttpCredentialInput {
    id: String,
    origin: String,
    /// Omitted keeps the existing secret only for the same id and exact
    /// normalized origin. There is no secret read-back endpoint.
    token: Option<String>,
}

const MAX_HTTP_ORIGIN_RECORDS: usize = 64;
const MAX_HTTP_CREDENTIAL_BYTES: usize = 4096;
const MAX_HTTP_ORIGIN_BODY_BYTES: usize = 1024 * 1024;

fn canonical_https_origin(input: &str) -> Result<String, ApiError> {
    if input.len() > 512 || input.trim() != input || input.contains(['*', '@', '\\']) {
        return Err(ApiError::BadRequest(
            "invalid exact HTTPS origin".to_owned(),
        ));
    }
    let url = url::Url::parse(input)
        .map_err(|_| ApiError::BadRequest("invalid exact HTTPS origin".to_owned()))?;
    if url.scheme() != "https"
        || url.host_str().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.path() != "/"
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err(ApiError::BadRequest(
            "origin must be an exact HTTPS scheme, host, and optional port".to_owned(),
        ));
    }
    Ok(url.origin().ascii_serialization())
}

fn valid_credential_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-'))
}

fn private_object(bytes: Option<Vec<u8>>) -> Result<serde_json::Map<String, Value>, ApiError> {
    let Some(bytes) = bytes else {
        return Ok(serde_json::Map::new());
    };
    let value: Value = serde_json::from_slice(&bytes)
        .map_err(|_| ServiceError::backend("plugin private data is invalid JSON"))?;
    value
        .as_object()
        .cloned()
        .ok_or_else(|| ServiceError::backend("plugin private data must be a JSON object").into())
}

fn http_credentials(
    private: &serde_json::Map<String, Value>,
) -> Result<serde_json::Map<String, Value>, ApiError> {
    match private.get("httpCredentials") {
        None => Ok(serde_json::Map::new()),
        Some(Value::Object(entries)) => Ok(entries.clone()),
        Some(_) => Err(ServiceError::backend("plugin HTTP credentials are invalid").into()),
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct StoredHttpOrigin {
    origin: String,
    #[serde(default)]
    credential_ids: Vec<String>,
    #[serde(default)]
    proxy_url: Option<String>,
}

fn http_origins_response(
    private: &serde_json::Map<String, Value>,
) -> Result<HttpOriginsResponse, ApiError> {
    let credentials = http_credentials(private)?;
    let records: Vec<StoredHttpOrigin> = match private.get("httpOrigins") {
        None => Vec::new(),
        Some(value) => serde_json::from_value(value.clone())
            .map_err(|_| ServiceError::backend("plugin HTTP origin grants are invalid"))?,
    };
    if records.len() > MAX_HTTP_ORIGIN_RECORDS {
        return Err(ServiceError::backend("too many plugin HTTP origin grants").into());
    }
    let mut seen_origins = std::collections::HashSet::new();
    let mut seen_credentials = std::collections::HashSet::new();
    let mut origins = Vec::with_capacity(records.len());
    for record in records {
        let origin = canonical_https_origin(&record.origin)
            .map_err(|_| ServiceError::backend("stored plugin HTTP origin is invalid"))?;
        if !seen_origins.insert(origin.clone()) {
            return Err(ServiceError::backend("duplicate stored plugin HTTP origin").into());
        }
        let mut credential_views = Vec::with_capacity(record.credential_ids.len());
        for id in record.credential_ids {
            if !valid_credential_id(&id) || !seen_credentials.insert(id.clone()) {
                return Err(ServiceError::backend(
                    "stored plugin HTTP credential binding is invalid",
                )
                .into());
            }
            let configured = credentials
                .get(&id)
                .and_then(Value::as_object)
                .is_some_and(|entry| {
                    entry.get("origin").and_then(Value::as_str) == Some(origin.as_str())
                        && entry
                            .get("token")
                            .and_then(Value::as_str)
                            .is_some_and(|token| !token.is_empty())
                });
            credential_views.push(HttpCredentialView { id, configured });
        }
        origins.push(HttpOriginView {
            origin,
            credentials: credential_views,
            proxy_configured: record.proxy_url.is_some_and(|value| !value.is_empty()),
        });
    }
    Ok(HttpOriginsResponse {
        origins,
        restart_required: true,
    })
}

/// `GET /Plugins/{pluginId}/HttpOrigins` — administrator-visible grants with
/// credential references only. A token is never returned.
#[utoipa::path(
    get,
    path = "/Plugins/{pluginId}/HttpOrigins",
    params(("pluginId" = String, Path, description = "Plugin id")),
    responses(
        (status = 200, description = "Approved HTTP origins returned", body = HttpOriginsResponse),
        (status = 403, description = "Administrator access required"),
        (status = 404, description = "Plugin not found")
    ),
    tag = "ferrofin"
)]
async fn get_plugin_http_origins(
    State(state): State<AppState>,
    RequireAdmin(auth): RequireAdmin,
    Path(DotnetGuid(plugin_id)): Path<DotnetGuid>,
) -> Result<Json<HttpOriginsResponse>, ApiError> {
    require_admin(&state, &auth).await?;
    let private = private_object(state.plugins.get_plugin_private_data(plugin_id).await?)?;
    Ok(Json(http_origins_response(&private)?))
}

/// `PUT` and `POST /Plugins/{pluginId}/HttpOrigins` replace the approved origin list.
/// A missing token preserves only an existing credential with the same id and
/// exact origin. `ClearCredentials` explicitly removes stored credentials.
/// Saved policy changes require a server restart to rebuild the WASM host.
#[utoipa::path(
    method(put, post),
    path = "/Plugins/{pluginId}/HttpOrigins",
    params(("pluginId" = String, Path, description = "Plugin id")),
    request_body = HttpOriginsUpdate,
    responses(
        (status = 200, description = "HTTP origin grants saved; restart required", body = HttpOriginsResponse),
        (status = 400, description = "Invalid origin grant or credential binding"),
        (status = 403, description = "Administrator access required"),
        (status = 404, description = "Plugin not found")
    ),
    tag = "ferrofin"
)]
#[expect(
    clippy::too_many_lines,
    reason = "Validate the complete origin and credential replacement before persisting it"
)]
async fn put_plugin_http_origins(
    State(state): State<AppState>,
    RequireAdmin(auth): RequireAdmin,
    Path(DotnetGuid(plugin_id)): Path<DotnetGuid>,
    body: Bytes,
) -> Result<Json<HttpOriginsResponse>, ApiError> {
    require_admin(&state, &auth).await?;
    if body.len() > MAX_HTTP_ORIGIN_BODY_BYTES {
        return Err(ApiError::BadRequest(
            "HTTP origin update is too large".to_owned(),
        ));
    }
    let update: HttpOriginsUpdate = serde_json::from_slice(&body)
        .map_err(|_| ApiError::BadRequest("invalid HTTP origin update JSON".to_owned()))?;
    if update.origins.len() > MAX_HTTP_ORIGIN_RECORDS
        || update.credentials.len() > MAX_HTTP_ORIGIN_RECORDS * 2
        || update.clear_credentials.len() > MAX_HTTP_ORIGIN_RECORDS * 2
        || update
            .origins
            .iter()
            .any(|origin| origin.credential_ids.len() > MAX_HTTP_ORIGIN_RECORDS * 2)
    {
        return Err(ApiError::BadRequest(
            "too many HTTP origin or credential records".to_owned(),
        ));
    }

    let old_private = private_object(state.plugins.get_plugin_private_data(plugin_id).await?)?;
    let mut origins = Vec::with_capacity(update.origins.len());
    let mut origin_set = std::collections::HashSet::new();
    let mut credential_bindings = std::collections::HashMap::<String, String>::new();
    for record in update.origins {
        let origin = canonical_https_origin(&record.origin)?;
        if !origin_set.insert(origin.clone()) {
            return Err(ApiError::BadRequest(
                "duplicate normalized HTTP origin".to_owned(),
            ));
        }
        let mut ids = Vec::with_capacity(record.credential_ids.len());
        for id in record.credential_ids {
            if !valid_credential_id(&id) || ids.contains(&id) {
                return Err(ApiError::BadRequest(
                    "invalid or duplicate credential id".to_owned(),
                ));
            }
            if credential_bindings
                .insert(id.clone(), origin.clone())
                .is_some()
            {
                return Err(ApiError::BadRequest(
                    "credential id may bind to one origin only".to_owned(),
                ));
            }
            ids.push(id);
        }
        if record.clear_proxy && record.proxy_url.is_some() {
            return Err(ApiError::BadRequest(
                "cannot set and clear a proxy together".to_owned(),
            ));
        }
        let proxy_url = if record.clear_proxy {
            None
        } else if let Some(value) = record.proxy_url {
            let proxy = url::Url::parse(&value)
                .map_err(|_| ApiError::BadRequest("invalid proxy URL".to_owned()))?;
            if value.len() > MAX_HTTP_CREDENTIAL_BYTES
                || value.trim() != value
                || value.contains(['\\', '?', '#'])
                || !matches!(proxy.scheme(), "http" | "https")
                || proxy.host_str().is_none()
                || proxy.path() != "/"
            {
                return Err(ApiError::BadRequest(
                    "expected an HTTP(S) proxy URL without path or query".to_owned(),
                ));
            }
            Some(value)
        } else {
            old_private
                .get("httpOrigins")
                .and_then(Value::as_array)
                .and_then(|entries| {
                    entries
                        .iter()
                        .find(|entry| entry["origin"].as_str() == Some(origin.as_str()))
                })
                .and_then(|entry| entry["proxyUrl"].as_str())
                .map(ToOwned::to_owned)
        };
        let mut entry = serde_json::json!({"origin": origin, "credentialIds": ids});
        if let Some(value) = proxy_url {
            entry["proxyUrl"] = Value::String(value);
        }
        origins.push(entry);
    }

    let mut clear_ids = std::collections::HashSet::new();
    for id in &update.clear_credentials {
        if !valid_credential_id(id) || !clear_ids.insert(id.clone()) {
            return Err(ApiError::BadRequest(
                "invalid or duplicate clear credential id".to_owned(),
            ));
        }
        if credential_bindings.contains_key(id) {
            return Err(ApiError::BadRequest(
                "a cleared credential cannot remain bound to an origin".to_owned(),
            ));
        }
    }

    let mut new_credentials = serde_json::Map::new();
    let mut requested_ids = std::collections::HashSet::new();
    let old_credentials = http_credentials(&old_private)?;
    for entry in update.credentials {
        if !valid_credential_id(&entry.id) || !requested_ids.insert(entry.id.clone()) {
            return Err(ApiError::BadRequest(
                "invalid or duplicate credential id".to_owned(),
            ));
        }
        let origin = canonical_https_origin(&entry.origin)?;
        if credential_bindings.get(&entry.id) != Some(&origin) || clear_ids.contains(&entry.id) {
            return Err(ApiError::BadRequest(
                "credential must be bound to its approved origin".to_owned(),
            ));
        }
        let token = match entry.token {
            Some(token)
                if !token.is_empty()
                    && token.len() <= MAX_HTTP_CREDENTIAL_BYTES
                    && token.bytes().all(|byte| byte.is_ascii_graphic()) =>
            {
                token
            }
            Some(_) => {
                return Err(ApiError::BadRequest(
                    "invalid credential token; use ClearCredentials to delete it".to_owned(),
                ));
            }
            None => old_credentials
                .get(&entry.id)
                .and_then(Value::as_object)
                .filter(|old| old.get("origin").and_then(Value::as_str) == Some(origin.as_str()))
                .and_then(|old| old.get("token").and_then(Value::as_str))
                .filter(|token| !token.is_empty() && token.len() <= MAX_HTTP_CREDENTIAL_BYTES)
                .map(ToOwned::to_owned)
                .ok_or_else(|| {
                    ApiError::BadRequest("new credentials require a token".to_owned())
                })?,
        };
        new_credentials.insert(
            entry.id,
            serde_json::json!({"origin": origin, "token": token}),
        );
    }
    let bound_ids: std::collections::HashSet<String> =
        credential_bindings.keys().cloned().collect();
    if requested_ids != bound_ids {
        return Err(ApiError::BadRequest(
            "each credential reference requires one credential record".to_owned(),
        ));
    }
    for id in old_credentials.keys() {
        if !requested_ids.contains(id) && !clear_ids.contains(id) {
            return Err(ApiError::BadRequest(format!(
                "credential `{id}` removal requires ClearCredentials"
            )));
        }
    }
    for id in &clear_ids {
        if !old_credentials.contains_key(id) {
            return Err(ApiError::BadRequest(
                "ClearCredentials references no stored credential".to_owned(),
            ));
        }
    }

    let mut history = old_private
        .get("httpOriginHistory")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    if old_private
        .get("httpOriginHistory")
        .is_some_and(|value| !value.is_array())
    {
        return Err(ServiceError::backend("stored HTTP origin history is invalid").into());
    }
    if let Some(old_origins) = old_private.get("httpOrigins").and_then(Value::as_array) {
        for entry in old_origins {
            if let Some(origin) = entry.get("origin").and_then(Value::as_str) {
                history.push(Value::String(origin.to_owned()));
            }
        }
    }
    for origin in &origins {
        if let Some(value) = origin.get("origin") {
            history.push(value.clone());
        }
    }
    let mut history_seen = std::collections::HashSet::new();
    history.retain(|value| {
        value
            .as_str()
            .is_some_and(|origin| history_seen.insert(origin.to_owned()))
    });
    let mut private = old_private;
    private.insert("httpOriginHistory".to_owned(), Value::Array(history));
    private.insert("httpOrigins".to_owned(), Value::Array(origins));
    private.insert("httpCredentials".to_owned(), Value::Object(new_credentials));
    let bytes = serde_json::to_vec(&Value::Object(private))
        .map_err(|_| ServiceError::backend("serialize plugin HTTP grants"))?;
    state
        .plugins
        .set_plugin_private_data(plugin_id, bytes)
        .await?;
    let saved = private_object(state.plugins.get_plugin_private_data(plugin_id).await?)?;
    Ok(Json(http_origins_response(&saved)?))
}

/// `GET /Plugins/{pluginId}/Configuration` — a plugin's stored configuration.
///
/// Returns the plugin's config JSON (its defaults until set), without the null
/// properties upstream's serializer leaves out ([`without_nulls`]); `404` when
/// the plugin is not installed.
#[utoipa::path(
    get,
    path = "/Plugins/{pluginId}/Configuration",
    params(("pluginId" = String, Path, description = "Plugin id")),
    responses(
        (status = 200, description = "Configuration returned"),
        (status = 403, description = "Administrator access required"),
        (status = 404, description = "Plugin not found")
    ),
    tag = "ferrofin"
)]
async fn get_plugin_configuration(
    State(state): State<AppState>,
    RequireAdmin(auth): RequireAdmin,
    Path(DotnetGuid(plugin_id)): Path<DotnetGuid>,
) -> Result<Response, ApiError> {
    // A plugin's configuration is where its credentials live; the C# gates this
    // read at class level (PluginsController.cs:25).
    require_admin(&state, &auth).await?;
    let bytes = state.plugins.get_plugin_configuration(plugin_id).await?;
    Ok((
        [(header::CONTENT_TYPE, "application/json")],
        without_nulls(bytes),
    )
        .into_response())
}

/// The configuration as upstream's serializer writes it: `JsonDefaults` uses
/// `JsonIgnoreCondition.WhenWritingNull`, so an unset property (TMDb's
/// `string? PosterSize`, say) is left out rather than written as `null`. Array
/// elements are kept. A document with no null property, or that is not JSON, is
/// returned byte for byte, its key order included.
fn without_nulls(bytes: Vec<u8>) -> Vec<u8> {
    /// Removes the null properties under `value`; whether it removed any.
    fn strip(value: &mut serde_json::Value) -> bool {
        match value {
            serde_json::Value::Object(members) => {
                let before = members.len();
                members.retain(|_, member| !member.is_null());
                // `|=`, not `any`: every member is stripped, not just the first.
                let mut removed = members.len() != before;
                for member in members.values_mut() {
                    removed |= strip(member);
                }
                removed
            }
            serde_json::Value::Array(elements) => {
                let mut removed = false;
                for element in elements {
                    removed |= strip(element);
                }
                removed
            }
            _ => false,
        }
    }
    let Ok(mut value) = serde_json::from_slice::<serde_json::Value>(&bytes) else {
        return bytes;
    };
    if !strip(&mut value) {
        return bytes;
    }
    serde_json::to_vec(&value).unwrap_or(bytes)
}

/// `POST /Plugins/{pluginId}/Configuration` — replace a plugin's configuration.
///
/// The body is the plugin's opaque config object (validated as JSON). `404` when
/// the plugin is not installed, `400` when the body is not valid JSON, `413`
/// past `MAX_UPLOAD_BODY_BYTES`.
#[utoipa::path(
    post,
    path = "/Plugins/{pluginId}/Configuration",
    params(("pluginId" = String, Path, description = "Plugin id")),
    request_body = String,
    responses(
        (status = 204, description = "Configuration updated"),
        (status = 400, description = "Body is not valid JSON"),
        (status = 404, description = "Plugin not found"),
        (status = 413, description = "Body larger than 30,000,000 bytes")
    ),
    tag = "ferrofin"
)]
async fn update_plugin_configuration(
    State(state): State<AppState>,
    RequireAdmin(auth): RequireAdmin,
    Path(DotnetGuid(plugin_id)): Path<DotnetGuid>,
    request: Request,
) -> Result<Response, ApiError> {
    require_admin(&state, &auth).await?;
    // `GetPlugin(pluginId)` answers its 404 before `Request.Body` is read, so
    // an unknown plugin is a 404 whatever the body's size.
    if state.plugins.get_plugin(plugin_id).await?.is_none() {
        return Err(ServiceError::not_found(format!("plugin {plugin_id}")).into());
    }
    // The route's `upload_body_limit` sets the cap this read applies, and a
    // body past it is the read's own `413` rejection.
    let body = match Bytes::from_request(request, &state).await {
        Ok(body) => body,
        Err(rejection) => return Ok(rejection.into_response()),
    };
    state
        .plugins
        .set_plugin_configuration(plugin_id, body.to_vec())
        .await?;
    Ok(StatusCode::NO_CONTENT.into_response())
}

/// `POST /Plugins/{pluginId}/{version}/Enable` — enable a plugin.
#[utoipa::path(
    post,
    path = "/Plugins/{pluginId}/{version}/Enable",
    params(
        ("pluginId" = String, Path, description = "Plugin id"),
        ("version" = String, Path, description = "Plugin version")
    ),
    responses(
        (status = 204, description = "Plugin enabled"),
        (status = 400, description = "Version is not a valid version string"),
        (status = 404, description = "Plugin or version not found")
    ),
    tag = "ferrofin"
)]
async fn enable_plugin(
    State(state): State<AppState>,
    RequireAdmin(auth): RequireAdmin,
    Path((DotnetGuid(plugin_id), version)): Path<(DotnetGuid, String)>,
) -> Result<Response, ApiError> {
    require_admin(&state, &auth).await?;
    if let Some(rejection) = version_rejection(&state, plugin_id, &version).await? {
        return Ok(rejection);
    }
    state.plugins.enable_plugin(plugin_id).await?;
    Ok(StatusCode::NO_CONTENT.into_response())
}

/// `POST /Plugins/{pluginId}/{version}/Disable` — disable a plugin.
#[utoipa::path(
    post,
    path = "/Plugins/{pluginId}/{version}/Disable",
    params(
        ("pluginId" = String, Path, description = "Plugin id"),
        ("version" = String, Path, description = "Plugin version")
    ),
    responses(
        (status = 204, description = "Plugin disabled"),
        (status = 400, description = "Version is not a valid version string"),
        (status = 404, description = "Plugin or version not found")
    ),
    tag = "ferrofin"
)]
async fn disable_plugin(
    State(state): State<AppState>,
    RequireAdmin(auth): RequireAdmin,
    Path((DotnetGuid(plugin_id), version)): Path<(DotnetGuid, String)>,
) -> Result<Response, ApiError> {
    require_admin(&state, &auth).await?;
    if let Some(rejection) = version_rejection(&state, plugin_id, &version).await? {
        return Ok(rejection);
    }
    state.plugins.disable_plugin(plugin_id).await?;
    Ok(StatusCode::NO_CONTENT.into_response())
}

/// `DELETE /Plugins/{pluginId}` — uninstall a plugin.
///
/// A staged WASM plugin is really removed. A plugin that reports
/// `CanUninstall: false` — Jellyfin's six in-tree metadata providers — is
/// ignored with a warning and answered `204`, which is what upstream's
/// `InstallationManager.UninstallPlugin` + `PluginsController` do. A
/// compiled-in extension (which reports `CanUninstall: true` only to surface
/// jellyfin-web's toggle) yields `400`, and an unknown id `404` — never a faked
/// success.
#[utoipa::path(
    delete,
    path = "/Plugins/{pluginId}",
    params(("pluginId" = String, Path, description = "Plugin id")),
    responses(
        (status = 204, description = "Plugin uninstalled, or non-removable and ignored"),
        (status = 400, description = "Compiled-in extension cannot be uninstalled"),
        (status = 404, description = "Plugin not found")
    ),
    tag = "ferrofin"
)]
async fn uninstall_plugin(
    State(state): State<AppState>,
    RequireAdmin(auth): RequireAdmin,
    Path(DotnetGuid(plugin_id)): Path<DotnetGuid>,
) -> Result<StatusCode, ApiError> {
    require_admin(&state, &auth).await?;
    state.plugins.remove_plugin(plugin_id).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// `DELETE /Plugins/{pluginId}/{version}` — uninstall a plugin by version.
#[utoipa::path(
    delete,
    path = "/Plugins/{pluginId}/{version}",
    params(
        ("pluginId" = String, Path, description = "Plugin id"),
        ("version" = String, Path, description = "Plugin version")
    ),
    responses(
        (status = 204, description = "Plugin uninstalled, or non-removable and ignored"),
        (status = 400, description = "Version is not a valid version string, or a compiled-in extension cannot be uninstalled"),
        (status = 404, description = "Plugin not found")
    ),
    tag = "ferrofin"
)]
async fn uninstall_plugin_by_version(
    State(state): State<AppState>,
    RequireAdmin(auth): RequireAdmin,
    Path((DotnetGuid(plugin_id), version)): Path<(DotnetGuid, String)>,
) -> Result<Response, ApiError> {
    require_admin(&state, &auth).await?;
    if let Some(rejection) = blank_route_values([("version", version.as_str())]) {
        return Ok(rejection);
    }
    // A staged WASM plugin is removable before it is in the registry (the
    // artifact exists, the descriptor does not), so a registry miss here still
    // falls through to `remove_plugin`, which looks for the file first. The
    // version gate only applies to a plugin the registry KNOWS; on a miss, a
    // version that is no `Version` is the binder's 400 when nothing was staged
    // under the id either.
    if state.plugins.get_plugin(plugin_id).await?.is_some()
        && let Some(rejection) = version_rejection(&state, plugin_id, &version).await?
    {
        return Ok(rejection);
    }
    match state.plugins.remove_plugin(plugin_id).await {
        Err(ServiceError::NotFound(_)) if parse_dotnet_version(&version).is_none() => {
            Ok(not_a_version(&version))
        }
        removed => {
            removed?;
            Ok(StatusCode::NO_CONTENT.into_response())
        }
    }
}

/// `GET /Plugins/{pluginId}/{version}/Image` — a plugin's bundled image.
#[utoipa::path(
    get,
    path = "/Plugins/{pluginId}/{version}/Image",
    params(
        ("pluginId" = String, Path, description = "Plugin id"),
        ("version" = String, Path, description = "Plugin version")
    ),
    responses(
        (status = 200, description = "Image returned"),
        (status = 400, description = "Version is not a valid version string"),
        (status = 404, description = "Plugin, version or image not found")
    ),
    tag = "ferrofin"
)]
async fn get_plugin_image(
    State(state): State<AppState>,
    Path((DotnetGuid(plugin_id), version)): Path<(DotnetGuid, String)>,
    request: Request,
) -> Result<Response, ApiError> {
    // No auth extractor: this is the ONE action upstream marks
    // `[AllowAnonymous]` (v10.11.8 PluginsController.cs:221), against the
    // controller's class-level `RequiresElevation`.
    if let Some(rejection) = version_rejection(&state, plugin_id, &version).await? {
        return Ok(rejection);
    }
    let Some(image) = state.plugins.plugin_image(plugin_id).await? else {
        return Err(ApiError::NotFound(format!("image for plugin {plugin_id}")));
    };
    let mut response = match image.source {
        // `PhysicalFile(imagePath, MimeTypes.GetMimeType(imagePath))`: the
        // two-argument overload, so a `Range` is ignored, and the file's
        // `Last-Modified` answers an `If-Modified-Since` with a `304`.
        PluginImageSource::File(path) => {
            let mut response =
                serve_static_file_without_ranges(&path.to_string_lossy(), request).await?;
            if let (Some(value), Ok(content_type)) = (
                response.headers_mut().get_mut(header::CONTENT_TYPE),
                HeaderValue::from_str(&image.content_type),
            ) {
                *value = content_type;
            }
            response
        }
        PluginImageSource::Bytes(data) => {
            ([(header::CONTENT_TYPE, image.content_type)], data).into_response()
        }
    };
    // `Response.Headers.ContentDisposition = "attachment"` before either
    // file result, so a `304` carries it too.
    response.headers_mut().insert(
        header::CONTENT_DISPOSITION,
        HeaderValue::from_static("attachment"),
    );
    Ok(response)
}

/// `POST /Plugins/{pluginId}/Manifest` — read a plugin's manifest.
///
/// Jellyfin models `GetPluginManifest` as a `POST`; it is a read. Returns a
/// manifest projected from the descriptor, or `404` when the plugin is unknown.
#[utoipa::path(
    post,
    path = "/Plugins/{pluginId}/Manifest",
    params(("pluginId" = String, Path, description = "Plugin id")),
    responses(
        (status = 200, description = "Manifest returned", body = PluginManifest),
        (status = 403, description = "Administrator access required"),
        (status = 404, description = "Plugin not found")
    ),
    tag = "ferrofin"
)]
async fn get_plugin_manifest(
    State(state): State<AppState>,
    RequireAdmin(auth): RequireAdmin,
    Path(DotnetGuid(plugin_id)): Path<DotnetGuid>,
) -> Result<Json<PluginManifest>, ApiError> {
    require_admin(&state, &auth).await?;
    let Some(d) = state.plugins.get_plugin(plugin_id).await? else {
        return Err(ApiError::NotFound(format!("plugin {plugin_id}")));
    };
    // `PluginManifest` is the wire type upstream returns here, and it is the one
    // DTO in the API that is camelCase (every property carries an explicit
    // `[JsonPropertyName]`), with `Id` spelled `guid`. The vendored contract
    // carries no `PluginManifest` schema component, which is why the Layer-1
    // sweep could never see the shape — but
    // `MediaBrowser.Common/Plugins/PluginManifest.cs` pins it exactly. Ferrofin
    // used to hand-roll five PascalCase keys and a hyphenated `Id` here, which
    // shares not one key with what a client reads. See
    // [`PluginManifest::manifestless`] for why the descriptive fields are empty:
    // a plugin with no `meta.json` on disk gets a dummy record carrying only
    // id/name/version/status, which is exactly Ferrofin's situation for every
    // plugin it has.
    Ok(Json(PluginManifest::manifestless(
        d.id,
        d.name,
        d.version,
        // The saved status, never `Restart`: upstream returns `plugin.Manifest`,
        // and only `LocalPlugin.GetPluginInfo` applies `RestartRequired`.
        if d.enabled {
            PluginStatus::Active
        } else {
            PluginStatus::Disabled
        },
    )))
}

/// `GET /Repositories` — the configured package repositories.
#[utoipa::path(
    get,
    path = "/Repositories",
    responses((status = 200, description = "Repositories returned", body = [RepositoryInfo])),
    tag = "ferrofin"
)]
async fn get_repositories(
    State(state): State<AppState>,
    RequireAdmin(_auth): RequireAdmin,
) -> Result<Json<Vec<RepositoryInfo>>, ApiError> {
    Ok(Json(state.plugins.get_repositories().await?))
}

/// `POST /Repositories` — replace the configured package repositories.
#[utoipa::path(
    post,
    path = "/Repositories",
    request_body = [RepositoryInfo],
    responses((status = 204, description = "Repositories updated")),
    tag = "ferrofin"
)]
async fn set_repositories(
    State(state): State<AppState>,
    RequireAdmin(auth): RequireAdmin,
    JsonSeqBody(repositories): JsonSeqBody<Vec<RepositoryInfo>>,
) -> Result<StatusCode, ApiError> {
    require_admin(&state, &auth).await?;
    state.plugins.set_repositories(repositories).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// `GET /Packages` — packages available from the enabled repositories.
///
/// Port of `PackageController.GetPackages`, which returns
/// `_installationManager.GetAvailablePackages()` and nothing else: the enabled
/// repositories' manifests, ABI-filtered and merged by package identity.
#[utoipa::path(
    get,
    path = "/Packages",
    responses((status = 200, description = "Available packages returned", body = [PackageInfo])),
    tag = "ferrofin"
)]
async fn get_packages(
    State(state): State<AppState>,
    RequireAdmin(_auth): RequireAdmin,
) -> Result<Json<Vec<PackageInfo>>, ApiError> {
    Ok(Json(state.plugins.list_packages().await?))
}

/// Binds an `assemblyGuid` query parameter the way ASP.NET binds a `Guid?`:
/// absent, empty, or WHITESPACE-ONLY is `None`, a value is parsed with the
/// .NET format set, and anything unparseable is a `400` before the action body
/// ever runs.
///
/// The whitespace arm is not a guess: `SimpleTypeModelBinder` runs the value
/// through `TypeConverter.ConvertFrom`, which trims, so a whitespace-only value
/// reaches the action as null rather than as a binding failure. Measured on the
/// pair before this was ported — `GET /Packages/{name}?assemblyGuid=%20` was
/// 400 on Ferrofin and 200 on Jellyfin, while the empty and absent spellings
/// already agreed. Same class as the query-binding fix batch S1 landed for
/// every `Option<Uuid>`; this field is an `Option<String>` parsed here, so that
/// sweep did not reach it.
fn parse_assembly_guid(raw: Option<&str>) -> Result<Option<Uuid>, ApiError> {
    match raw.map(str::trim).filter(|g| !g.is_empty()) {
        Some(raw) => Ok(Some(
            ferrofin_util::guid_extensions::parse_dotnet_guid(raw).ok_or_else(|| {
                ApiError::BadRequest(format!("assemblyGuid `{raw}` is not a valid GUID"))
            })?,
        )),
        None => Ok(None),
    }
}

/// `{name}`, the `[FromRoute, Required] string` of `GetPackageInfo` and
/// `InstallPackage`.
struct PackageName;

impl RouteParameter for PackageName {
    const NAME: &'static str = "name";
}

/// `GET /Packages/{name}` — a package by name or assembly GUID.
///
/// Port of `PackageController.GetPackageInfo`:
///
/// ```text
/// if (IsBundledPlugin(name, assemblyGuid)) return NotFound();   // before any repository fetch
/// var packages = await _installationManager.GetAvailablePackages();
/// var result = _installationManager.FilterPackages(packages, name, assemblyGuid ?? default).FirstOrDefault();
/// if (result is null) return NotFound();
/// ```
///
/// `FilterPackages` treats guid and name as **alternatives** and the guid wins,
/// so a supplied `assemblyGuid` selects on its own; an all-zeros guid is
/// `IsEmpty()` and falls through to the name. The guid is bound by ASP.NET as a
/// `Guid?`, so its accepted spellings are exactly `Guid.TryParse`'s and anything
/// else is a `400` from model binding — which is
/// [`parse_dotnet_guid`](ferrofin_util::guid_extensions::parse_dotnet_guid), not
/// `Uuid::parse_str`. The two are NOT the same set, measured live against the
/// 10.11.8 oracle: `Uuid::parse_str` rejects the parenthesised `(guid)` and
/// hex-object `{0x…}` spellings .NET takes, and accepts a `urn:uuid:` prefix
/// .NET refuses. String-comparing one spelling was the original bug — Ferrofin
/// serialises every guid dashless, so the value the dashboard echoes back out of
/// `/Plugins` never matched.
#[utoipa::path(
    get,
    path = "/Packages/{name}",
    params(("name" = String, Path, description = "Package name")),
    responses(
        (status = 200, description = "Package returned", body = PackageInfo),
        (status = 404, description = "Package not found")
    ),
    tag = "ferrofin"
)]
async fn get_package_info(
    State(state): State<AppState>,
    RequireAdmin(_auth): RequireAdmin,
    RequiredRouteString(name, _): RequiredRouteString<PackageName>,
    Query(query): Query<PackageInfoQuery>,
) -> Result<Json<PackageInfo>, ApiError> {
    let assembly_guid = parse_assembly_guid(query.assembly_guid.as_deref())?;
    let package = state
        .plugins
        .find_package(Some(name.as_str()), assembly_guid)
        .await?
        .ok_or_else(|| ApiError::NotFound(format!("package {name}")))?;
    Ok(Json(package))
}

/// Query parameters for `GET /Packages/{name}`.
#[derive(Debug, Default, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct PackageInfoQuery {
    /// Optional assembly GUID to disambiguate same-named packages.
    #[serde(default)]
    assembly_guid: Option<String>,
}

/// Query parameters for `POST /Packages/Installed/{name}` — what jellyfin-web
/// sends alongside the path name (all optional per the contract).
#[derive(Debug, Default, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct InstallPackageQuery {
    /// The package guid; wins over the name when present.
    #[serde(default)]
    assembly_guid: Option<String>,
    /// A specific version to install; newest when absent.
    #[serde(default)]
    version: Option<String>,
    /// Restrict resolution to one repository's versions.
    #[serde(default)]
    repository_url: Option<String>,
}

/// `POST /Packages/Installed/{name}` — install a package from the configured
/// repositories.
///
/// A plugin bundled with the server (`CanUninstall: false`) is a `404` before
/// any repository is fetched (`PackageController.IsBundledPlugin`).
///
/// The manager downloads, verifies (checksum + component validation), and
/// stages the WASM plugin; it activates on the next restart
/// (`SystemInfo.HasPendingRestart` flips true, matching Jellyfin's flow).
#[utoipa::path(
    post,
    path = "/Packages/Installed/{name}",
    params(
        ("name" = String, Path, description = "Package name"),
        ("assemblyGuid" = Option<String>, Query, description = "Package guid (wins over name)"),
        ("version" = Option<String>, Query, description = "Version to install (newest when absent)"),
        ("repositoryUrl" = Option<String>, Query, description = "Restrict to one repository"),
    ),
    responses(
        (status = 204, description = "Package installed; restart required to activate"),
        (status = 404, description = "No such package or version"),
    ),
    tag = "ferrofin"
)]
async fn install_package(
    State(state): State<AppState>,
    RequireAdmin(auth): RequireAdmin,
    RequiredRouteString(name, _): RequiredRouteString<PackageName>,
    Query(query): Query<InstallPackageQuery>,
) -> Result<StatusCode, ApiError> {
    require_admin(&state, &auth).await?;
    let assembly_guid = parse_assembly_guid(query.assembly_guid.as_deref())?;
    state
        .plugins
        .install_package(
            &name,
            assembly_guid,
            query.version.as_deref().filter(|v| !v.is_empty()),
            query.repository_url.as_deref().filter(|r| !r.is_empty()),
        )
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

/// `DELETE /Packages/Installing/{packageId}` — cancel a running install.
///
/// Installs are not tracked as cancellable, so this answers `404` for every
/// id.
#[utoipa::path(
    delete,
    path = "/Packages/Installing/{packageId}",
    params(("packageId" = String, Path, description = "Package id")),
    responses((status = 404, description = "No such active installation")),
    tag = "ferrofin"
)]
async fn cancel_package_installation(
    State(state): State<AppState>,
    RequireAdmin(auth): RequireAdmin,
    Path(DotnetGuid(package_id)): Path<DotnetGuid>,
) -> Result<StatusCode, ApiError> {
    require_admin(&state, &auth).await?;
    // TODO(gl-844): track an install while its `POST /Packages/Installed/{name}`
    // runs, cancel it here and answer `204`, as upstream's `CancelInstallation`
    // does.
    Err(ApiError::NotFound(format!("installation {package_id}")))
}

/// Credential-bearing request headers a guest must never see (the WIT
/// guarantees the resolved identity fields are the only auth facts).
const CREDENTIAL_HEADERS: [&str; 5] = [
    "authorization",
    "cookie",
    "x-emby-token",
    "x-emby-authorization",
    "x-mediabrowser-token",
];

/// Response headers the guest never sets. Framing and hop-by-hop headers
/// belong to the transport (forwarding them fights hyper's own framing). The
/// rest decide what a browser lets the response do on the server's origin,
/// where jellyfin-web keeps every user's token, so the host owns them: no
/// cookies, no wiping the origin's storage, and the policy below.
const RESERVED_RESPONSE_HEADERS: [&str; 11] = [
    "content-length",
    "transfer-encoding",
    "connection",
    "keep-alive",
    "upgrade",
    "te",
    "trailer",
    "set-cookie",
    "clear-site-data",
    "content-security-policy",
    "x-content-type-options",
];

/// The policy on every plugin-routed response: a document the guest serves
/// runs in an opaque origin (`sandbox` without `allow-same-origin`), so its
/// script cannot read the server origin's storage or cookies. Assets and API
/// answers a settings page fetches are unaffected (a CSP binds the document
/// it arrives with).
const PLUGIN_CONTENT_SECURITY_POLICY: &str = "sandbox allow-scripts allow-forms allow-popups";

/// Max inbound body for a plugin-routed request — an abuse guard on an
/// anonymous surface, not a tuning knob (plugin APIs move JSON, not media).
const PLUGIN_REQUEST_BODY_MAX: usize = 1024 * 1024;

/// `ANY /Plugins/{pluginId}/web/{*path}` — a runtime plugin's own URL space.
///
/// Reachable WITHOUT authentication (plugin pages load assets via plain
/// `<script src>` tags, exactly like upstream plugin controllers marked
/// `[AllowAnonymous]`); the caller's resolved identity is forwarded so the
/// GUEST gates sensitive paths. The guest runs sandboxed, deadline-bound and
/// breaker-protected; unknown or disabled plugins 404, and a plugin with no
/// room for another request answers 503 at once rather than queueing it.
async fn plugin_web_request(
    axum::extract::State(state): axum::extract::State<AppState>,
    method: axum::http::Method,
    Path((DotnetGuid(plugin_id), rest)): Path<(DotnetGuid, String)>,
    axum::extract::RawQuery(raw_query): axum::extract::RawQuery,
    headers: axum::http::HeaderMap,
    request: axum::extract::Request,
) -> Result<Response, ApiError> {
    let Some(dispatch) = state.plugin_routes.clone() else {
        return Err(ApiError::NotFound("no runtime plugin host".to_owned()));
    };
    // The caller's identity, resolved by the auth middleware — forwarded as
    // plain facts, never the token, and only when Jellyfin's default policy
    // admits the caller (an upstream `[Authorize]` plugin controller never
    // sees one it rejects): a disabled account, a remote call without remote
    // access, or a child outside its schedule reaches the guest as anonymous.
    let (parts, body) = request.into_parts();
    let resolved = parts
        .extensions
        .get::<ferrofin_traits::options::AuthorizationInfo>()
        .cloned()
        .filter(|info| info.is_authenticated);
    let auth = match resolved {
        Some(info) => crate::auth::default_authorization(info, &parts, &state, true)
            .await
            .ok(),
        None => None,
    };
    let is_admin = match &auth {
        Some(info) => crate::auth::is_administrator_identity(&state, info)
            .await
            .unwrap_or(false),
        None => false,
    };
    let body = axum::body::to_bytes(body, PLUGIN_REQUEST_BODY_MAX)
        .await
        .map_err(|_| {
            ApiError::BadRequest(format!(
                "request body exceeds the {PLUGIN_REQUEST_BODY_MAX}-byte plugin route limit"
            ))
        })?;
    // The WIT guarantees a guest NEVER sees credentials: strip the auth
    // headers and the `api_key` query parameter before forwarding — the
    // resolved identity fields are the only auth facts a plugin gets.
    let query = raw_query
        .unwrap_or_default()
        .split('&')
        .filter(|pair| {
            form_urlencoded::parse(pair.as_bytes())
                .next()
                .is_none_or(|(key, _)| {
                    !key.eq_ignore_ascii_case("api_key") && !key.eq_ignore_ascii_case("apikey")
                })
        })
        .collect::<Vec<_>>()
        .join("&");
    let web_request = ferrofin_traits::plugins::PluginWebRequest {
        method: method.to_string(),
        path: format!("/{rest}"),
        query,
        headers: headers
            .iter()
            .filter(|(n, _)| !CREDENTIAL_HEADERS.contains(&n.as_str()))
            .map(|(n, v)| {
                (
                    n.to_string(),
                    String::from_utf8_lossy(v.as_bytes()).into_owned(),
                )
            })
            .collect(),
        body: (!body.is_empty()).then(|| body.to_vec()),
        user_id: auth
            .as_ref()
            .and_then(|info| info.user.as_ref())
            .and_then(|u| Uuid::parse_str(&u.id).ok()),
        is_admin,
        is_authenticated: auth.is_some(),
    };
    let Some(reply) = dispatch.handle(plugin_id, web_request).await? else {
        return Err(ApiError::NotFound(format!("plugin {plugin_id}")));
    };
    let mut response = axum::http::Response::builder()
        .status(
            axum::http::StatusCode::from_u16(reply.status)
                .unwrap_or(axum::http::StatusCode::INTERNAL_SERVER_ERROR),
        )
        .header(axum::http::header::X_CONTENT_TYPE_OPTIONS, "nosniff")
        .header(
            axum::http::header::CONTENT_SECURITY_POLICY,
            PLUGIN_CONTENT_SECURITY_POLICY,
        );
    for (name, value) in reply.headers {
        // Invalid guest-supplied header names/values are dropped, not fatal.
        if RESERVED_RESPONSE_HEADERS
            .iter()
            .any(|r| name.eq_ignore_ascii_case(r))
        {
            continue;
        }
        if let (Ok(n), Ok(v)) = (
            axum::http::HeaderName::try_from(name.as_str()),
            axum::http::HeaderValue::try_from(value.as_str()),
        ) {
            response = response.header(n, v);
        }
    }
    Ok(response
        .body(axum::body::Body::from(reply.body))
        .unwrap_or_else(|_| axum::http::StatusCode::INTERNAL_SERVER_ERROR.into_response()))
}

/// Registers this controller's real routes onto `router`.
pub fn register(router: Router<AppState>) -> Router<AppState> {
    router
        .route("/Plugins", get(get_plugins))
        .route(
            "/Plugins/{pluginId}/Configuration",
            // A settings page saves its whole configuration in one request
            // (JavaScript Injector keeps every script in it), which Kestrel
            // takes up to its default request size.
            get(get_plugin_configuration)
                .post(update_plugin_configuration.layer(upload_body_limit())),
        )
        .route(
            "/Plugins/{pluginId}/HttpOrigins",
            get(get_plugin_http_origins)
                .put(put_plugin_http_origins)
                .post(put_plugin_http_origins),
        )
        .route("/Plugins/{pluginId}/{version}/Enable", post(enable_plugin))
        .route(
            "/Plugins/{pluginId}/{version}/Disable",
            post(disable_plugin),
        )
        .route("/Plugins/{pluginId}", delete(uninstall_plugin))
        .route(
            "/Plugins/{pluginId}/{version}",
            delete(uninstall_plugin_by_version),
        )
        .route("/Plugins/{pluginId}/{version}/Image", get(get_plugin_image))
        .route("/Plugins/{pluginId}/Manifest", post(get_plugin_manifest))
        .route(
            "/Repositories",
            get(get_repositories).post(set_repositories),
        )
        .route("/Packages", get(get_packages))
        .route("/Packages/{name}", get(get_package_info))
        .route("/Packages/Installed/{name}", post(install_package))
        .route(
            "/Packages/Installing/{packageId}",
            delete(cancel_package_installation),
        )
        // The runtime plugins' own URL space (any method — the guest routes).
        .route(
            "/Plugins/{pluginId}/web/{*path}",
            axum::routing::any(plugin_web_request),
        )
}

crate::query::query_parameters! {
    PackageInfoQuery {} => [("get", "/Packages/{name}")];
    InstallPackageQuery {} => [("post", "/Packages/Installed/{name}")];
}

#[cfg(test)]
mod tests {
    use super::{parse_assembly_guid, without_nulls};

    /// A document with no null property, and one that is not JSON, are served
    /// byte for byte, key order included; only a null property is dropped.
    #[test]
    fn only_a_document_with_null_properties_is_rewritten() {
        let ordered = br#"{"Zed":1,"Alpha":[null,{"b":2}]}"#.to_vec();
        assert_eq!(without_nulls(ordered.clone()), ordered);
        let not_json = b"not json".to_vec();
        assert_eq!(without_nulls(not_json.clone()), not_json);
        let stripped: serde_json::Value =
            serde_json::from_slice(&without_nulls(br#"{"Zed":null,"Alpha":1}"#.to_vec()))
                .expect("json");
        assert_eq!(stripped, serde_json::json!({"Alpha": 1}));
    }

    /// ASP.NET's `SimpleTypeModelBinder` runs a query value through
    /// `TypeConverter.ConvertFrom`, which trims — so absent, empty and
    /// whitespace-only all reach the action as `null`, and only a non-blank
    /// unparseable value is a binding failure.
    ///
    /// Measured on the parity pair before the whitespace arm was ported:
    /// `GET /Packages/{name}?assemblyGuid=%20` was 400 on Ferrofin and 200 on
    /// Jellyfin. The row was recorded deep-verified while that divergence was
    /// live, which is what this test exists to stop.
    #[test]
    fn a_blank_assembly_guid_binds_to_none_the_way_asp_net_does() {
        for blank in [None, Some(""), Some(" "), Some("   "), Some("\t")] {
            assert_eq!(
                parse_assembly_guid(blank).expect("blank binds, never 400"),
                None,
                "blank spelling {blank:?} must bind to None"
            );
        }
    }

    #[test]
    fn a_real_assembly_guid_still_parses_and_junk_is_still_a_400() {
        let parsed = parse_assembly_guid(Some("a9d1d2d0-0000-4000-8000-000000000000"))
            .expect("a valid guid parses");
        assert!(parsed.is_some());
        // Surrounding whitespace is trimmed, not rejected — same converter.
        assert_eq!(
            parse_assembly_guid(Some(" a9d1d2d0-0000-4000-8000-000000000000 "))
                .expect("a padded guid parses"),
            parsed
        );
        assert!(
            parse_assembly_guid(Some("not-a-guid")).is_err(),
            "a non-blank unparseable value is still a binding failure"
        );
    }
}
