use lazyhand_secrets::{
    DEFAULT_OP_BIN, DEFAULT_OP_FIELD, OnePasswordProviderConfig, SecretChainPlan,
};

use crate::secrets_config::{OnePasswordSecretsConfig, SecretsConfig};

/// Build the secret-chain plan used by the CLI and the daemon.
pub fn secret_chain_plan(cfg: &SecretsConfig) -> SecretChainPlan {
    SecretChainPlan {
        order: cfg.resolution_order(),
        onepassword: onepassword_provider_config(&cfg.onepassword),
    }
}

pub fn onepassword_provider_config(cfg: &OnePasswordSecretsConfig) -> OnePasswordProviderConfig {
    OnePasswordProviderConfig {
        vault: nonempty(cfg.vault.clone()),
        account: nonempty(cfg.account.clone()),
        field: nonempty(cfg.field.clone()).unwrap_or_else(|| DEFAULT_OP_FIELD.to_string()),
        op_bin: nonempty(cfg.op_bin.clone()).unwrap_or_else(|| DEFAULT_OP_BIN.to_string()),
        timeout: cfg.timeout_or_default(),
        cache_ttl: cfg.cache_ttl_or_default(),
        refs: cfg.refs.clone(),
    }
}

fn nonempty(value: Option<String>) -> Option<String> {
    value.filter(|text| !text.trim().is_empty())
}
