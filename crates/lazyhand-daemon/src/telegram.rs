use std::sync::Arc;

use lazyhand_format::TelegramApprovalsConfig;
use lazyhand_policy::InteractionChannel;
use lazyhand_secrets::{Redactor, SecretProvider};

use crate::server::DaemonError;

pub(crate) async fn companion(
    cfg: &TelegramApprovalsConfig,
    secrets: &dyn SecretProvider,
    redactor: &Redactor,
) -> Result<Option<Arc<dyn InteractionChannel>>, DaemonError> {
    if !cfg.enabled {
        return Ok(None);
    }
    #[cfg(not(feature = "telegram"))]
    {
        let _ = (cfg, secrets, redactor);
        Err(DaemonError::Config(
            "Telegram approvals are not compiled into this lazyhand build".into(),
        ))
    }
    #[cfg(feature = "telegram")]
    {
        let connected = lazyhand_channels::telegram_companion(cfg, secrets)
            .await
            .map_err(DaemonError::Config)?;
        Ok(connected.map(|(channel, token)| {
            redactor.register_secret(&token);
            channel
        }))
    }
}
