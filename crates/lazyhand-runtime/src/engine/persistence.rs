use super::RunOptions;
use crate::capabilities::emit_grant_persisted;
use lazyhand_format::{GrantPersistMode, GrantPersistRequest, persist_grants};
use lazyhand_policy::{PersistTarget, PolicyEngine, RecordedGrant};
use lazyhand_telemetry::TraceRecorder;
use serde_json::json;
use std::collections::BTreeMap;

pub(super) fn promote_grants(
    trace: &TraceRecorder,
    policy: &PolicyEngine,
    nested: &[RecordedGrant],
    opts: &RunOptions,
    cancelled: bool,
) -> Vec<RecordedGrant> {
    let mut recorded = policy.recorded_grants();
    recorded.extend(nested.iter().cloned());
    if recorded.is_empty() || opts.depth > 0 || cancelled {
        return recorded;
    }
    let mut pending = Vec::new();
    let mut batches: Vec<GrantPersistRequest> = Vec::new();
    for grant in &mut recorded {
        grant.reason = trace.redactor().redact(&grant.reason);
        let spec = json!(grant.grant);
        if lazyhand_telemetry::redact_json_value(trace.redactor(), spec.clone()) != spec {
            trace.record_event(
                "warn",
                "cannot persist a grant containing sensitive values",
                BTreeMap::new(),
            );
            continue;
        }
        let mode = match grant.persist {
            Some(PersistTarget::Overrides) => GrantPersistMode::Overrides,
            Some(PersistTarget::Manifest) => GrantPersistMode::Manifest,
            Some(PersistTarget::Personal) => {
                if let Some(consent) = &opts.consent {
                    if let Err(err) =
                        consent.persist_grant(&grant.grant, &grant.workflow, &grant.workflow_root)
                    {
                        trace.record_event(
                            "error",
                            format!("failed to persist personal grant: {err}"),
                            BTreeMap::new(),
                        );
                    } else {
                        emit_grant_persisted(
                            trace,
                            json!({
                                "mode": "personal",
                                "count": 1,
                                "reason": grant.reason,
                            }),
                        );
                    }
                }
                continue;
            }
            None => {
                pending.push(grant.clone());
                continue;
            }
        };
        if let Some(batch) = batches
            .iter_mut()
            .find(|batch| batch.root == grant.workflow_root && batch.mode == mode)
        {
            if !batch.grants.contains(&grant.grant) {
                batch.grants.push(grant.grant.clone());
            }
        } else {
            batches.push(GrantPersistRequest {
                root: grant.workflow_root.clone(),
                mode,
                grants: vec![grant.grant.clone()],
                source_run_id: Some(grant.run_id.clone()),
                reason: Some(grant.reason.clone()),
            });
        }
    }
    if !pending.is_empty()
        && let Some(callback) = &opts.on_pending_grants
    {
        batches.extend(callback(&pending));
    }
    for batch in batches {
        if batch.grants.is_empty() {
            continue;
        }
        match persist_grants(&batch) {
            Ok(path) => emit_grant_persisted(
                trace,
                json!({
                    "mode": match batch.mode {
                        GrantPersistMode::Overrides => "overrides",
                        GrantPersistMode::Manifest => "manifest",
                    },
                    "path": path.as_str(),
                    "count": batch.grants.len(),
                    "reason": batch.reason,
                }),
            ),
            Err(err) => {
                trace.record_event(
                    "error",
                    format!("failed to persist grants: {err}"),
                    BTreeMap::new(),
                );
            }
        }
    }
    recorded
}
