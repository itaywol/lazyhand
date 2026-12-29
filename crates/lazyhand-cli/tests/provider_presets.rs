use std::path::{Path, PathBuf};

use assert_cmd::Command as AssertCommand;
use predicates::prelude::*;

fn lazyhand_bin() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_lazyhand"))
}

fn isolated(root: &Path) -> AssertCommand {
    let mut cmd = AssertCommand::new(lazyhand_bin());
    cmd.env("HOME", root.join("home"))
        .env("XDG_CONFIG_HOME", root.join("xdg"))
        .env("XDG_DATA_HOME", root.join("home/.local/share"))
        .env("LAZYHAND_CONFIG_DIR", root.join("xdg/lazyhand"))
        .env("LAZYHAND_DATA_DIR", root.join("personal"))
        .env("LAZYHAND_STATE_DIR", root.join("state"))
        .env("LAZYHAND_SHARE_DIR", root.join("share"))
        .env("LAZYHAND_DISABLE_KEYCHAIN", "1")
        .env("GROK_HOME", root.join("home/.grok"))
        .env("AWS_EC2_METADATA_DISABLED", "true")
        .env("AWS_CONFIG_FILE", root.join("aws-config"))
        .env("AWS_SHARED_CREDENTIALS_FILE", root.join("aws-credentials"))
        .env_remove("AWS_CONTAINER_CREDENTIALS_FULL_URI")
        .env_remove("AWS_CONTAINER_CREDENTIALS_RELATIVE_URI")
        .env_remove("AWS_WEB_IDENTITY_TOKEN_FILE")
        .env_remove("OPENAI_API_KEY")
        .env_remove("OPENROUTER_API_KEY")
        .env_remove("AWS_REGION")
        .env_remove("AWS_DEFAULT_REGION")
        .env_remove("AWS_PROFILE")
        .env_remove("AWS_ACCESS_KEY_ID")
        .env_remove("AWS_SECRET_ACCESS_KEY")
        .env_remove("AWS_SESSION_TOKEN");
    cmd
}

#[test]
fn new_never_writes_workspace_provider_blocks_for_bedrock_or_grok_build() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();

    let bedrock_proj = root.join("bedrock-proj");
    isolated(root)
        .args([
            "new",
            bedrock_proj.to_str().unwrap(),
            "--non-interactive",
            "--no-lsp",
            "--template",
            "self-evolving-workflow",
            "--provider",
            "bedrock",
        ])
        .assert()
        .success()
        .stdout(predicate::str::contains(
            "No [providers.bedrock] in the user config",
        ));
    let bedrock_toml = std::fs::read_to_string(bedrock_proj.join("lazyhand.toml")).unwrap();
    assert!(
        toml::from_str::<toml::Value>(&bedrock_toml)
            .unwrap()
            .get("providers")
            .is_none(),
        "{bedrock_toml}"
    );
    let bedrock_manifest =
        std::fs::read_to_string(bedrock_proj.join("workflows/bedrock-proj/manifest.yaml")).unwrap();
    assert!(
        bedrock_manifest.contains("default: bedrock"),
        "{bedrock_manifest}"
    );
    assert!(
        bedrock_manifest.contains("allow: [bedrock]"),
        "{bedrock_manifest}"
    );
    assert!(
        bedrock_manifest.contains("timeout: 15m"),
        "{bedrock_manifest}"
    );

    let gb_proj = root.join("gb-proj");
    isolated(root)
        .args([
            "new",
            gb_proj.to_str().unwrap(),
            "--non-interactive",
            "--no-lsp",
            "--template",
            "agent",
            "--provider",
            "grok-build",
        ])
        .assert()
        .success()
        .stdout(predicate::str::contains(
            "No [providers.grok_build] in the user config",
        ));
    let gb_toml = std::fs::read_to_string(gb_proj.join("lazyhand.toml")).unwrap();
    assert!(!gb_toml.contains("[providers."), "{gb_toml}");
    assert!(!gb_toml.contains("grok_build"), "{gb_toml}");
    assert!(!gb_toml.contains("grok-build"), "{gb_toml}");
    let gb_manifest =
        std::fs::read_to_string(gb_proj.join("workflows/gb-proj/manifest.yaml")).unwrap();
    assert!(gb_manifest.contains("default: grok_build"), "{gb_manifest}");

    let config_dir = root.join("xdg/lazyhand");
    std::fs::create_dir_all(&config_dir).unwrap();
    std::fs::write(
        config_dir.join("lazyhand.toml"),
        r#"[defaults]
provider = "bedrock"

[providers.bedrock]
kind = "bedrock"
model = "us.xai.grok-4.7"
region = "us-east-1"
reasoning_effort = "medium"
"#,
    )
    .unwrap();

    let inherited_proj = root.join("inherited-proj");
    isolated(root)
        .args([
            "new",
            inherited_proj.to_str().unwrap(),
            "--non-interactive",
            "--no-lsp",
            "--template",
            "bare",
        ])
        .assert()
        .success()
        .stdout(predicate::str::contains("No [providers.bedrock]").not());
    let inherited_toml = std::fs::read_to_string(inherited_proj.join("lazyhand.toml")).unwrap();
    assert!(!inherited_toml.contains("[providers."), "{inherited_toml}");
    let inherited_manifest =
        std::fs::read_to_string(inherited_proj.join("workflows/inherited-proj/manifest.yaml"))
            .unwrap();
    assert!(
        inherited_manifest.contains("default: bedrock"),
        "{inherited_manifest}"
    );
}

#[cfg(feature = "setup")]
#[test]
fn init_bedrock_and_grok_build_save_user_global_only_preserve_files_and_show() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let config_dir = root.join("xdg/lazyhand");
    let personal = root.join("personal");
    std::fs::create_dir_all(&config_dir).unwrap();
    std::fs::create_dir_all(personal.join("workflows/evolve/prompts")).unwrap();

    let secret_value = "sk-never-reveal-this-secret";
    let creds_path = config_dir.join("credentials.toml");
    let creds_body = format!("[secrets]\nOPENAI_API_KEY = \"{secret_value}\"\n");
    std::fs::write(&creds_path, &creds_body).unwrap();

    std::fs::write(
        config_dir.join("lazyhand.toml"),
        r#"[approvals]
channel = "terminal"

[providers.openai]
kind = "openai_compat"
base_url = "https://api.openai.com/v1"
model = "gpt-4o-mini"
api_key = { secret = "OPENAI_API_KEY" }
"#,
    )
    .unwrap();

    std::fs::write(
        personal.join("lazyhand.toml"),
        "[workspace]\nworkflows = [\"workflows/*\"]\npromote_to = \"workflows\"\n",
    )
    .unwrap();
    std::fs::write(
        personal.join("workflows/evolve/manifest.yaml"),
        "schema: lazyhand/1\nname: evolve\nversion: 0.1.0\n",
    )
    .unwrap();
    std::fs::write(
        personal.join("workflows/evolve/workflow.lua"),
        "function workflow.main() return {} end\n",
    )
    .unwrap();
    let custom_prompt = "---\nname: evolve\noutput: { type: object }\n---\n# keep user edits\n";
    let prompt_path = personal.join("workflows/evolve/prompts/evolve.md");
    std::fs::write(&prompt_path, custom_prompt).unwrap();

    std::fs::write(
        root.join("aws-credentials"),
        "[corp]\naws_access_key_id = test-id\naws_secret_access_key = test-secret\n",
    )
    .unwrap();
    let default_bedrock = isolated(root)
        .env("AWS_ACCESS_KEY_ID", "test-id")
        .env("AWS_SECRET_ACCESS_KEY", "test-secret")
        .args(["init", "--non-interactive", "--provider", "bedrock"])
        .output()
        .unwrap();
    let default_stdout = String::from_utf8_lossy(&default_bedrock.stdout);
    assert!(
        default_bedrock.status.success() && default_stdout.contains("Saved provider `bedrock`"),
        "stdout={default_stdout}\nstderr={}",
        String::from_utf8_lossy(&default_bedrock.stderr)
    );
    let parsed: toml::Value =
        toml::from_str(&std::fs::read_to_string(config_dir.join("lazyhand.toml")).unwrap())
            .unwrap();
    assert_eq!(parsed["defaults"]["provider"].as_str(), Some("bedrock"));
    let bedrock = &parsed["providers"]["bedrock"];
    assert_eq!(bedrock["kind"].as_str(), Some("bedrock"));
    assert_eq!(bedrock["model"].as_str(), Some("us.xai.grok-4.7"));
    assert_eq!(bedrock["region"].as_str(), Some("us-east-1"));
    assert_eq!(bedrock["reasoning_effort"].as_str(), Some("medium"));
    assert!(bedrock.get("profile").is_none());
    assert!(bedrock.get("api_key").is_none());
    assert!(bedrock.get("base_url").is_none());
    assert!(bedrock.get("command").is_none());

    let custom_bedrock = isolated(root)
        .args([
            "init",
            "--non-interactive",
            "--provider",
            "bedrock",
            "--region",
            "eu-west-1",
            "--profile",
            "corp",
            "--role-arn",
            "arn:aws:iam::123456789012:role/Bedrock",
            "--session-tag",
            "map-migrated=mig123456789",
            "--session-tag",
            "team=Engineering",
        ])
        .output()
        .unwrap();
    let custom_stdout = String::from_utf8_lossy(&custom_bedrock.stdout);
    assert!(
        custom_bedrock.status.success() && custom_stdout.contains("Saved provider `bedrock`"),
        "stdout={custom_stdout}\nstderr={}",
        String::from_utf8_lossy(&custom_bedrock.stderr)
    );
    let parsed: toml::Value =
        toml::from_str(&std::fs::read_to_string(config_dir.join("lazyhand.toml")).unwrap())
            .unwrap();
    assert!(parsed["providers"].get("openai").is_some());
    assert_eq!(
        parsed["providers"]["bedrock"]["region"].as_str(),
        Some("eu-west-1")
    );
    assert_eq!(
        parsed["providers"]["bedrock"]["profile"].as_str(),
        Some("corp")
    );
    let tags = &parsed["providers"]["bedrock"]["session_tags"];
    assert_eq!(tags["map-migrated"].as_str(), Some("mig123456789"));
    assert_eq!(tags["team"].as_str(), Some("Engineering"));
    assert!(custom_stdout.contains("role, session tags and model access not tested"));

    let shown = isolated(root)
        .args(["init", "--show"])
        .assert()
        .success()
        .stdout(predicate::str::contains("[providers.bedrock]"))
        .stdout(predicate::str::contains("kind: bedrock"))
        .stdout(predicate::str::contains("model: us.xai.grok-4.7"))
        .stdout(predicate::str::contains("region: eu-west-1"))
        .stdout(predicate::str::contains("profile: corp"))
        .stdout(predicate::str::contains("session_tag: map-migrated"))
        .stdout(predicate::str::contains("mig123456789").not())
        .stdout(predicate::str::contains("reasoning_effort: medium"))
        .stdout(predicate::str::contains(
            "OPENAI_API_KEY (credentials file)",
        ))
        .get_output()
        .clone();
    let shown_out = String::from_utf8(shown.stdout).unwrap();
    assert!(!shown_out.contains(secret_value), "{shown_out}");

    let gb = isolated(root)
        .args(["init", "--non-interactive", "--provider", "grok-build"])
        .output()
        .unwrap();
    let gb_stdout = String::from_utf8_lossy(&gb.stdout);
    assert!(
        !gb.status.success()
            && gb_stdout.contains("Saved provider `grok_build`")
            && gb_stdout.contains("verify: FAIL"),
        "stdout={gb_stdout}\nstderr={}",
        String::from_utf8_lossy(&gb.stderr)
    );
    let parsed: toml::Value =
        toml::from_str(&std::fs::read_to_string(config_dir.join("lazyhand.toml")).unwrap())
            .unwrap();
    assert_eq!(parsed["defaults"]["provider"].as_str(), Some("grok_build"));
    let grok_build = &parsed["providers"]["grok_build"];
    assert_eq!(grok_build["kind"].as_str(), Some("grok_build"));
    assert_eq!(grok_build["model"].as_str(), Some("grok-4.7"));
    assert_eq!(grok_build["reasoning_effort"].as_str(), Some("medium"));
    assert!(grok_build.get("api_key").is_none());
    assert!(grok_build.get("base_url").is_none());
    assert!(grok_build.get("command").is_none());
    assert!(grok_build.get("region").is_none());
    assert!(grok_build.get("profile").is_none());

    let shown_gb = isolated(root)
        .args(["init", "--show"])
        .assert()
        .success()
        .stdout(predicate::str::contains("[providers.grok_build]"))
        .stdout(predicate::str::contains("kind: grok_build"))
        .stdout(predicate::str::contains("model: grok-4.7"))
        .get_output()
        .clone();
    assert!(
        !String::from_utf8(shown_gb.stdout)
            .unwrap()
            .contains(secret_value)
    );

    assert_eq!(std::fs::read_to_string(&creds_path).unwrap(), creds_body);
    assert_eq!(
        std::fs::read_to_string(&prompt_path).unwrap(),
        custom_prompt
    );
}

#[cfg(feature = "setup")]
#[test]
fn init_rejects_inapplicable_flags_and_never_autodetects_billable_routes() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let config_file = root.join("xdg/lazyhand/lazyhand.toml");

    for (args, expected) in [
        (
            vec![
                "init",
                "--non-interactive",
                "--provider",
                "bedrock",
                "--session-tag",
                "team=qa",
            ],
            "--session-tag requires --role-arn",
        ),
        (
            vec![
                "init",
                "--non-interactive",
                "--provider",
                "grok-build",
                "--session-tag",
                "team=qa",
            ],
            "only used by --provider bedrock",
        ),
        (
            vec![
                "init",
                "--non-interactive",
                "--provider",
                "openai",
                "--region",
                "us-east-1",
            ],
            "--region is only used by --provider bedrock",
        ),
        (
            vec![
                "init",
                "--non-interactive",
                "--provider",
                "grok-build",
                "--profile",
                "corp",
            ],
            "--profile is only used by --provider bedrock",
        ),
        (
            vec![
                "init",
                "--non-interactive",
                "--provider",
                "grok-build",
                "--command",
                "/opt/grok",
            ],
            "--command is only used by --provider grok",
        ),
        (
            vec![
                "init",
                "--non-interactive",
                "--provider",
                "grok-build",
                "--base-url",
                "https://example.test/v1",
            ],
            "--base-url is not used by --provider grok-build",
        ),
        (
            vec![
                "init",
                "--non-interactive",
                "--provider",
                "bedrock",
                "--base-url",
                "https://example.test/v1",
            ],
            "--base-url is not used by --provider bedrock",
        ),
        (
            vec![
                "init",
                "--non-interactive",
                "--provider",
                "bedrock",
                "--key-stdin",
            ],
            "--key-stdin is not used by --provider bedrock",
        ),
        (
            vec![
                "init",
                "--non-interactive",
                "--provider",
                "grok-build",
                "--key-stdin",
            ],
            "--key-stdin is not used by --provider grok-build",
        ),
        (
            vec![
                "init",
                "--non-interactive",
                "--provider",
                "bedrock",
                "--region",
                "not a region",
            ],
            "region",
        ),
        (
            vec![
                "init",
                "--non-interactive",
                "--provider",
                "grok-build",
                "--model",
                "gpt-4o-mini",
            ],
            "grok_build",
        ),
    ] {
        isolated(root)
            .args(&args)
            .assert()
            .failure()
            .stderr(predicate::str::contains(expected));
        assert!(!config_file.exists(), "unexpected save for {args:?}");
    }

    let autodetect = isolated(root)
        .env("PATH", "/nonexistent")
        .env("AWS_REGION", "us-east-1")
        .env("AWS_PROFILE", "prod")
        .env("AWS_ACCESS_KEY_ID", "AKIAIOSFODNN7EXAMPLE")
        .env(
            "AWS_SECRET_ACCESS_KEY",
            "wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY",
        )
        .args(["init", "--non-interactive"])
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&autodetect.stdout);
    assert!(!stdout.contains("Saved provider `bedrock`"), "{stdout}");
    assert!(!stdout.contains("Saved provider `grok_build`"), "{stdout}");
    if config_file.is_file() {
        let text = std::fs::read_to_string(&config_file).unwrap();
        assert!(!text.contains("[providers.bedrock]"), "{text}");
        assert!(!text.contains("[providers.grok_build]"), "{text}");
    }
}
