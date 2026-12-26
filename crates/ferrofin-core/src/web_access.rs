//! Client access settings persisted in `FerrofinMeta`.

use std::sync::{Arc, RwLock};

use async_trait::async_trait;
use ferrofin_db::Database;
use ferrofin_model::client_access::{ClientAccessMode, ClientAccessSettings, ClientRuleKind};
use ferrofin_traits::client_access::{allows, classify_client};
use ferrofin_traits::error::ServiceError;
use ferrofin_traits::web_access::{ALLOW_WEB_LOGIN_META_KEY, WebAccessPolicy};
use tokio::sync::Mutex;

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
                    if !matches!(
                        rule.value.as_str(),
                        "pc" | "ios" | "android" | "tv" | "web" | "other"
                    ) {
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
}
