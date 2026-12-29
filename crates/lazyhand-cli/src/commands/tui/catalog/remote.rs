use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result, ensure};
use lazyhand_secrets::SecretProvider;
use tokio::sync::mpsc;

use super::{Catalog, Item, RemoteMeta};
use crate::remote::{RemoteClient, RemoteWorkflow, resolve_daemon_token};

type Snapshot = Result<(Arc<RemoteClient>, Vec<RemoteMeta>), &'static str>;

pub(in super::super) struct Daemon {
    pub origin: String,
    pub client: Option<Arc<RemoteClient>>,
    pub error: Option<&'static str>,
    updates: mpsc::Receiver<Snapshot>,
}

fn sanitized_origin(url: &url::Url) -> String {
    let origin = url.origin().ascii_serialization();
    if origin != "null" {
        return origin;
    }
    match url.host_str() {
        Some(host) => match url.port() {
            Some(port) => format!("{}://{host}:{port}", url.scheme()),
            None => format!("{}://{host}", url.scheme()),
        },
        None => String::new(),
    }
}

impl From<RemoteWorkflow> for RemoteMeta {
    fn from(workflow: RemoteWorkflow) -> Self {
        Self {
            id: workflow.id,
            name: workflow.name,
            description: workflow.description,
            quarantined: workflow.trust == "quarantined",
            load_error: workflow.load_error,
            inputs: workflow.inputs,
        }
    }
}

async fn fetch(client: &Arc<RemoteClient>) -> Snapshot {
    let workflows = tokio::time::timeout(Duration::from_secs(5), client.workflows())
        .await
        .map_err(|_| "timeout")?
        .map_err(|err| match err.downcast_ref::<reqwest::Error>() {
            Some(err) if matches!(err.status().map(|s| s.as_u16()), Some(401 | 403)) => {
                "unauthorized"
            }
            Some(err) if err.is_connect() => "unreachable",
            Some(err) if err.is_timeout() => "timeout",
            _ => "catalog error",
        })?;
    Ok((
        client.clone(),
        workflows.into_iter().map(Into::into).collect(),
    ))
}

impl Catalog {
    fn with_updates(origin: String, updates: mpsc::Receiver<Snapshot>) -> Self {
        Self {
            remote: Some(Daemon {
                origin,
                client: None,
                error: None,
                updates,
            }),
            ..Self::default()
        }
    }

    pub fn watch(
        url: url::Url,
        token: Option<String>,
        single: bool,
        secrets: fn() -> Result<Arc<dyn SecretProvider>>,
    ) -> Self {
        let origin = sanitized_origin(&url);
        let (tx, rx) = mpsc::channel(1);
        tokio::spawn(async move {
            let mut client = None;
            loop {
                if client.is_none() {
                    let connection = async {
                        let secret = if single || token.is_some() {
                            resolve_daemon_token(secrets()?.as_ref(), token.as_deref(), None)
                                .await?
                        } else {
                            None
                        };
                        RemoteClient::new(url.as_str(), secret)
                    }
                    .await;
                    client = connection.ok().map(Arc::new);
                }
                let result = match &client {
                    Some(client) => fetch(client).await,
                    None => Err("token unavailable"),
                };
                if tx.send(result).await.is_err() {
                    break;
                }
                tokio::time::sleep(Duration::from_secs(3)).await;
            }
        });
        Self::with_updates(origin, rx)
    }

    pub fn client(&self) -> Result<Arc<RemoteClient>> {
        let remote = self.remote.as_ref().context("not a remote workspace")?;
        ensure!(remote.error.is_none(), "daemon is offline");
        remote.client.clone().context("daemon is connecting")
    }

    /// Returns true when the selected workflow needs a new preview.
    pub fn poll_remote(&mut self, can_replace: bool) -> bool {
        let Some(remote) = &mut self.remote else {
            return false;
        };
        let Ok(update) = remote.updates.try_recv() else {
            return false;
        };
        let (client, metas) = match update {
            Err(reason) => {
                remote.error = Some(reason);
                return false;
            }
            Ok(snapshot) => snapshot,
        };
        remote.error = None;
        remote.client = Some(client);
        can_replace && self.replace_remote(metas)
    }

    fn replace_remote(&mut self, metas: Vec<RemoteMeta>) -> bool {
        let previous = self.selected().ok().and_then(|item| item.remote.as_ref());
        let index = previous
            .and_then(|old| metas.iter().position(|meta| meta.id == old.id))
            .unwrap_or(0);
        let changed = previous != metas.get(index);
        self.items = metas
            .into_iter()
            .map(|meta| Item {
                name: meta.id.clone(),
                remote: Some(meta),
                dir: Default::default(),
                draft: false,
            })
            .collect();
        self.index = index;
        changed
    }

    #[cfg(test)]
    pub fn remote(metas: Vec<RemoteMeta>) -> Self {
        let mut catalog = Self::with_updates(String::new(), mpsc::channel(1).1);
        catalog.replace_remote(metas);
        catalog
    }

    #[cfg(test)]
    pub fn remote_at(url: &url::Url, metas: Vec<RemoteMeta>) -> Self {
        let mut catalog = Self::with_updates(sanitized_origin(url), mpsc::channel(1).1);
        catalog.replace_remote(metas);
        catalog
    }
}
