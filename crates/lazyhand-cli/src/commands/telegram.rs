use std::sync::Arc;

use anyhow::{Result, bail};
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
    load(cfg, secrets).await
}

#[cfg(feature = "telegram")]
async fn load(
    cfg: &TelegramApprovalsConfig,
    secrets: &dyn SecretProvider,
) -> Result<Option<Arc<dyn InteractionChannel>>> {
    use std::time::Duration;

    use lazyhand_secrets::SecretName;
    if cfg.allowed_chat_ids.is_empty() || cfg.allowed_chat_ids.contains(&0) {
        bail!("approvals.telegram.allowed_chat_ids must name at least one chat");
    }
    if cfg.poll_timeout_secs > 50 {
        bail!("approvals.telegram.poll_timeout_secs must be from 0 to 50");
    }
    if cfg.request_timeout.as_duration().is_zero() {
        bail!("approvals.telegram.request_timeout must be greater than zero");
    }
    let name = SecretName::new(cfg.bot_token_secret.clone());
    let secret = secrets.resolve(&name).await.map_err(|err| {
        anyhow::anyhow!(
            "approvals.telegram bot token `{}` could not be resolved: {err}",
            cfg.bot_token_secret
        )
    })?;
    let api_base_url = cfg
        .api_base_url
        .clone()
        .unwrap_or_else(|| lazyhand_channels::DEFAULT_API_BASE.to_string());
    let channel =
        lazyhand_channels::TelegramInteractionChannel::connect(lazyhand_channels::TelegramConfig {
            bot_token: secret.expose().to_string(),
            allowed_chat_ids: cfg.allowed_chat_ids.clone(),
            api_base_url,
            poll_timeout: Duration::from_secs(cfg.poll_timeout_secs),
            request_timeout: cfg.request_timeout.as_duration(),
        })
        .await
        .map_err(anyhow::Error::msg)?;
    Ok(Some(channel))
}
