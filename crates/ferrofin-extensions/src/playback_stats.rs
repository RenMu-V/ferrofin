//! The **Playback Statistics** extension: exposes the admin playback dashboard
//! (`Dashboard → 播放统计`) backed by `/Ferrofin/Playback/*`.
//!
//! Like [`crate::ferrofin_settings`], this extension holds no background task
//! or provider hooks; it registers a `PluginConfigPage` visible in the
//! dashboard sidebar whose script fetches live sessions and historical stats
//! strictly from the admin-only `/Ferrofin/Playback/*` endpoints.

use std::sync::Arc;

use ferrofin_traits::plugins::{PluginConfigPage, PluginDescriptor};
use ferrofin_traits::tasks::ScheduledTask;
use uuid::Uuid;

use crate::{Extension, ExtensionContext};

/// Fixed plugin id in `/Plugins` for the Playback Statistics dashboard page.
pub const EXTENSION_ID: Uuid = Uuid::from_u128(0x7c4b_91e2_4a8d_4d1b_9f52_c8e4_3a10_7f91);

/// Admin playback statistics UI extension.
#[derive(Debug, Clone, Copy, Default)]
pub struct PlaybackStatsExtension;

impl Extension for PlaybackStatsExtension {
    fn id(&self) -> Uuid {
        EXTENSION_ID
    }

    fn descriptor(&self) -> PluginDescriptor {
        PluginDescriptor {
            id: EXTENSION_ID,
            name: "播放统计".to_owned(),
            version: crate::ferrofin_settings::plugin_version(ferrofin_health::build_version()),
            description:
                "管理员播放统计看板：实时在播、今日概览、用户播放榜与单部影片观看时长及完播率统计。"
                    .to_owned(),
            enabled: true,
            has_image: false,
            can_uninstall: false,
            configuration_file_name: None,
        }
    }

    fn default_config(&self) -> Vec<u8> {
        b"{}".to_vec()
    }

    fn config_pages(&self) -> Vec<PluginConfigPage> {
        vec![PluginConfigPage {
            name: "FerrofinPlaybackStats".to_owned(),
            bytes: include_bytes!(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/assets/ferrofin/playback_stats.html"
            ))
            .to_vec(),
            enable_in_main_menu: false,
            content_type: None,
            display_name: None,
            menu_icon: None,
        }]
    }

    fn tasks(&self, _cx: &ExtensionContext) -> Vec<Arc<dyn ScheduledTask>> {
        Vec::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn playback_stats_page_is_registered_and_renders_text_only() {
        let pages = PlaybackStatsExtension.config_pages();
        assert_eq!(pages.len(), 1);
        assert_eq!(pages[0].name, "FerrofinPlaybackStats");
        assert!(!pages[0].enable_in_main_menu);

        let html = String::from_utf8(pages[0].bytes.clone()).expect("UTF-8 HTML");
        assert!(html.contains(r#"<div data-role="page""#));
        assert!(html.contains("Ferrofin/Playback/Live"));
        assert!(html.contains("Ferrofin/Playback/Overview"));
        assert!(html.contains("Ferrofin/Playback/Users"));
        assert!(html.contains("Ferrofin/Playback/Items"));
        for sink in [
            "innerHTML",
            "outerHTML",
            "insertAdjacentHTML",
            "document.write",
            "createContextualFragment",
            ".html(",
        ] {
            assert!(!html.contains(sink), "the page must not use `{sink}`");
        }
    }
}
