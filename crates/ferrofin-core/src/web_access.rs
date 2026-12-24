//! [`FerrofinWebAccessPolicy`] — `FerrofinMeta`-persisted implementation of
//! [`WebAccessPolicy`].

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use async_trait::async_trait;
use ferrofin_db::Database;
use ferrofin_traits::error::ServiceError;
use ferrofin_traits::web_access::{ALLOW_WEB_LOGIN_META_KEY, WebAccessPolicy};

fn meta_err(err: ferrofin_db::DbError) -> ServiceError {
    ServiceError::backend(format!("FerrofinMeta: {err}"))
}

/// Live toggle persisted in `FerrofinMeta` (`Key = "allow_web_login"`).
#[derive(Clone, Debug)]
pub struct FerrofinWebAccessPolicy {
    db: Database,
    allow_web_login: Arc<AtomicBool>,
}

impl FerrofinWebAccessPolicy {
    /// Loads the persisted toggle from `FerrofinMeta` (defaults to `true` when
    /// unset).
    ///
    /// # Errors
    /// Returns a [`ServiceError`] if reading `FerrofinMeta` fails.
    pub async fn load(db: Database) -> Result<Self, ServiceError> {
        let raw = db
            .meta_get(ALLOW_WEB_LOGIN_META_KEY)
            .await
            .map_err(meta_err)?;
        let allow = !matches!(raw.as_deref(), Some("false" | "0"));
        Ok(Self {
            db,
            allow_web_login: Arc::new(AtomicBool::new(allow)),
        })
    }
}

#[async_trait]
impl WebAccessPolicy for FerrofinWebAccessPolicy {
    fn allow_web_login(&self) -> bool {
        self.allow_web_login.load(Ordering::Relaxed)
    }

    async fn set_allow_web_login(&self, allow: bool) -> Result<bool, ServiceError> {
        let val = if allow { "true" } else { "false" };
        self.db
            .meta_set(ALLOW_WEB_LOGIN_META_KEY, val)
            .await
            .map_err(meta_err)?;
        self.allow_web_login.store(allow, Ordering::Relaxed);
        Ok(allow)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
