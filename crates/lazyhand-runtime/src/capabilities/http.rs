use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use lazyhand_policy::Action;
use lazyhand_providers::extract_host_from_url;
use lazyhand_telemetry::SpanStatus;
use mlua::{Lua, LuaSerdeExt, Table};
use serde_json::json;

use crate::capabilities::{
    CapSpec, Capability, CapabilityCx, KvWithSecrets, extract_kv_with_secrets,
};
use crate::engine::RunMode;

pub(super) struct HttpCapability;

impl Capability for HttpCapability {
    fn register(&self, lua: &Lua, cx: Arc<CapabilityCx>) -> mlua::Result<()> {
        let tbl = lua.create_table()?;
        let cx_h = Arc::clone(&cx);
        tbl.set(
            "request",
            lua.create_async_function(move |lua, opts: Table| {
                let cx = Arc::clone(&cx_h);
                async move {
                    let method_str: String = opts
                        .get::<Option<String>>("method")?
                        .unwrap_or_else(|| "GET".into())
                        .to_ascii_uppercase();
                    let url_str: String = opts.get("url")?;
                    let body_opt: Option<String> = opts.get("body")?;

                    let host = extract_host_from_url(&url_str).ok_or_else(|| {
                        mlua::Error::RuntimeError(format!("invalid URL `{url_str}`"))
                    })?;

                    cx.policy
                        .enforcer()
                        .check_host(&host)
                        .map_err(|e| mlua::Error::RuntimeError(e.to_string()))?;

                    let action = Action::HttpRequest {
                        method: method_str.clone(),
                        url: url_str.clone(),
                        host: host.clone(),
                    };
                    let opened = cx
                        .open_capability(
                            action,
                            CapSpec {
                                span_name: "lazyhand.capability",
                                step_label: "http.request",
                                step_detail: format!("{method_str} {url_str}"),
                                reason: format!("{method_str} {url_str}"),
                                attributes: BTreeMap::from([
                                    ("capability".into(), json!("http")),
                                    ("action.kind".into(), json!("http.request")),
                                    ("target".into(), json!(format!("{method_str} {url_str}"))),
                                    ("host".into(), json!(host)),
                                ]),
                            },
                        )
                        .await?;
                    let mut span = opened.span;

                    let KvWithSecrets {
                        plain: plain_headers,
                        secrets: secret_headers,
                    } = extract_kv_with_secrets(&opts, "headers")?;

                    if cx.mode == RunMode::Test
                        && let Some(m) = &cx.test_mocks
                    {
                        m.calls.lock().unwrap().http += 1;
                        m.record(
                            cx.trace.redactor(),
                            crate::capabilities::CallRecord {
                                capability: "http".into(),
                                target: Some(format!("{method_str} {url_str}")),
                                ..Default::default()
                            },
                        );
                        if let Some(stub) = m.match_http(&method_str, &url_str) {
                            span.set_attr("status", json!(stub.status));
                            span.set_attr("mocked", json!(true));
                            span.finish();
                            return http_result_table(&lua, stub.status, &stub.headers, stub.body);
                        }
                        if !m.allows_real("http") {
                            span.set_status(SpanStatus::Error);
                            return Err(mlua::Error::RuntimeError(format!(
                                "no http mock for {method_str} {url_str}"
                            )));
                        }
                    }

                    if cx.mode == RunMode::DryRun {
                        let stub = cx.stubs.match_http(&method_str, &url_str);
                        span.set_attr("dry_run", json!(true));
                        span.set_attr("status", json!(stub.status));
                        cx.trace.record_event(
                            "info",
                            format!("[dry-run] stubbed http.request {method_str} {url_str}"),
                            BTreeMap::new(),
                        );
                        span.finish();
                        return http_result_table(&lua, stub.status, &stub.headers, stub.body);
                    }

                    let method = reqwest::Method::from_bytes(method_str.as_bytes())
                        .map_err(|e| mlua::Error::RuntimeError(e.to_string()))?;
                    let mut req = cx.http_client.request(method, &url_str);
                    for (k, v) in plain_headers {
                        req = req.header(&k, &v);
                    }
                    for (k, v) in cx.resolve_secret_kv(secret_headers, "HTTP header").await? {
                        req = req.header(&k, &v);
                    }
                    if let Some(b) = body_opt {
                        req = req.body(b);
                    }

                    let resp = tokio::select! {
                        _ = cx.cancel.cancelled() => {
                            span.set_status(SpanStatus::Cancelled);
                            return Err(mlua::Error::RuntimeError("http.request cancelled".into()));
                        }
                        r = req.send() => r.map_err(|e| {
                            span.set_status(SpanStatus::Error);
                            mlua::Error::RuntimeError(cx.trace.redactor().redact(&e.to_string()))
                        })?,
                    };

                    let status = resp.status().as_u16();
                    let resp_headers: HashMap<String, String> = resp
                        .headers()
                        .iter()
                        .filter_map(|(k, v)| {
                            v.to_str()
                                .ok()
                                .map(|s| (k.to_string(), cx.trace.redactor().redact(s)))
                        })
                        .collect();
                    let body_bytes = resp
                        .bytes()
                        .await
                        .map_err(|e| mlua::Error::RuntimeError(e.to_string()))?;
                    cx.policy
                        .enforcer()
                        .check_output_bytes(body_bytes.len() as u64)
                        .map_err(|e| mlua::Error::RuntimeError(e.to_string()))?;
                    let body_str = cx
                        .trace
                        .redactor()
                        .redact(&String::from_utf8_lossy(&body_bytes));

                    span.set_attr("status", json!(status));
                    span.finish();

                    http_result_table(&lua, status, &resp_headers, body_str)
                }
            })?,
        )?;

        lua.globals().set("http", tbl)?;
        Ok(())
    }
}

fn http_result_table(
    lua: &Lua,
    status: u16,
    headers: &HashMap<String, String>,
    body: String,
) -> mlua::Result<Table> {
    let res = lua.create_table()?;
    res.set("status", status)?;
    res.set("headers", lua.to_value(headers)?)?;
    res.set("body", body)?;
    Ok(res)
}
