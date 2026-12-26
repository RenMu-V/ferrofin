//! Shared client detection for access checks and playback statistics.

use ferrofin_model::client_access::{
    ClientAccessMode, ClientAccessRule, ClientAccessSettings, ClientPlatform, ClientRuleKind,
};

use crate::web_access::is_web_client;

/// Message returned when the server-wide policy denies a client.
pub const CLIENT_ACCESS_DENIED: &str = "当前客户端访问受限，请使用服务器允许的客户端";

/// Normalized client identity and the bounded inputs used to classify it.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ClientProfile {
    /// Type of device used by the app.
    pub platform: ClientPlatform,
    /// Canonical app name, or the reported name of an unrecognized app.
    pub app: String,
    /// Original client label.
    pub raw_client: String,
    /// Original device label.
    pub device: String,
    /// HTTP user agent.
    pub user_agent: String,
}

impl Default for ClientProfile {
    fn default() -> Self {
        classify_client("", "", "")
    }
}

fn starts_with_alias(value: &str, alias: &str) -> bool {
    let Some(prefix) = value.get(..alias.len()) else {
        return false;
    };
    prefix.eq_ignore_ascii_case(alias)
        && value.get(alias.len()..).is_some_and(|suffix| {
            suffix.is_empty() || suffix.starts_with([' ', '-', '_', '/', '(', '.'])
        })
}

fn bounded(value: &str) -> String {
    value.trim().chars().take(160).collect()
}

/// Classifies the application and device independently from reported attributes.
#[must_use]
#[allow(clippy::too_many_lines)]
pub fn classify_client(client: &str, device: &str, user_agent: &str) -> ClientProfile {
    let raw_client = bounded(client);
    let device = bounded(device);
    let claim = raw_client.to_ascii_lowercase();
    let device_key = device.to_ascii_lowercase();
    let user_agent: String = user_agent.trim().chars().take(320).collect();
    let agent = user_agent.to_ascii_lowercase();
    let source = if claim.is_empty() { &agent } else { &claim };
    let known = [
        (
            "jellyfin android tv",
            "Jellyfin Android TV",
            ClientPlatform::Tv,
        ),
        (
            "jellyfin androidtv",
            "Jellyfin Android TV",
            ClientPlatform::Tv,
        ),
        (
            "jellyfin android",
            "Jellyfin Android",
            ClientPlatform::Android,
        ),
        ("jellyfin ios", "Jellyfin iOS", ClientPlatform::Ios),
        (
            "jellyfin media player",
            "Jellyfin Media Player",
            ClientPlatform::Pc,
        ),
        ("jellyfin roku", "Jellyfin Roku", ClientPlatform::Tv),
        (
            "jellyfin desktop",
            "Jellyfin Media Player",
            ClientPlatform::Pc,
        ),
        ("jellyfin web", "Jellyfin Web", ClientPlatform::Web),
        ("jellyfin vue", "Jellyfin Vue", ClientPlatform::Web),
        ("emby web", "Emby Web", ClientPlatform::Web),
        ("emby theater", "Emby Theater", ClientPlatform::Pc),
        ("emby for android tv", "Emby Android TV", ClientPlatform::Tv),
        ("emby android tv", "Emby Android TV", ClientPlatform::Tv),
        ("emby", "Emby", ClientPlatform::Other),
        ("yamby", "Yamby", ClientPlatform::Android),
        ("yambytv", "Yamby", ClientPlatform::Tv),
        ("hills", "Hills", ClientPlatform::Other),
        ("hillstv", "Hills", ClientPlatform::Tv),
        ("infuse", "Infuse", ClientPlatform::Other),
        ("vidhub", "VidHub", ClientPlatform::Other),
        ("senplayer", "SenPlayer", ClientPlatform::Ios),
        ("fileball", "Fileball", ClientPlatform::Ios),
        ("forward", "Forward", ClientPlatform::Ios),
        ("swiftfin", "Swiftfin", ClientPlatform::Ios),
        ("afusekt", "AfuseKt", ClientPlatform::Android),
        ("findroid", "Findroid", ClientPlatform::Android),
        ("tsukimi", "Tsukimi", ClientPlatform::Pc),
        ("kodi", "Kodi", ClientPlatform::Other),
        ("finamp", "Finamp", ClientPlatform::Other),
        ("Ferrofin Admin", "Ferrofin Admin", ClientPlatform::Android),
        ("curl", "curl", ClientPlatform::Other),
        ("aria2", "aria2", ClientPlatform::Other),
        ("wget", "wget", ClientPlatform::Other),
        ("python-requests", "python-requests", ClientPlatform::Other),
    ];
    let identified = known
        .iter()
        .find(|(alias, _, _)| starts_with_alias(source, alias));
    let default_platform = identified.map_or(ClientPlatform::Other, |(_, _, platform)| *platform);
    let has = |markers: &[&str]| {
        markers.iter().any(|mark| {
            [&claim, &device_key, &agent]
                .iter()
                .any(|value| value.contains(mark))
        })
    };
    let browser = claim.is_empty() && identified.is_none() && agent.starts_with("mozilla/");
    let platform = if is_web_client(&claim) || default_platform == ClientPlatform::Web {
        ClientPlatform::Web
    } else if default_platform == ClientPlatform::Tv
        || has(&[
            "apple tv",
            "appletv",
            "tvos",
            "android tv",
            "androidtv",
            "google tv",
            "shield",
            "mi box",
            "mibox",
            "bravia",
            "fire tv",
            "firetv",
            "aftmm",
            "aftss",
            "webos",
            "tizen",
            "roku",
            "hills tv",
            "yamby tv",
        ])
    {
        ClientPlatform::Tv
    } else if browser {
        ClientPlatform::Web
    } else if has(&["iphone", "ipad", "ipados", " ios", "-ios"]) || device_key == "ios" {
        ClientPlatform::Ios
    } else if has(&["android"]) {
        ClientPlatform::Android
    } else if has(&[
        "windows",
        "macos",
        "macintosh",
        "mac os",
        "linux",
        "desktop",
        "x11",
    ]) {
        ClientPlatform::Pc
    } else {
        default_platform
    };
    let app = if let Some((_, canonical, _)) = identified {
        (*canonical).to_owned()
    } else if !raw_client.is_empty() {
        raw_client.clone()
    } else if browser {
        "Browser".to_owned()
    } else {
        "Unknown".to_owned()
    };
    ClientProfile {
        platform,
        app,
        raw_client,
        device,
        user_agent,
    }
}

fn matches_rule(rule: &ClientAccessRule, profile: &ClientProfile) -> bool {
    let value = rule.value.trim();
    if value.is_empty() {
        return false;
    }
    match rule.kind {
        ClientRuleKind::App => profile.app.eq_ignore_ascii_case(value),
        ClientRuleKind::Platform => profile.platform.as_str().eq_ignore_ascii_case(value),
        ClientRuleKind::Keyword => [&profile.raw_client, &profile.device, &profile.user_agent]
            .iter()
            .any(|text| {
                text.as_bytes()
                    .windows(value.len())
                    .any(|part| part.eq_ignore_ascii_case(value.as_bytes()))
            }),
    }
}

/// Evaluates the effective access rules for a regular user.
#[must_use]
pub fn allows(settings: &ClientAccessSettings, profile: &ClientProfile) -> bool {
    if !settings.allow_web_login
        && (is_web_client(&profile.raw_client) || profile.platform == ClientPlatform::Web)
    {
        return false;
    }
    match settings.mode {
        ClientAccessMode::Disabled => true,
        ClientAccessMode::Blacklist => !settings
            .blacklist
            .iter()
            .any(|rule| matches_rule(rule, profile)),
        ClientAccessMode::Whitelist => {
            (settings.allow_unknown && profile.app == "Unknown" && profile.raw_client.is_empty())
                || settings
                    .whitelist
                    .iter()
                    .any(|rule| matches_rule(rule, profile))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identifies_app_aliases_independently_of_device() {
        for (client, device, agent, app, platform) in [
            ("InFuSe-Direct", "AppleTV", "", "Infuse", ClientPlatform::Tv),
            ("Infuse-Library", "iPad", "", "Infuse", ClientPlatform::Ios),
            ("Infuse", "Macintosh", "", "Infuse", ClientPlatform::Pc),
            (
                "yamby-android",
                "Pixel",
                "",
                "Yamby",
                ClientPlatform::Android,
            ),
            ("Hills TV", "Chromecast", "", "Hills", ClientPlatform::Tv),
            (
                "SomePlayer",
                "iPhone",
                "",
                "SomePlayer",
                ClientPlatform::Ios,
            ),
            ("", "", "curl/8", "curl", ClientPlatform::Other),
            (
                "",
                "",
                "Mozilla/5.0 (Windows NT 10.0)",
                "Browser",
                ClientPlatform::Web,
            ),
            ("", "", "", "Unknown", ClientPlatform::Other),
            (
                "Ferrofin Admin",
                "",
                "",
                "Ferrofin Admin",
                ClientPlatform::Android,
            ),
        ] {
            let profile = classify_client(client, device, agent);
            assert_eq!((profile.app.as_str(), profile.platform), (app, platform));
        }
    }

    #[test]
    fn web_toggle_and_active_list_apply_together() {
        let mut settings = ClientAccessSettings {
            allow_web_login: false,
            mode: ClientAccessMode::Whitelist,
            whitelist: vec![
                ClientAccessRule {
                    kind: ClientRuleKind::App,
                    value: "INFUSE".to_owned(),
                },
                ClientAccessRule {
                    kind: ClientRuleKind::Platform,
                    value: "web".to_owned(),
                },
            ],
            ..Default::default()
        };
        assert!(allows(
            &settings,
            &classify_client("Infuse-Direct", "Apple TV", "")
        ));
        assert!(!allows(
            &settings,
            &classify_client("Jellyfin Web", "Chrome", "")
        ));
        assert!(!allows(&settings, &ClientProfile::default()));
        settings.allow_unknown = true;
        assert!(allows(&settings, &ClientProfile::default()));
        settings.mode = ClientAccessMode::Blacklist;
        settings.blacklist.push(ClientAccessRule {
            kind: ClientRuleKind::Keyword,
            value: "PYTHON-REQUESTS".to_owned(),
        });
        assert!(!allows(
            &settings,
            &classify_client("Unlisted app", "", "python-requests/2")
        ));
        assert!(allows(&settings, &classify_client("Unlisted app", "", "")));
    }
}
