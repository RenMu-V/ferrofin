//! Client classification and administrator access settings.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

/// Type of device used by the app.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum ClientPlatform {
    /// Apple iPhone or iPod running iOS.
    Ios,
    /// Apple iPad running iPadOS.
    Ipados,
    /// Apple Mac running macOS.
    Macos,
    /// Microsoft Windows desktop or laptop.
    Windows,
    /// Linux desktop, handheld, or ChromeOS device.
    Linux,
    /// Android phone or tablet (including HarmonyOS Android-compatible clients).
    Android,
    /// Apple TV running tvOS.
    Tvos,
    /// Android TV / Google TV / Fire TV streaming box or television.
    Androidtv,
    /// Other smart TV or set-top box (webOS, Tizen, Roku, CoreELEC, etc.).
    Tv,
    /// Browser frontend.
    Web,
    /// Generic desktop computer when the specific OS cannot be determined.
    Pc,
    /// Another or unidentified type of device.
    #[default]
    Other,
}

impl ClientPlatform {
    /// Stable storage and wire label.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Ios => "ios",
            Self::Ipados => "ipados",
            Self::Macos => "macos",
            Self::Windows => "windows",
            Self::Linux => "linux",
            Self::Android => "android",
            Self::Tvos => "tvos",
            Self::Androidtv => "androidtv",
            Self::Tv => "tv",
            Self::Web => "web",
            Self::Pc => "pc",
            Self::Other => "other",
        }
    }

    /// Parses the stored platform label.
    #[must_use]
    pub fn from_key(value: &str) -> Self {
        match value {
            "ios" => Self::Ios,
            "ipados" => Self::Ipados,
            "macos" => Self::Macos,
            "windows" => Self::Windows,
            "linux" => Self::Linux,
            "android" => Self::Android,
            "tvos" => Self::Tvos,
            "androidtv" => Self::Androidtv,
            "tv" => Self::Tv,
            "web" => Self::Web,
            "pc" => Self::Pc,
            _ => Self::Other,
        }
    }

    /// Returns `true` when `value` is a recognized lowercase platform key.
    #[must_use]
    pub fn is_valid_key(value: &str) -> bool {
        matches!(
            value,
            "ios"
                | "ipados"
                | "macos"
                | "windows"
                | "linux"
                | "android"
                | "tvos"
                | "androidtv"
                | "tv"
                | "web"
                | "pc"
                | "other"
        )
    }
}

/// Selects the list applied to non-admin users.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum ClientAccessMode {
    /// Neither list is active.
    #[default]
    Disabled,
    /// Deny clients that match a rule.
    Blacklist,
    /// Allow clients that match a rule.
    Whitelist,
}

/// Attribute a rule compares.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum ClientRuleKind {
    /// Exact canonical application name.
    App,
    /// Exact platform label.
    Platform,
    /// Substring of a reported client, device or user agent.
    Keyword,
}

/// One case-insensitive client access rule.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "PascalCase")]
pub struct ClientAccessRule {
    /// Attribute to compare.
    pub kind: ClientRuleKind,
    /// Text to compare with the selected attribute.
    pub value: String,
}

/// Server-wide client access settings for non-admin users.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "PascalCase")]
pub struct ClientAccessSettings {
    /// Active list selection.
    pub mode: ClientAccessMode,
    /// Whether browser clients may sign in and use authenticated routes.
    pub allow_web_login: bool,
    /// Deprecated compatibility flag; ignored in whitelist evaluation.
    #[serde(default)]
    pub allow_unknown: bool,
    /// Rules evaluated in blacklist mode.
    pub blacklist: Vec<ClientAccessRule>,
    /// Rules evaluated in whitelist mode.
    pub whitelist: Vec<ClientAccessRule>,
    /// Maximum concurrent video playback streams allowed per non-admin account (`0` = unlimited).
    #[serde(default)]
    pub max_concurrent_streams: u32,
    /// Optional per-user concurrent playback stream overrides keyed by hyphenated user UUID.
    /// Absent = inherit `max_concurrent_streams`; `0` = unlimited; `>= 1` = strict cap.
    #[serde(default)]
    pub user_max_streams: BTreeMap<String, u32>,
}

impl Default for ClientAccessSettings {
    fn default() -> Self {
        Self {
            mode: ClientAccessMode::Disabled,
            allow_web_login: true,
            allow_unknown: false,
            blacklist: Vec::new(),
            whitelist: Vec::new(),
            max_concurrent_streams: 0,
            user_max_streams: BTreeMap::new(),
        }
    }
}

/// Effective access for observed variants of a client.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum ClientAccessDecision {
    /// All observed variants are permitted.
    Allowed,
    /// All observed variants are denied.
    Blocked,
    /// Observed variants have different access outcomes.
    Mixed,
}
