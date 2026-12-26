//! Client classification and administrator access settings.

use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

/// Type of device used by the app.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum ClientPlatform {
    /// Desktop or laptop computer.
    Pc,
    /// Apple phone or tablet.
    Ios,
    /// Android mobile device.
    Android,
    /// Television or streaming box.
    Tv,
    /// Browser frontend.
    Web,
    /// Another or unidentified type of device.
    #[default]
    Other,
}

impl ClientPlatform {
    /// Stable storage and wire label.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Pc => "pc",
            Self::Ios => "ios",
            Self::Android => "android",
            Self::Tv => "tv",
            Self::Web => "web",
            Self::Other => "other",
        }
    }

    /// Parses the stored platform label.
    #[must_use]
    pub fn from_key(value: &str) -> Self {
        match value {
            "pc" => Self::Pc,
            "ios" => Self::Ios,
            "android" => Self::Android,
            "tv" => Self::Tv,
            "web" => Self::Web,
            _ => Self::Other,
        }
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
}

impl Default for ClientAccessSettings {
    fn default() -> Self {
        Self {
            mode: ClientAccessMode::Disabled,
            allow_web_login: true,
            allow_unknown: false,
            blacklist: Vec::new(),
            whitelist: Vec::new(),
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
