#![cfg(all(unix, feature = "telegram", feature = "onepassword"))]

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use assert_cmd::Command as AssertCommand;
use serde_json::{Value, json};
use wiremock::{Mock, MockServer, Request, Respond, ResponseTemplate, matchers::method};

const TOKEN: &str = "12345:from-onepassword";

const FAKE_OP: &str = r#"#!/bin/sh
dir=$(CDPATH= cd -- "$(dirname "$0")" && pwd)
printf '%s\n' "$@" > "$dir/argv"
while [ $# -gt 0 ]; do
  case "$1" in
    --account)
      shift
      [ $# -gt 0 ] && shift
      ;;
    *)
      break
      ;;
  esac
done
cmd=${1:-}
if [ "$cmd" != "read" ]; then
  printf '%s\n' "unexpected command" >&2
  exit 2
fi
cat "$dir/value"
"#;

struct Api {
    sends: Mutex<Vec<Value>>,
    paths: Mutex<Vec<String>>,
    updates: Mutex<Vec<Value>>,
    next_id: Mutex<i64>,
}

#[derive(Clone)]
struct SharedApi(Arc<Api>);

impl Respond for SharedApi {
    fn respond(&self, request: &Request) -> ResponseTemplate {
        let path = request.url.path().to_ascii_lowercase();
        self.0.paths.lock().unwrap().push(path.clone());
        let body: Value = serde_json::from_slice(&request.body).unwrap_or(Value::Null);
        if path.ends_with("/sendmessage") {
            self.0.sends.lock().unwrap().push(body.clone());
            let chat = body.get("chat_id").and_then(Value::as_i64).unwrap_or(1);
            let text = body.get("text").and_then(Value::as_str).unwrap_or("");
            let data = body
                .pointer("/reply_markup/inline_keyboard/0")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .find(|button| button.get("text").and_then(Value::as_str) == Some("Approve once"))
                .and_then(|button| button.get("callback_data").and_then(Value::as_str))
                .unwrap_or("")
                .to_string();
            if !data.is_empty() {
                let mut next = self.0.next_id.lock().unwrap();
                *next += 1;
                let id = *next;
                self.0.updates.lock().unwrap().push(json!({
                    "update_id": id,
                    "callback_query": {
                        "id": format!("cq-{id}"),
                        "from": {"id": chat, "is_bot": false, "first_name": "User"},
                        "message": message(chat, 70, text),
                        "chat_instance": "1",
                        "data": data
                    }
                }));
            }
            return ok(message(chat, 70, text));
        }
        if path.ends_with("/getupdates") {
            let offset = body.get("offset").and_then(Value::as_i64).unwrap_or(0);
            let updates: Vec<Value> = self
                .0
                .updates
                .lock()
                .unwrap()
                .iter()
                .filter(|update| {
                    update.get("update_id").and_then(Value::as_i64).unwrap_or(0) >= offset
                })
                .cloned()
                .collect();
            return ok(Value::Array(updates));
        }
        if path.ends_with("/answercallbackquery") {
            return ok(Value::Bool(true));
        }
        if path.ends_with("/editmessagetext") {
            let chat = body.get("chat_id").and_then(Value::as_i64).unwrap_or(1);
            let text = body.get("text").and_then(Value::as_str).unwrap_or("");
            return ok(message(chat, 70, text));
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

fn install_fake_op(dir: &Path) -> PathBuf {
    let path = dir.join("op");
    std::fs::write(&path, FAKE_OP).unwrap();
    use std::os::unix::fs::PermissionsExt;
    let mut perms = std::fs::metadata(&path).unwrap().permissions();
    perms.set_mode(0o755);
    std::fs::set_permissions(&path, perms).unwrap();
    std::fs::write(dir.join("value"), TOKEN).unwrap();
    path
}

#[test]
fn telegram_bot_token_resolves_through_onepassword_and_reaches_the_bot_api() {
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let api = SharedApi(Arc::new(Api {
        sends: Mutex::new(Vec::new()),
        paths: Mutex::new(Vec::new()),
        updates: Mutex::new(Vec::new()),
        next_id: Mutex::new(1),
    }));
    let server = runtime.block_on(async {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(api.clone())
            .mount(&server)
            .await;
        server
    });

    let tmp = tempfile::tempdir().unwrap();
    let config = tmp.path().join("config");
    std::fs::create_dir_all(&config).unwrap();
    let op_dir = tmp.path().join("op");
    std::fs::create_dir_all(&op_dir).unwrap();
    let op = install_fake_op(&op_dir);
    let workflow = tmp.path().join("workflow");
    std::fs::create_dir_all(&workflow).unwrap();
    std::fs::write(workflow.join("note.txt"), "from-disk").unwrap();
    std::fs::write(
        workflow.join("manifest.yaml"),
        "schema: lazyhand/1\nname: telegram-secret\nversion: 0.1.0\nlimits:\n  folders:\n    read: [\"./\"]\napprovals:\n  rules:\n    - action: fs.read\n      effect: ask\n",
    )
    .unwrap();
    std::fs::write(
        workflow.join("workflow.lua"),
        "function workflow.main()\n  return { text = fs.read(\"note.txt\") }\nend\n",
    )
    .unwrap();
    std::fs::write(
        workflow.join("lazyhand.toml"),
        format!(
            "[workspace]\nworkflows = [\".\"]\n\n[approvals]\nchannel = \"terminal\"\n\n[approvals.telegram]\nenabled = true\nbot_token_secret = \"TELEGRAM_BOT_TOKEN\"\nallowed_chat_ids = [100]\napi_base_url = \"{}\"\npoll_timeout_secs = 0\nrequest_timeout = \"2s\"\n\n[secrets.onepassword]\nenabled = true\nvault = \"Example\"\naccount = \"example.1password.com\"\nfield = \"credential\"\nop_bin = \"{}\"\ntimeout = \"5s\"\n\n[secrets.onepassword.refs]\nTELEGRAM_BOT_TOKEN = \"op://Example/Telegram/credential\"\n",
            server.uri(),
            op.display()
        ),
    )
    .unwrap();

    let output = AssertCommand::new(env!("CARGO_BIN_EXE_lazyhand"))
        .current_dir(&workflow)
        .env("LAZYHAND_CONFIG_DIR", &config)
        .env("LAZYHAND_DISABLE_KEYCHAIN", "1")
        .env_remove("TELEGRAM_BOT_TOKEN")
        .args(["run", "--no-tui"])
        .timeout(Duration::from_secs(20))
        .assert()
        .get_output()
        .clone();

    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success(),
        "run failed\nstdout:\n{stdout}\nstderr:\n{stderr}"
    );
    assert!(stdout.contains("from-disk"), "{stdout}");
    assert!(!stdout.contains(TOKEN), "{stdout}");
    assert!(!stderr.contains(TOKEN), "{stderr}");

    let paths = api.0.paths.lock().unwrap().clone();
    assert!(
        paths.iter().any(|path| path.contains(TOKEN)),
        "mock Telegram never saw the 1Password token: {paths:?}"
    );
    let argv = std::fs::read_to_string(op_dir.join("argv")).unwrap();
    assert!(argv.contains("op://Example/Telegram/credential"), "{argv}");
    assert!(!argv.contains(TOKEN), "{argv}");

    let started = Instant::now();
    while api.0.sends.lock().unwrap().is_empty() {
        assert!(started.elapsed() < Duration::from_secs(2));
        std::thread::sleep(Duration::from_millis(10));
    }
}
