use std::collections::BTreeMap;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use lazyhand_format::{blocks_promoted_source, mentions_drafts, path_is_drafts};
use lazyhand_policy::{AccessMode, Action};
use lazyhand_telemetry::{ActiveSpan, SpanStatus};
use mlua::{Lua, LuaSerdeExt};
use serde_json::json;

use crate::capabilities::{CapSpec, Capability, CapabilityCx};
use crate::engine::RunMode;

pub(super) struct FsCapability;

/// Lua must not write the grant store. Only the runtime persists `overrides/` and `manifest.yaml`.
/// Protection follows real workflow roots, so a project file named `manifest.yaml` stays writable.
pub(crate) fn is_protected_grant_path(
    root: &Path,
    _base: &Path,
    _requested: &str,
    resolved: &Path,
) -> bool {
    let canon_root = dunce::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
    if path_under_grant_artifact(root, resolved) || path_under_grant_artifact(&canon_root, resolved)
    {
        return true;
    }
    if let Ok(canon) = dunce::canonicalize(resolved)
        && (path_under_grant_artifact(&canon_root, &canon)
            || path_under_grant_artifact(root, &canon))
    {
        return true;
    }
    false
}

fn path_under_dir(root: &Path, path: &Path) -> bool {
    let canon_root = dunce::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
    if path.starts_with(root) || path.starts_with(&canon_root) {
        return true;
    }
    dunce::canonicalize(path)
        .ok()
        .is_some_and(|canon| canon.starts_with(root) || canon.starts_with(&canon_root))
}

fn relative_grant_artifact(path: &Path) -> bool {
    let mut comps = path
        .components()
        .filter(|c| !matches!(c, Component::CurDir));
    match comps.next() {
        Some(Component::Normal(name)) if name == "manifest.yaml" && comps.next().is_none() => true,
        Some(Component::Normal(name)) if name == "overrides" => true,
        _ => false,
    }
}

fn path_under_grant_artifact(root: &Path, path: &Path) -> bool {
    let Ok(rel) = path.strip_prefix(root) else {
        return false;
    };
    relative_grant_artifact(rel)
}

async fn authorize_fs_path(
    cx: &CapabilityCx,
    raw_path: &str,
    mode: AccessMode,
    reason: &str,
) -> mlua::Result<(PathBuf, ActiveSpan)> {
    let resolved = cx
        .policy
        .resolver()
        .resolve_path(raw_path)
        .map_err(|e| mlua::Error::RuntimeError(e.to_string()))?;
    let (action, kind_str) = match mode {
        AccessMode::Read => (
            Action::FsRead {
                path: resolved.clone(),
            },
            "fs.read",
        ),
        AccessMode::Write => (
            Action::FsWrite {
                path: resolved.clone(),
            },
            "fs.write",
        ),
    };
    let mut opened = cx
        .open_capability(
            action,
            CapSpec {
                span_name: "lazyhand.capability",
                step_label: kind_str,
                step_detail: format!("path={}", resolved.display()),
                reason: reason.to_string(),
                attributes: BTreeMap::from([
                    ("capability".into(), json!("fs")),
                    ("action.kind".into(), json!(kind_str)),
                    ("target".into(), json!(resolved.display().to_string())),
                ]),
            },
        )
        .await?;

    if let Err(err) = cx
        .policy
        .check_path_limit(&resolved, mode, opened.auth.approved_by_channel)
    {
        opened.span.set_status(SpanStatus::Error);
        return Err(mlua::Error::RuntimeError(err.to_string()));
    }

    let current = cx
        .policy
        .resolver()
        .resolve_path(raw_path)
        .map_err(|err| mlua::Error::RuntimeError(err.to_string()))?;
    if current != resolved {
        opened.span.set_status(SpanStatus::Error);
        return Err(mlua::Error::runtime("path changed while awaiting approval"));
    }

    Ok((resolved, opened.span))
}

impl Capability for FsCapability {
    fn register(&self, lua: &Lua, cx: Arc<CapabilityCx>) -> mlua::Result<()> {
        let tbl = lua.create_table()?;

        let cx_r = Arc::clone(&cx);
        tbl.set(
            "read",
            lua.create_async_function(move |_, path: String| {
                let cx = Arc::clone(&cx_r);
                async move {
                    let (resolved, mut span) = authorize_fs_path(
                        &cx,
                        &path,
                        AccessMode::Read,
                        &format!("read file `{path}`"),
                    )
                    .await?;

                    if let Some(m) = &cx.test_mocks {
                        m.calls.lock().unwrap().fs_read += 1;
                        m.record(
                            cx.trace.redactor(),
                            crate::capabilities::CallRecord {
                                capability: "fs.read".into(),
                                target: Some(path.clone()),
                                ..Default::default()
                            },
                        );
                    }

                    if resolved.is_dir() {
                        span.set_status(SpanStatus::Error);
                        return Err(mlua::Error::RuntimeError(format!(
                            "fs.read(`{path}`) failed: `{path}` is a directory; use fs.list(`{path}`) to list its entries"
                        )));
                    }
                    let bytes = tokio::fs::read(&resolved).await.map_err(|e| {
                        span.set_status(SpanStatus::Error);
                        mlua::Error::RuntimeError(format!(
                            "fs.read(`{}`) failed: {e}",
                            resolved.display()
                        ))
                    })?;
                    cx.policy
                        .enforcer()
                        .check_output_bytes(bytes.len() as u64)
                        .map_err(|e| {
                            span.set_status(SpanStatus::Error);
                            mlua::Error::RuntimeError(e.to_string())
                        })?;
                    span.finish();
                    Ok(String::from_utf8_lossy(&bytes).to_string())
                }
            })?,
        )?;

        let cx_w = Arc::clone(&cx);
        tbl.set(
            "write",
            lua.create_async_function(move |_, (path, content): (String, String)| {
                let cx = Arc::clone(&cx_w);
                async move {
                    let resolved_for_guard = cx
                        .policy
                        .resolver()
                        .resolve_path(&path)
                        .unwrap_or_else(|_| cx.pkg.root.as_std_path().join(&path));
                    let protected = cx.protected_roots.iter().any(|root| {
                        is_protected_grant_path(
                            root,
                            cx.policy.resolver().base_dir(),
                            &path,
                            &resolved_for_guard,
                        )
                    }) || is_protected_grant_path(
                        cx.pkg.root.as_std_path(),
                        cx.policy.resolver().base_dir(),
                        &path,
                        &resolved_for_guard,
                    ) || cx.work_base.as_ref().is_some_and(|base| {
                        is_protected_grant_path(
                            base,
                            cx.policy.resolver().base_dir(),
                            &path,
                            &resolved_for_guard,
                        )
                    });
                    let project_workspace = lazyhand_format::Workspace::discover(cx.project_dir());
                    if protected
                        || cx.workspace.as_ref().is_some_and(|workspace| {
                            blocks_promoted_source(workspace, &resolved_for_guard)
                        })
                        || project_workspace.as_ref().is_some_and(|workspace| {
                            blocks_promoted_source(workspace, &resolved_for_guard)
                        })
                    {
                        return Err(mlua::Error::RuntimeError(
                            "fs.write cannot modify live workflows/, manifest.yaml, or overrides/; only the runtime can persist grants"
                                .into(),
                        ));
                    }
                    let drafts_protected = cx.workspace.as_ref().is_some_and(|workspace| {
                        path_under_dir(&workspace.drafts_dir(), &resolved_for_guard)
                    }) || project_workspace
                        .as_ref()
                        .is_some_and(|workspace| {
                            path_under_dir(&workspace.drafts_dir(), &resolved_for_guard)
                        })
                        || (cx.workspace.is_none()
                            && cx.execution.is_none()
                            && (mentions_drafts(&path) || path_is_drafts(&resolved_for_guard)));
                    if drafts_protected {
                        return Err(mlua::Error::RuntimeError(
                            "fs.write cannot modify `_drafts/`; use drafts.write".into(),
                        ));
                    }
                    let (resolved, mut span) = authorize_fs_path(
                        &cx,
                        &path,
                        AccessMode::Write,
                        &format!("write file `{path}`"),
                    )
                    .await?;
                    span.set_attr("bytes", json!(content.len()));

                    if let Some(m) = &cx.test_mocks {
                        m.calls.lock().unwrap().fs_write += 1;
                        m.record(
                            cx.trace.redactor(),
                            crate::capabilities::CallRecord {
                                capability: "fs.write".into(),
                                target: Some(path.clone()),
                                ..Default::default()
                            },
                        );
                    }

                    if cx.mode == RunMode::DryRun {
                        span.set_attr("dry_run", json!(true));
                        cx.trace.record_event(
                            "info",
                            format!(
                                "[dry-run] stubbed fs.write to {} ({} bytes)",
                                resolved.display(),
                                content.len()
                            ),
                            BTreeMap::new(),
                        );
                        span.finish();
                        return Ok(true);
                    }

                    if let Some(parent) = resolved.parent() {
                        tokio::fs::create_dir_all(parent).await.map_err(|e| {
                            span.set_status(SpanStatus::Error);
                            mlua::Error::RuntimeError(format!(
                                "fs.write failed creating parent dir: {e}"
                            ))
                        })?;
                    }
                    tokio::fs::write(&resolved, content.as_bytes())
                        .await
                        .map_err(|e| {
                            span.set_status(SpanStatus::Error);
                            mlua::Error::RuntimeError(format!(
                                "fs.write(`{}`) failed: {e}",
                                resolved.display()
                            ))
                        })?;
                    span.finish();
                    Ok(true)
                }
            })?,
        )?;

        let cx_l = Arc::clone(&cx);
        tbl.set(
            "list",
            lua.create_async_function(move |lua, path: String| {
                let cx = Arc::clone(&cx_l);
                async move {
                    let (resolved, mut span) = authorize_fs_path(
                        &cx,
                        &path,
                        AccessMode::Read,
                        &format!("list directory `{path}`"),
                    )
                    .await?;
                    let mut names = Vec::new();
                    let mut rd = tokio::fs::read_dir(&resolved).await.map_err(|e| {
                        span.set_status(SpanStatus::Error);
                        mlua::Error::RuntimeError(e.to_string())
                    })?;
                    while let Some(entry) = rd.next_entry().await.map_err(|e| {
                        span.set_status(SpanStatus::Error);
                        mlua::Error::RuntimeError(e.to_string())
                    })? {
                        names.push(entry.file_name().to_string_lossy().to_string());
                    }
                    names.sort();
                    span.finish();
                    lua.to_value(&names)
                }
            })?,
        )?;

        let cx_e = Arc::clone(&cx);
        tbl.set(
            "exists",
            lua.create_async_function(move |_, path: String| {
                let cx = Arc::clone(&cx_e);
                async move {
                    let (resolved, span) = authorize_fs_path(
                        &cx,
                        &path,
                        AccessMode::Read,
                        &format!("check exists `{path}`"),
                    )
                    .await?;
                    let exists = resolved.exists();
                    span.finish();
                    Ok(exists)
                }
            })?,
        )?;

        lua.globals().set("fs", tbl)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn protects_workflow_metadata_under_the_package_root() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("pkg");
        std::fs::create_dir_all(root.join("overrides")).unwrap();
        std::fs::write(root.join("manifest.yaml"), "schema: lazyhand/1\n").unwrap();
        let project = tmp.path().join("project");
        std::fs::create_dir_all(&project).unwrap();
        std::fs::write(project.join("manifest.yaml"), "name: app\n").unwrap();

        assert!(is_protected_grant_path(
            &root,
            &project,
            "manifest.yaml",
            &root.join("manifest.yaml")
        ));
        assert!(is_protected_grant_path(
            &root,
            &project,
            "overrides/grants.yaml",
            &root.join("overrides").join("grants.yaml")
        ));
        assert!(!is_protected_grant_path(
            &root,
            &project,
            "manifest.yaml",
            &project.join("manifest.yaml")
        ));
        assert!(!is_protected_grant_path(
            &root,
            &project,
            "./notes.txt",
            &project.join("notes.txt")
        ));
    }
}
