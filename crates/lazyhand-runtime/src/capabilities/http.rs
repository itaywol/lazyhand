use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use lazyhand_policy::Action;
use lazyhand_providers::extract_host_from_url;
use lazyhand_secrets::SecretRef;
use lazyhand_telemetry::SpanStatus;
use mlua::{Lua, LuaSerdeExt, Table, Value as LuaValue};
use serde_json::json;

use crate::capabilities::{Capability, CapabilityCx, SecretHandle};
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
                    let verdict = cx.policy.evaluate(&action);
                    cx.check_step(
                        "http.request",
                        &format!("{method_str} {url_str} verdict={}", verdict.label()),
                    )?;

                    let mut span = cx.trace.start_span(
                        "lazyhand.capability",
                        BTreeMap::from([
                            ("capability".into(), json!("http")),
                            ("action.kind".into(), json!("http.request")),
                            ("target".into(), json!(format!("{method_str} {url_str}"))),
                            ("host".into(), json!(host)),
                            ("verdict".into(), json!(verdict.label())),
                        ]),
                    );

                    let auth = cx
                        .policy
                        .authorize(action, &cx.run_id, &format!("{method_str} {url_str}"))
                        .await
                        .map_err(|e| {
                            span.set_status(SpanStatus::Error);
                            mlua::Error::RuntimeError(e.to_string())
                        })?;
                    if let (Some(ch), Some(out)) = (&auth.channel_used, auth.approval_outcome) {
                        cx.record_approval_span("http.request", ch, out.as_str(), auth.wait_ms);
                    }

                    let ExtractedHeaders {
                        plain: plain_headers,
                        secrets: secret_headers,
                    } = extract_headers(&opts)?;

                    if cx.mode == RunMode::Test
                        && let Some(m) = &cx.test_mocks
                    {
                        m.calls.lock().unwrap().http += 1;
                        if let Some(stub) = m.match_http(&method_str, &url_str) {
                            span.set_attr("status", json!(stub.status));
                            span.set_attr("mocked", json!(true));
                            span.finish();
                            return http_result_table(&lua, stub.status, &stub.headers, stub.body);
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
                    for (k, sref) in secret_headers {
                        let sec_action = Action::SecretUse {
                            name: sref.name.as_str().to_string(),
                        };
                        cx.policy
                            .authorize(
                                sec_action,
                                &cx.run_id,
                                &format!("use secret `{}` in HTTP header `{k}`", sref.name),
                            )
                            .await
                            .map_err(|e| mlua::Error::RuntimeError(e.to_string()))?;
                        let sec = cx
                            .secrets
                            .resolve(&sref.name)
                            .await
                            .map_err(|e| mlua::Error::RuntimeError(e.to_string()))?;
                        cx.trace.redactor().register_secret(&sec);
                        let formatted = sref.format_secret(&sec);
                        req = req.header(&k, formatted.as_str());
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
                    let mut resp_headers = HashMap::new();
                    for (k, v) in resp.headers() {
                        if let Ok(s) = v.to_str() {
                            resp_headers.insert(k.to_string(), cx.trace.redactor().redact(s));
                        }
                    }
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

struct ExtractedHeaders {
    plain: Vec<(String, String)>,
    secrets: Vec<(String, SecretRef)>,
}

fn extract_headers(opts: &Table) -> mlua::Result<ExtractedHeaders> {
    let mut plain = Vec::new();
    let mut secrets = Vec::new();
    if let Some(hdrs) = opts.get::<Option<Table>>("headers")? {
        for pair in hdrs.pairs::<String, LuaValue>() {
            let (k, v) = pair?;
            match v {
                LuaValue::String(s) => plain.push((k, s.to_str()?.to_string())),
                LuaValue::UserData(ud) => {
                    if let Ok(sh) = ud.borrow::<SecretHandle>() {
                        secrets.push((k, sh.0.clone()));
                    } else {
                        return Err(mlua::Error::RuntimeError(format!(
                            "unsupported header value for `{k}`"
                        )));
                    }
                }
                _ => {
                    return Err(mlua::Error::RuntimeError(format!(
                        "header `{k}` must be string or secret handle"
                    )));
                }
            }
        }
    }
    Ok(ExtractedHeaders { plain, secrets })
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
