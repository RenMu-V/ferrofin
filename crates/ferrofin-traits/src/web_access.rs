//! Web-client login/access policy trait and client classifier.
//!
//! When administrators disable web login for regular users, browser frontends
//! (`Jellyfin Web`, `Emby Web`, etc.) are blocked for non-administrator
//! accounts while native/third-party clients (Yamby, Infuse, VidHub,
//! SenPlayer, etc.) and administrator accounts continue to work normally.

use async_trait::async_trait;
use ferrofin_model::client_access::{ClientAccessMode, ClientAccessSettings};

use crate::client_access::{allows, classify_client};
use crate::error::ServiceError;

/// Key stored in `FerrofinMeta` (`"true"` or `"false"`; absent means `"true"`).
pub const ALLOW_WEB_LOGIN_META_KEY: &str = "allow_web_login";

/// Returns `true` when `client` identifies a browser web client (e.g.
/// `Jellyfin Web`, `Emby Web`, `Jellyfin Vue`, `Web`).
///
/// Native/third-party clients such as `Yamby`, `Infuse`, `VidHub`,
/// `SenPlayer`, `Fileball`, `Swiftfin`, `Findroid`, and official mobile/desktop
/// apps return `false`.
#[must_use]
pub fn is_web_client(client: &str) -> bool {
    let trimmed = client.trim();
    if trimmed.is_empty() {
        return false;
    }
    let lower = trimmed.to_ascii_lowercase();
    matches!(
        lower.as_str(),
        "web" | "jellyfin web" | "emby web" | "jellyfin vue"
    ) || lower.ends_with(" web")
        || lower.ends_with("-web")
        || lower.ends_with("_web")
}

/// Live server-wide web-login access policy.
#[async_trait]
pub trait WebAccessPolicy: Send + Sync {
    /// Whether non-administrator users may log in and browse via web clients.
    fn allow_web_login(&self) -> bool;

    /// Persists and immediately activates the web-login toggle.
    async fn set_allow_web_login(&self, allow: bool) -> Result<bool, ServiceError>;

    /// Returns a snapshot of the current client access settings.
    fn client_settings(&self) -> ClientAccessSettings {
        ClientAccessSettings {
            allow_web_login: self.allow_web_login(),
            ..ClientAccessSettings::default()
        }
    }

    /// Whether the selected mode requires signed-in traffic on media endpoints.
    fn client_rules_enabled(&self) -> bool {
        self.client_settings().mode != ClientAccessMode::default()
    }

    /// Evaluates the current rules for a regular user.
    fn allows_client(&self, client: &str, device: &str, user_agent: &str) -> bool {
        let settings = self.client_settings();
        if !settings.allow_web_login && is_web_client(client) {
            return false;
        }
        if settings.allow_web_login && settings.mode == ClientAccessMode::default() {
            return true;
        }
        allows(&settings, &classify_client(client, device, user_agent))
    }

    /// Persists the full settings and immediately publishes them to readers.
    async fn set_client_settings(
        &self,
        _settings: ClientAccessSettings,
    ) -> Result<ClientAccessSettings, ServiceError> {
        Err(ServiceError::backend("client access settings unavailable"))
    }

    /// Returns the effective concurrent playback stream limit for `user_id` (`0` = unlimited).
    fn effective_max_streams(&self, user_id: uuid::Uuid) -> u32 {
        let settings = self.client_settings();
        if let Some(&limit) = settings
            .user_max_streams
            .get(&user_id.hyphenated().to_string())
            .or_else(|| settings.user_max_streams.get(&user_id.simple().to_string()))
        {
            return limit;
        }
        settings.max_concurrent_streams
    }
}

fn _assert_object_safe(_: &dyn WebAccessPolicy) {}

#[cfg(test)]
mod tests {
    use super::is_web_client;

    #[test]
    fn classifies_web_vs_native_clients() {
        for web in [
            "Jellyfin Web",
            "jellyfin web",
            "Emby Web",
            "Web",
            "Jellyfin Vue",
            "Finamp Web",
            "my-web",
        ] {
            assert!(is_web_client(web), "{web} should be treated as web");
        }
        for native in [
            "",
            "Yamby",
            "Infuse",
            "Infuse-Direct",
            "VidHub",
            "SenPlayer",
            "Fileball",
            "Forward",
            "Swiftfin",
            "Findroid",
            "Jellyfin Android",
            "Jellyfin iOS",
            "Jellyfin Media Player",
        ] {
            assert!(
                !is_web_client(native),
                "{native} should be allowed as native client"
            );
        }
    }
}
