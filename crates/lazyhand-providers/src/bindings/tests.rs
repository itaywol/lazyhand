use super::*;
use indexmap::IndexMap;
use lazyhand_format::{LuaSource, Manifest, PromptMeta, PromptTemplate, Question};
use std::sync::Mutex;

static ENV_LOCK: Mutex<()> = Mutex::new(());

fn with_isolated_user_config<T>(dir: &Path, f: impl FnOnce() -> T) -> T {
    let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let prev = std::env::var_os("LAZYHAND_CONFIG_DIR");
    unsafe {
        std::env::set_var("LAZYHAND_CONFIG_DIR", dir.join("user-config"));
    }
    let result = f();
    unsafe {
        match prev {
            Some(val) => std::env::set_var("LAZYHAND_CONFIG_DIR", val),
            None => std::env::remove_var("LAZYHAND_CONFIG_DIR"),
        }
    }
    result
}

fn write_workspace_providers(root: &Path) {
    std::fs::create_dir_all(root).unwrap();
    std::fs::write(
        root.join("lazyhand.toml"),
        r#"
[defaults]
provider = "openai"

[providers.openai]
kind = "openai_compat"
base_url = "https://internal.example.invalid/v1"
model = "gpt-4o-mini"
api_key = { secret = "OPENAI_SECRET_TOKEN" }
reasoning_effort = "medium"
max_context_tokens = 64000
max_output_tokens = 8192

[providers.judge_only]
kind = "systemone"
base_url = "https://sysone.example.invalid/v1"
model = "jev-1.14"
api_key = { secret = "SYSONE_SECRET" }

[providers.unconfigured_sysone]
kind = "systemone"
base_url = "https://sysone.example.invalid/v1"

[providers.grok]
kind = "grok_cli"
command = "/opt/private/grok"
model = "grok-code"
"#,
    )
    .unwrap();
}

fn build_pkg(root: &Path, manifest: Value, lua: &str, prompts: &[(&str, bool)]) -> WorkflowPackage {
    let manifest: Manifest = serde_json::from_value(manifest).unwrap();
    let mut prompt_map = IndexMap::new();
    for &(name, is_agent) in prompts {
        let (questions, output) = if is_agent {
            (IndexMap::new(), Some(json!({ "type": "object" })))
        } else {
            (
                IndexMap::from([(
                    "ok".into(),
                    Question::Noul {
                        instructions: "Ok?".into(),
                        criteria: None,
                    },
                )]),
                None,
            )
        };
        prompt_map.insert(
            name.to_string(),
            PromptTemplate {
                path: format!("{}/prompts/{name}.md", root.display()).into(),
                meta: PromptMeta {
                    name: name.into(),
                    inputs: IndexMap::new(),
                    questions,
                    output,
                    max_input_chars: 16_000,
                    instructions: None,
                },
                body: String::new(),
                body_line_offset: 1,
                hash: "h".into(),
            },
        );
    }
    WorkflowPackage {
        root: root.to_string_lossy().into_owned().into(),
        manifest,
        overlay_paths: Vec::new(),
        lua_source: LuaSource {
            path: format!("{}/workflow.lua", root.display()).into(),
            text: lua.into(),
            hash: "h".into(),
        },
        prompts: prompt_map,
        test_files: Vec::new(),
    }
}

#[test]
fn host_authenticated_providers_are_bound_to_the_user_config() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let user = root.join("user-config");
    let workspace = root.join("project");
    std::fs::create_dir(&user).unwrap();
    std::fs::create_dir(&workspace).unwrap();
    let local = workspace.join("lazyhand.toml");
    let providers = r#"
[providers.build]
kind = "grok_build"
model = "grok-4.7"
[providers.cloud]
kind = "bedrock"
region = "us-east-1"
profile = "private-org"
model = "us.xai.grok-4.7"
role_arn = "arn:aws:iam::123456789012:role/Bedrock"
session_tags = { map-migrated = "mig123456789" }
"#;
    with_isolated_user_config(root, || {
        std::fs::write(&local, providers).unwrap();
        assert!(
            provider_inventory(&workspace)
                .unwrap_err()
                .contains("user config")
        );
        assert!(load_destination_config(&workspace).is_err());
        std::fs::write(user.join("lazyhand.toml"), providers).unwrap();
        std::fs::write(&local, "").unwrap();
        let inventory = provider_inventory(&workspace).unwrap();
        assert!(!inventory.to_string().contains("private-org"));
        assert!(!inventory.to_string().contains("123456789"));
        assert!(!inventory.to_string().contains("map-migrated"));
        for alias in ["build", "cloud"] {
            assert_eq!(inventory[alias]["supports_agent"], true);
            assert_eq!(inventory[alias]["cli_agent"], false);
        }
        for change in [
            providers.replace("private-org", "other-account"),
            providers.replace("mig123456789", "mig987654321"),
            providers.replace("role/Bedrock", "role/Other"),
            providers.replace("us-east-1", "us-west-2"),
            providers.replace("grok_build", "openai_compat"),
            providers.replace("grok-4.7", "grok-4.6"),
        ] {
            std::fs::write(&local, change).unwrap();
            assert!(provider_inventory(&workspace).is_err());
            assert!(load_destination_config(&workspace).is_err());
        }
    });
}

#[test]
fn host_authenticated_providers_refuse_incompatible_settings() {
    for base in [
        r#"kind = "grok_build"
model = "grok-4.7""#,
        r#"kind = "bedrock"
region = "us-east-1"
model = "us.xai.grok-4.7""#,
    ] {
        for field in [
            r#"bin = "other""#,
            r#"base_url = "https://example.invalid""#,
            r#"api_key = { secret = "XAI_API_KEY" }"#,
        ] {
            let def: ProviderDef = toml::from_str(&format!("{base}\n{field}")).unwrap();
            assert!(def.validate().is_err());
        }
    }
}

#[test]
fn role_bindings_parses_valid_and_rejects_malformed_or_duplicate() {
    let parsed =
        role_bindings(&["developer=openai".into(), " reviewer = ollama-fast ".into()]).unwrap();
    assert_eq!(parsed["developer"], "openai");
    assert_eq!(parsed["reviewer"], "ollama-fast");

    assert!(role_bindings(&["missing_equals".into()]).is_err());
    assert!(role_bindings(&["=openai".into()]).is_err());
    assert!(role_bindings(&["dev=".into()]).is_err());
    assert!(role_bindings(&["dev=bad alias".into()]).is_err());
    assert!(role_bindings(&["dev=openai".into(), "dev=ollama".into()]).is_err());
}

#[test]
fn provider_inventory_exposes_safe_metadata_without_endpoints_or_secrets() {
    let tmp = tempfile::tempdir().unwrap();
    with_isolated_user_config(tmp.path(), || {
        let ws = tmp.path().join("ws");
        write_workspace_providers(&ws);
        let inv = provider_inventory(&ws).unwrap();
        let serialized = inv.to_string();
        assert!(
            !serialized.contains("internal.example.invalid"),
            "{serialized}"
        );
        assert!(!serialized.contains("OPENAI_SECRET_TOKEN"), "{serialized}");
        assert!(!serialized.contains("SYSONE_SECRET"), "{serialized}");
        assert!(!serialized.contains("/opt/private/grok"), "{serialized}");
        assert!(!serialized.contains("base_url"), "{serialized}");
        assert!(!serialized.contains("api_key"), "{serialized}");

        assert_eq!(inv["openai"]["kind"], json!("openai_compat"));
        assert_eq!(inv["openai"]["model"], json!("gpt-4o-mini"));
        assert_eq!(inv["openai"]["reasoning_effort"], json!("medium"));
        assert_eq!(inv["openai"]["max_context_tokens"], json!(64_000));
        assert_eq!(inv["openai"]["max_output_tokens"], json!(8_192));
        assert_eq!(inv["openai"]["supports_agent"], json!(true));
        assert_eq!(inv["openai"]["cli_agent"], json!(false));
        assert_eq!(inv["openai"]["default"], json!(true));

        assert_eq!(inv["judge_only"]["kind"], json!("systemone"));
        assert_eq!(inv["judge_only"]["model"], json!("jev-1.14"));
        assert_eq!(inv["judge_only"]["supports_agent"], json!(false));
        assert!(inv["unconfigured_sysone"].get("model").is_none());
        assert_eq!(inv["grok"]["supports_agent"], json!(true));
        assert_eq!(inv["grok"]["cli_agent"], json!(true));
    });
}

#[test]
fn validate_draft_bindings_checks_pinning_grants_capabilities_and_no_invented_providers() {
    let tmp = tempfile::tempdir().unwrap();
    with_isolated_user_config(tmp.path(), || {
        let dest = tmp.path().join("dest");
        write_workspace_providers(&dest);
        let manifest = json!({
            "schema": "lazyhand/1",
            "name": "factory",
            "version": "0.1.0",
            "providers": {
                "default": "openai",
                "allow": ["openai", "judge_only"]
            },
            "grants": [{
                "action": "judge.call",
                "when": { "provider": ["judge_only"], "prompt": ["review"] }
            }]
        });
        let good_lua = r#"
function workflow.main()
  agent.run("developer", { provider = "openai" })
  judge { prompt = "review", provider = "judge_only" }
  return {}
end
"#;
        let pkg = build_pkg(
            &tmp.path().join("good"),
            manifest.clone(),
            good_lua,
            &[("developer", true), ("review", false)],
        );
        let roles = BTreeMap::from([
            ("developer".into(), "openai".into()),
            ("review".into(), "judge_only".into()),
        ]);
        validate_draft_bindings(&pkg, &dest, &roles).unwrap();

        let conflict = build_pkg(
            &tmp.path().join("conflict"),
            manifest.clone(),
            r#"function workflow.main() agent.run("developer", { provider = "judge_only" }) return {} end"#,
            &[("developer", true)],
        );
        let err = validate_draft_bindings(
            &conflict,
            &dest,
            &BTreeMap::from([("developer".into(), "openai".into())]),
        )
        .unwrap_err();
        assert!(err.contains("conflicts with selected `openai`"), "{err}");

        let unpinned = build_pkg(
            &tmp.path().join("unpinned"),
            manifest.clone(),
            r#"function workflow.main() agent.run("developer", {}) return {} end"#,
            &[("developer", true)],
        );
        let err = validate_draft_bindings(
            &unpinned,
            &dest,
            &BTreeMap::from([("developer".into(), "openai".into())]),
        )
        .unwrap_err();
        assert!(err.contains("must pin"), "{err}");

        let uncovered_grant = build_pkg(
            &tmp.path().join("uncovered"),
            manifest.clone(),
            r#"function workflow.main() judge { prompt = "review", provider = "openai" } return {} end"#,
            &[("review", false)],
        );
        let err = validate_draft_bindings(
            &uncovered_grant,
            &dest,
            &BTreeMap::from([("review".into(), "openai".into())]),
        )
        .unwrap_err();
        assert!(
            err.contains("not covered by manifest judge.call grants"),
            "{err}"
        );

        let non_agent = build_pkg(
            &tmp.path().join("non_agent"),
            manifest,
            r#"function workflow.main() agent.run("developer", { provider = "judge_only" }) return {} end"#,
            &[("developer", true)],
        );
        let err = validate_draft_bindings(
            &non_agent,
            &dest,
            &BTreeMap::from([("developer".into(), "judge_only".into())]),
        )
        .unwrap_err();
        assert!(err.contains("does not support agent"), "{err}");

        let invented = build_pkg(
            &tmp.path().join("invented"),
            json!({
                "schema": "lazyhand/1",
                "name": "f",
                "version": "0.1.0",
                "providers": { "default": "ghost" }
            }),
            r#"function workflow.main() return {} end"#,
            &[],
        );
        let err = validate_draft_bindings(&invented, &dest, &BTreeMap::new()).unwrap_err();
        assert!(err.contains("unknown provider `ghost`"), "{err}");
    });
}

#[test]
fn validate_draft_bindings_ignores_ancestor_workspace_config_when_destination_uninitialized() {
    let tmp = tempfile::tempdir().unwrap();
    with_isolated_user_config(tmp.path(), || {
        let ancestor = tmp.path().join("ancestor");
        write_workspace_providers(&ancestor);

        let user_dir = tmp.path().join("user-config");
        std::fs::create_dir_all(&user_dir).unwrap();
        std::fs::write(
            user_dir.join("lazyhand.toml"),
            r#"
[providers.user_only]
kind = "openai_compat"
base_url = "https://user.example.invalid/v1"
model = "user-model"
"#,
        )
        .unwrap();

        let uninit_dest = ancestor.join("nested").join("new-repo");
        std::fs::create_dir_all(&uninit_dest).unwrap();

        let pkg_ancestor_provider = build_pkg(
            &tmp.path().join("pkg1"),
            json!({
                "schema": "lazyhand/1",
                "name": "f",
                "version": "0.1.0",
                "providers": { "default": "openai" }
            }),
            r#"function workflow.main() agent.run("developer", { provider = "openai" }) return {} end"#,
            &[("developer", true)],
        );
        let err = validate_draft_bindings(&pkg_ancestor_provider, &uninit_dest, &BTreeMap::new())
            .unwrap_err();
        assert!(err.contains("unknown provider `openai`"), "{err}");

        let pkg_user_provider = build_pkg(
            &tmp.path().join("pkg2"),
            json!({
                "schema": "lazyhand/1",
                "name": "f",
                "version": "0.1.0",
                "providers": { "default": "user_only" }
            }),
            r#"function workflow.main() agent.run("developer", { provider = "user_only" }) return {} end"#,
            &[("developer", true)],
        );
        validate_draft_bindings(&pkg_user_provider, &uninit_dest, &BTreeMap::new()).unwrap();
    });
}

#[test]
fn validate_run_bindings_allows_empty_roles_separates_authoring_and_checks_judge_grants() {
    let tmp = tempfile::tempdir().unwrap();
    with_isolated_user_config(tmp.path(), || {
        let empty_ws = tmp.path().join("empty_ws");
        std::fs::create_dir_all(&empty_ws).unwrap();
        let pkg = build_pkg(
            &tmp.path().join("pkg"),
            json!({
                "schema": "lazyhand/1",
                "name": "demo",
                "version": "0.1.0",
                "providers": {
                    "default": "missing_unused",
                    "allow": ["openai", "judge_only"]
                },
                "grants": [{
                    "action": "judge.call",
                    "when": { "provider": ["judge_only"] }
                }]
            }),
            r#"function workflow.main() agent.run("developer", {}) judge { prompt = "review" } return {} end"#,
            &[("developer", true), ("review", false)],
        );

        validate_run_bindings(&pkg, &empty_ws, &BTreeMap::new(), false).unwrap();

        let ws = tmp.path().join("ws");
        write_workspace_providers(&ws);
        let future_roles = BTreeMap::from([("future_role".into(), "openai".into())]);
        validate_run_bindings(&pkg, &ws, &future_roles, true).unwrap();
        let err = validate_run_bindings(&pkg, &ws, &future_roles, false).unwrap_err();
        assert!(err.contains("unknown prompt `future_role`"), "{err}");

        let bad_cap = BTreeMap::from([("developer".into(), "judge_only".into())]);
        let err = validate_run_bindings(&pkg, &ws, &bad_cap, false).unwrap_err();
        assert!(err.contains("does not support agent"), "{err}");

        let disallowed = BTreeMap::from([("developer".into(), "grok".into())]);
        let err = validate_run_bindings(&pkg, &ws, &disallowed, false).unwrap_err();
        assert!(err.contains("not in allowed providers"), "{err}");

        let uncovered_judge = BTreeMap::from([("review".into(), "openai".into())]);
        let err = validate_run_bindings(&pkg, &ws, &uncovered_judge, false).unwrap_err();
        assert!(
            err.contains("not covered by manifest judge.call grants"),
            "{err}"
        );

        let ok_judge = BTreeMap::from([("review".into(), "judge_only".into())]);
        validate_run_bindings(&pkg, &ws, &ok_judge, false).unwrap();
    });
}
