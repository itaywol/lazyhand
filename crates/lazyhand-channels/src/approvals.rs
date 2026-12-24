use std::sync::Arc;
use std::time::Duration;

use lazyhand_format::TelegramApprovalsConfig;
use lazyhand_policy::InteractionChannel;
use lazyhand_secrets::{Redactor, Secret, SecretName, SecretProvider};

use crate::{DEFAULT_API_BASE, TelegramConfig, TelegramInteractionChannel};

/// Connect the Telegram companion described by `[approvals.telegram]`.
///
/// Returns the channel and the resolved bot token so the caller can register
/// the token with a redactor. The token is never included in error text.
pub(crate) async fn telegram_companion(
    cfg: &TelegramApprovalsConfig,
    secrets: &dyn SecretProvider,
) -> Result<Option<(Arc<dyn InteractionChannel>, Secret)>, String> {
    if !cfg.enabled {
        return Ok(None);
    }
    if cfg.allowed_chat_ids.is_empty() || cfg.allowed_chat_ids.contains(&0) {
        return Err("approvals.telegram.allowed_chat_ids must name at least one chat".into());
    }
    if cfg.poll_timeout_secs > 50 {
        return Err("approvals.telegram.poll_timeout_secs must be from 0 to 50".into());
    }
    if cfg.request_timeout.as_duration().is_zero() {
        return Err("approvals.telegram.request_timeout must be greater than zero".into());
    }
    let name = SecretName::new(cfg.bot_token_secret.clone());
    let secret = secrets.resolve(&name).await.map_err(|err| {
        format!(
            "approvals.telegram bot token `{}` could not be resolved: {err}",
            cfg.bot_token_secret
        )
    })?;
    let api_base_url = cfg
        .api_base_url
        .clone()
        .unwrap_or_else(|| DEFAULT_API_BASE.to_string());
    let channel = TelegramInteractionChannel::connect(TelegramConfig {
        bot_token: secret.expose().to_string(),
        allowed_chat_ids: cfg.allowed_chat_ids.clone(),
        api_base_url,
        poll_timeout: Duration::from_secs(cfg.poll_timeout_secs),
        request_timeout: cfg.request_timeout.as_duration(),
    })
    .await?;
    Ok(Some((channel, secret)))
}

/// Connect Telegram and register the bot token with `redactor`.
pub async fn connect_telegram_companion(
    cfg: &TelegramApprovalsConfig,
    secrets: &dyn SecretProvider,
    redactor: &Redactor,
) -> Result<Option<Arc<dyn InteractionChannel>>, String> {
    if !cfg.enabled {
        return Ok(None);
    }
    let connected = telegram_companion(cfg, secrets).await?;
    Ok(connected.map(|(channel, token)| {
        redactor.register_secret(&token);
        channel
    }))
}
