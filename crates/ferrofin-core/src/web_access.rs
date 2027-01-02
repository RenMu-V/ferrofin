//! Client access settings persisted in `FerrofinMeta`.

use std::collections::BTreeMap;
use std::sync::{Arc, RwLock};

use async_trait::async_trait;
use ferrofin_db::Database;
use ferrofin_model::client_access::{
    ClientAccessMode, ClientAccessSettings, ClientPlatform, ClientRuleKind,
};
use ferrofin_traits::client_access::{allows, classify_client};
use ferrofin_traits::error::ServiceError;
use ferrofin_traits::web_access::{ALLOW_WEB_LOGIN_META_KEY, WebAccessPolicy};
use tokio::sync::Mutex;
use uuid::Uuid;

const SETTINGS_KEY: &str = "client_access";

/// Hot-reloaded settings for client rules and the legacy web-login toggle.
#[derive(Clone, Debug)]
pub struct FerrofinWebAccessPolicy {
    db: Database,
    settings: Arc<RwLock<ClientAccessSettings>>,
    updates: Arc<Mutex<()>>,
}

impl FerrofinWebAccessPolicy {
    /// Loads client rules and imports the legacy web-login toggle when needed.
    ///
    /// # Errors
    /// Returns a [`ServiceError`] if reading `FerrofinMeta` fails.
    pub async fn load(db: Database) -> Result<Self, ServiceError> {
        let raw = db
            .meta_get(ALLOW_WEB_LOGIN_META_KEY)
            .await
            .map_err(|err| ServiceError::backend(format!("FerrofinMeta: {err}")))?;
        let settings = match db.meta_get(SETTINGS_KEY).await.map_err(backend)? {
            Some(value) => serde_json::from_str(&value).map_err(backend)?,
            None => ClientAccessSettings {
                allow_web_login: !matches!(raw.as_deref(), Some("false" | "0")),
                ..ClientAccessSettings::default()
            },
        };
        Ok(Self {
            db,
            settings: Arc::new(RwLock::new(settings)),
            updates: Arc::new(Mutex::new(())),
        })
    }

    async fn persist(
        &self,
        settings: ClientAccessSettings,
    ) -> Result<ClientAccessSettings, ServiceError> {
        let raw = serde_json::to_string(&settings).map_err(backend)?;
        self.db
            .meta_set(SETTINGS_KEY, &raw)
            .await
            .map_err(backend)?;
        *self.settings.write().expect("client access settings lock") = settings.clone();
        Ok(settings)
    }
}

fn backend(error: impl std::fmt::Display) -> ServiceError {
    ServiceError::backend(format!("Client access settings: {error}"))
}

#[async_trait]
impl WebAccessPolicy for FerrofinWebAccessPolicy {
    fn allow_web_login(&self) -> bool {
        self.settings
            .read()
            .expect("client access settings lock")
            .allow_web_login
    }

    async fn set_allow_web_login(&self, allow: bool) -> Result<bool, ServiceError> {
        let _update = self.updates.lock().await;
        let mut settings = self.client_settings();
        settings.allow_web_login = allow;
        self.persist(settings).await?;
        Ok(allow)
    }

    fn client_settings(&self) -> ClientAccessSettings {
        self.settings
            .read()
            .expect("client access settings lock")
            .clone()
    }

    fn client_rules_enabled(&self) -> bool {
        self.settings
            .read()
            .expect("client access settings lock")
            .mode
            != ClientAccessMode::default()
    }

    fn allows_client(&self, client: &str, device: &str, agent: &str) -> bool {
        let settings = self.settings.read().expect("client access settings lock");
        if settings.allow_web_login && settings.mode == ClientAccessMode::default() {
            return true;
        }
        allows(&settings, &classify_client(client, device, agent))
    }

    async fn set_client_settings(
        &self,
        mut settings: ClientAccessSettings,
    ) -> Result<ClientAccessSettings, ServiceError> {
        settings.allow_unknown = false;
        if settings.max_concurrent_streams > 100 {
            return Err(ServiceError::invalid_input(
                "单账号同时播放路数上限不能超过 100",
            ));
        }
        let mut normalized_users = BTreeMap::new();
        for (raw_id, limit) in settings.user_max_streams {
            let parsed = Uuid::parse_str(raw_id.trim())
                .map_err(|_| ServiceError::invalid_input("单用户播放限制中的用户 ID 无效"))?;
            if limit > 100 {
                return Err(ServiceError::invalid_input(
                    "单用户同时播放路数上限不能超过 100",
                ));
            }
            normalized_users.insert(parsed.hyphenated().to_string(), limit);
        }
        settings.user_max_streams = normalized_users;
        for rules in [&mut settings.blacklist, &mut settings.whitelist] {
            if rules.len() > 100 {
                return Err(ServiceError::invalid_input("每个名单最多可设置 100 条规则"));
            }
            for rule in rules.iter_mut() {
                rule.value = rule.value.trim().to_owned();
                if rule.value.is_empty() || rule.value.chars().count() > 160 {
                    return Err(ServiceError::invalid_input("规则值需包含 1 至 160 个字符"));
                }
                if rule.kind == ClientRuleKind::Platform {
                    rule.value.make_ascii_lowercase();
                    if !ClientPlatform::is_valid_key(&rule.value) {
                        return Err(ServiceError::invalid_input("未知客户端平台"));
                    }
                }
            }
        }
        if settings.mode == ClientAccessMode::Whitelist && settings.whitelist.is_empty() {
            return Err(ServiceError::invalid_input(
                "白名单模式至少需要添加 1 条规则；若仅观察客户端分布请切换为「仅统计（不拦截）」",
            ));
        }
        let _update = self.updates.lock().await;
        self.persist(settings).await
    }

    fn effective_max_streams(&self, user_id: Uuid) -> u32 {
        let settings = self.settings.read().expect("client access settings lock");
        let hyphenated = user_id.hyphenated().to_string();
        if let Some(&limit) = settings.user_max_streams.get(&hyphenated) {
            return limit;
        }
        settings.max_concurrent_streams
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ferrofin_model::client_access::{ClientAccessMode, ClientAccessRule};

    #[tokio::test]
    async fn defaults_true_and_persists_across_reloads() {
        let db = Database::connect_in_memory().await.unwrap();
        db.run_migrations().await.unwrap();

        let p = FerrofinWebAccessPolicy::load(db.clone()).await.unwrap();
        assert!(p.allow_web_login());

        assert!(!p.set_allow_web_login(false).await.unwrap());
        assert!(!p.allow_web_login());

        let reloaded = FerrofinWebAccessPolicy::load(db.clone()).await.unwrap();
        assert!(!reloaded.allow_web_login());

        assert!(reloaded.set_allow_web_login(true).await.unwrap());
        assert!(reloaded.allow_web_login());
    }

    #[tokio::test]
    async fn preserves_legacy_toggle_and_both_lists_across_updates_and_reload() {
        let db = Database::connect_in_memory().await.unwrap();
        db.run_migrations().await.unwrap();
        db.meta_set(ALLOW_WEB_LOGIN_META_KEY, "false")
            .await
            .unwrap();
        let policy = FerrofinWebAccessPolicy::load(db.clone()).await.unwrap();
        let mut settings = policy.client_settings();
        assert!(!settings.allow_web_login);
        settings.mode = ClientAccessMode::Whitelist;
        settings.whitelist = vec![ClientAccessRule {
            kind: ClientRuleKind::App,
            value: " Infuse ".to_owned(),
        }];
        settings.blacklist = vec![ClientAccessRule {
            kind: ClientRuleKind::Platform,
            value: " TV ".to_owned(),
        }];
        let saved = policy.set_client_settings(settings).await.unwrap();
        assert!(policy.allows_client("Infuse-Library", "Apple TV", ""));
        assert!(!policy.allows_client("Hills TV", "Apple TV", ""));
        policy.set_allow_web_login(true).await.unwrap();
        let reloaded = FerrofinWebAccessPolicy::load(db).await.unwrap();
        assert_eq!(
            reloaded.client_settings(),
            ClientAccessSettings {
                allow_web_login: true,
                ..saved
            }
        );
    }

    #[tokio::test]
    async fn rejects_empty_whitelist_and_clears_allow_unknown() {
        let db = Database::connect_in_memory().await.unwrap();
        db.run_migrations().await.unwrap();
        let policy = FerrofinWebAccessPolicy::load(db).await.unwrap();

        let err = policy
            .set_client_settings(ClientAccessSettings {
                mode: ClientAccessMode::Whitelist,
                allow_unknown: true,
                ..Default::default()
            })
            .await
            .unwrap_err();
        assert!(matches!(err, ServiceError::InvalidInput(_)));

        let saved = policy
            .set_client_settings(ClientAccessSettings {
                mode: ClientAccessMode::Whitelist,
                allow_unknown: true,
                whitelist: vec![ClientAccessRule {
                    kind: ClientRuleKind::App,
                    value: "Infuse".to_owned(),
                }],
                ..Default::default()
            })
            .await
            .unwrap();
        assert!(!saved.allow_unknown);
        assert!(!policy.allows_client("", "", ""));
    }

    #[tokio::test]
    async fn persists_concurrent_stream_limits_and_per_user_overrides() {
        let db = Database::connect_in_memory().await.unwrap();
        db.run_migrations().await.unwrap();
        let policy = FerrofinWebAccessPolicy::load(db.clone()).await.unwrap();

        let vip = Uuid::new_v4();
        let normal = Uuid::new_v4();
        let capped = Uuid::new_v4();

        let mut user_max_streams = BTreeMap::new();
        user_max_streams.insert(vip.simple().to_string(), 0);
        user_max_streams.insert(capped.hyphenated().to_string(), 3);

        let saved = policy
            .set_client_settings(ClientAccessSettings {
                max_concurrent_streams: 1,
                user_max_streams,
                ..Default::default()
            })
            .await
            .unwrap();
        assert_eq!(saved.max_concurrent_streams, 1);
        assert_eq!(policy.effective_max_streams(normal), 1);
        assert_eq!(policy.effective_max_streams(vip), 0);
        assert_eq!(policy.effective_max_streams(capped), 3);

        let reloaded = FerrofinWebAccessPolicy::load(db).await.unwrap();
        assert_eq!(reloaded.effective_max_streams(normal), 1);
        assert_eq!(reloaded.effective_max_streams(vip), 0);
        assert_eq!(reloaded.effective_max_streams(capped), 3);

        let invalid = reloaded
            .set_client_settings(ClientAccessSettings {
                max_concurrent_streams: 101,
                ..Default::default()
            })
            .await
            .unwrap_err();
        assert!(matches!(invalid, ServiceError::InvalidInput(_)));
    }
}
