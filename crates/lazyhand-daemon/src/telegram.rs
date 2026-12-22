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
    load(cfg, secrets, redactor).await
}

#[cfg(feature = "telegram")]
async fn load(
    cfg: &TelegramApprovalsConfig,
    secrets: &dyn SecretProvider,
    redactor: &Redactor,
) -> Result<Option<Arc<dyn InteractionChannel>>, DaemonError> {
    use std::time::Duration;

    use lazyhand_secrets::{Secret, SecretName};

    if cfg.allowed_chat_ids.is_empty() || cfg.allowed_chat_ids.contains(&0) {
        return Err(DaemonError::Config(
            "approvals.telegram.allowed_chat_ids must name at least one chat".into(),
        ));
    }
    if cfg.poll_timeout_secs > 50 {
        return Err(DaemonError::Config(
            "approvals.telegram.poll_timeout_secs must be from 0 to 50".into(),
        ));
    }
    if cfg.request_timeout.as_duration().is_zero() {
        return Err(DaemonError::Config(
            "approvals.telegram.request_timeout must be greater than zero".into(),
        ));
    }
    let name = SecretName::new(cfg.bot_token_secret.clone());
    let secret = secrets.resolve(&name).await.map_err(|err| {
        DaemonError::Config(format!(
            "approvals.telegram bot token `{}` could not be resolved: {err}",
            cfg.bot_token_secret
        ))
    })?;
    redactor.register_secret(&secret);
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
        .map_err(DaemonError::Config)?;
    let _keep: Secret = secret;
    Ok(Some(channel))
}
