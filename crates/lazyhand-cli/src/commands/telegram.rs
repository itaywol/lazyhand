use std::sync::Arc;

use anyhow::Result;
#[cfg(not(feature = "telegram"))]
use anyhow::bail;
use lazyhand_format::TelegramApprovalsConfig;
use lazyhand_policy::InteractionChannel;
use lazyhand_secrets::{Redactor, SecretProvider};

pub(crate) async fn companion(
    cfg: &TelegramApprovalsConfig,
    secrets: &dyn SecretProvider,
    redactor: &Redactor,
) -> Result<Option<Arc<dyn InteractionChannel>>> {
    if !cfg.enabled {
        return Ok(None);
    }
    #[cfg(not(feature = "telegram"))]
    {
        let _ = (cfg, secrets, redactor);
        bail!("Telegram approvals are not compiled into this lazyhand build");
    }
    #[cfg(feature = "telegram")]
    {
        lazyhand_channels::connect_telegram_companion(cfg, secrets, redactor)
            .await
            .map_err(anyhow::Error::msg)
    }
}
