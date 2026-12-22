#![cfg(all(unix, feature = "telegram"))]

use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use wiremock::{Mock, MockServer, Request, Respond, ResponseTemplate, matchers::method};

const TOKEN: &str = "12345:lifecycle-token";

struct Api {
    sends: Mutex<Vec<Value>>,
    edits: Mutex<Vec<Value>>,
    hang_edits: bool,
}

#[derive(Clone)]
struct SharedApi(Arc<Api>);

impl Respond for SharedApi {
    fn respond(&self, request: &Request) -> ResponseTemplate {
        let path = request.url.path().to_ascii_lowercase();
        let body: Value = serde_json::from_slice(&request.body).unwrap_or(Value::Null);
        if path.ends_with("/sendmessage") {
            self.0.sends.lock().unwrap().push(body.clone());
            let chat = body.get("chat_id").and_then(Value::as_i64).unwrap_or(1);
            let text = body.get("text").and_then(Value::as_str).unwrap_or("");
            return ok(message(chat, 70, text));
        }
        if path.ends_with("/getupdates") {
            return ok(Value::Array(Vec::new()));
        }
        if path.ends_with("/editmessagetext") {
            if self.0.hang_edits {
                return ResponseTemplate::new(200)
                    .set_delay(Duration::from_secs(30))
                    .set_body_json(json!({"ok": true, "result": message(1, 70, "late")}));
            }
            self.0.edits.lock().unwrap().push(body.clone());
            let chat = body.get("chat_id").and_then(Value::as_i64).unwrap_or(1);
            let text = body.get("text").and_then(Value::as_str).unwrap_or("");
            return ok(message(chat, 70, text));
        }
        if path.ends_with("/answercallbackquery") {
            return ok(Value::Bool(true));
        }
        ResponseTemplate::new(404)
    }
}

fn message(chat_id: i64, message_id: i64, text: &str) -> Value {
    json!({
        "message_id": message_id,
        "date": 1_700_000_000,
        "chat": {"id": chat_id, "type": "private", "first_name": "User"},
        "text": text
    })
}

fn ok(result: Value) -> ResponseTemplate {
    ResponseTemplate::new(200).set_body_json(json!({"ok": true, "result": result}))
}

fn write_workflow(dir: &Path, api: &str, manifest_extra: &str, lua: &str) {
    std::fs::write(
        dir.join("manifest.yaml"),
        format!(
            "schema: lazyhand/1\nname: telegram-life\nversion: 0.1.0\nlimits:\n  folders:\n    read: [\"./\"]\n{manifest_extra}"
        ),
    )
    .unwrap();
    std::fs::write(dir.join("workflow.lua"), lua).unwrap();
    std::fs::write(dir.join("note.txt"), "from-disk").unwrap();
    std::fs::write(
        dir.join("lazyhand.toml"),
        format!(
            "[workspace]\nworkflows = [\".\"]\n\n[approvals]\nchannel = \"terminal\"\n\n[approvals.telegram]\nenabled = true\nbot_token_secret = \"TELEGRAM_BOT_TOKEN\"\nallowed_chat_ids = [100]\napi_base_url = \"{api}\"\npoll_timeout_secs = 0\nrequest_timeout = \"2s\"\n"
        ),
    )
    .unwrap();
}

async fn start_api(hang_edits: bool) -> (MockServer, SharedApi) {
    let api = SharedApi(Arc::new(Api {
        sends: Mutex::new(Vec::new()),
        edits: Mutex::new(Vec::new()),
        hang_edits,
    }));
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(api.clone())
        .mount(&server)
        .await;
    (server, api)
}

fn wait_for_send(api: &SharedApi) {
    let started = Instant::now();
    while api.0.sends.lock().unwrap().is_empty() {
        assert!(
            started.elapsed() < Duration::from_secs(8),
            "telegram prompt was not sent"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn edited(api: &SharedApi, needle: &str) -> bool {
    api.0.edits.lock().unwrap().iter().any(|edit| {
        edit.get("text")
            .and_then(Value::as_str)
            .is_some_and(|text| text.contains(needle))
            && edit
                .pointer("/reply_markup/inline_keyboard")
                .and_then(Value::as_array)
                .is_none_or(|rows| rows.is_empty())
    })
}

fn wait_for_edit(api: &SharedApi, needle: &str) {
    let started = Instant::now();
    while !edited(api, needle) {
        assert!(
            started.elapsed() < Duration::from_secs(8),
            "telegram message was not edited with {needle}: {:?}",
            api.0.edits.lock().unwrap()
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn lazyhand() -> Command {
    Command::new(env!("CARGO_BIN_EXE_lazyhand"))
}

fn run_workflow(workflow: &Path, config: &Path) -> std::process::Output {
    lazyhand()
        .current_dir(workflow)
        .env("LAZYHAND_CONFIG_DIR", config)
        .env("LAZYHAND_DISABLE_KEYCHAIN", "1")
        .env("TELEGRAM_BOT_TOKEN", TOKEN)
        .args(["run", "--no-tui", "--trace", "none"])
        .output()
        .unwrap()
}

fn assert_no_token(output: &std::process::Output) {
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        !stdout.contains(TOKEN) && !stderr.contains(TOKEN),
        "token leaked\nstdout:\n{stdout}\nstderr:\n{stderr}"
    );
}

#[test]
fn input_timeout_expires_the_telegram_prompt() {
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let (server, api) = runtime.block_on(start_api(false));
    let tmp = tempfile::tempdir().unwrap();
    let config = tmp.path().join("config");
    std::fs::create_dir_all(&config).unwrap();
    let workflow = tmp.path().join("workflow");
    std::fs::create_dir_all(&workflow).unwrap();
    write_workflow(
        &workflow,
        &server.uri(),
        "",
        "function workflow.main()\n  return input.ask { prompt = \"Ship?\", timeout = \"400ms\" }\nend\n",
    );

    let started = Instant::now();
    let output = run_workflow(&workflow, &config);
    let elapsed = started.elapsed();
    assert_no_token(&output);
    wait_for_edit(&api, "Expired");
    assert!(
        elapsed < Duration::from_millis(400) + Duration::from_secs(3),
        "responsive input expiry took {elapsed:?}"
    );
}

#[test]
fn approval_timeout_expires_the_telegram_prompt() {
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let (server, api) = runtime.block_on(start_api(false));
    let tmp = tempfile::tempdir().unwrap();
    let config = tmp.path().join("config");
    std::fs::create_dir_all(&config).unwrap();
    let workflow = tmp.path().join("workflow");
    std::fs::create_dir_all(&workflow).unwrap();
    write_workflow(
        &workflow,
        &server.uri(),
        "approvals:\n  default_channel: terminal\n  channels:\n    terminal:\n      type: terminal\n      timeout: 400ms\n  rules:\n    - action: fs.read\n      effect: ask\n",
        "function workflow.main()\n  return { text = fs.read(\"note.txt\") }\nend\n",
    );

    let started = Instant::now();
    let output = run_workflow(&workflow, &config);
    let elapsed = started.elapsed();
    assert_no_token(&output);
    wait_for_edit(&api, "Expired");
    assert!(
        elapsed < Duration::from_millis(400) + Duration::from_secs(3),
        "responsive approval expiry took {elapsed:?}"
    );
}

#[test]
fn stop_signals_cancel_the_telegram_prompt() {
    for (signal, code) in [("INT", 1), ("TERM", 143), ("HUP", 129)] {
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let (server, api) = runtime.block_on(start_api(false));
        let tmp = tempfile::tempdir().unwrap();
        let config = tmp.path().join("config");
        std::fs::create_dir_all(&config).unwrap();
        let workflow = tmp.path().join("workflow");
        std::fs::create_dir_all(&workflow).unwrap();
        write_workflow(
            &workflow,
            &server.uri(),
            "",
            "function workflow.main()\n  return input.ask { prompt = \"Ship?\", timeout = \"30s\" }\nend\n",
        );

        let mut child = lazyhand()
            .current_dir(&workflow)
            .env("LAZYHAND_CONFIG_DIR", &config)
            .env("LAZYHAND_DISABLE_KEYCHAIN", "1")
            .env("TELEGRAM_BOT_TOKEN", TOKEN)
            .args(["run", "--no-tui", "--trace", "none"])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        wait_for_send(&api);
        let pid = child.id();
        assert!(pid > 1, "refusing to signal pid {pid}");
        let status = Command::new("kill")
            .args([format!("-{signal}"), pid.to_string()])
            .status()
            .unwrap();
        assert!(status.success(), "kill -{signal} {pid} failed");
        let started = Instant::now();
        loop {
            if child.try_wait().unwrap().is_some() {
                break;
            }
            if started.elapsed() >= Duration::from_secs(8) {
                let _ = child.kill();
                panic!("run did not exit after SIG{signal}");
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        let output = child.wait_with_output().unwrap();
        assert_eq!(
            output.status.code(),
            Some(code),
            "SIG{signal}\nstdout:\n{}\nstderr:\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        assert_no_token(&output);
        wait_for_edit(&api, "Cancelled");
    }
}

#[test]
fn unresponsive_telegram_cleanup_is_bounded() {
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let (server, api) = runtime.block_on(start_api(true));
    let tmp = tempfile::tempdir().unwrap();
    let config = tmp.path().join("config");
    std::fs::create_dir_all(&config).unwrap();
    let workflow = tmp.path().join("workflow");
    std::fs::create_dir_all(&workflow).unwrap();
    write_workflow(
        &workflow,
        &server.uri(),
        "",
        "function workflow.main()\n  return input.ask { prompt = \"Ship?\", timeout = \"300ms\" }\nend\n",
    );

    let started = Instant::now();
    let output = run_workflow(&workflow, &config);
    let elapsed = started.elapsed();
    assert!(
        elapsed < Duration::from_millis(300) + Duration::from_secs(2) + Duration::from_secs(3),
        "cleanup waited too long: {elapsed:?}"
    );
    assert_no_token(&output);
    wait_for_send(&api);
}
