use std::sync::Arc;

use anyhow::Result;
#[cfg(not(feature = "telegram"))]
use anyhow::bail;
use lazyhand_format::TelegramApprovalsConfig;
use lazyhand_policy::InteractionChannel;
use lazyhand_secrets::SecretProvider;

pub(crate) async fn companion(
    cfg: &TelegramApprovalsConfig,
    secrets: &dyn SecretProvider,
) -> Result<Option<Arc<dyn InteractionChannel>>> {
    if !cfg.enabled {
        return Ok(None);
    }
    #[cfg(not(feature = "telegram"))]
    {
        let _ = (cfg, secrets);
        bail!("Telegram approvals are not compiled into this lazyhand build");
    }
    #[cfg(feature = "telegram")]
    {
        let connected = lazyhand_channels::telegram_companion(cfg, secrets)
            .await
            .map_err(anyhow::Error::msg)?;
        Ok(connected.map(|(channel, _token)| channel))
    }
}
