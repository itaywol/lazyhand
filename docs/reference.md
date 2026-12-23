# Reference

## Nix

```bash
nix run https://github.com/itaywol/lazyhand/archive/main.tar.gz
nix profile add https://github.com/itaywol/lazyhand/archive/main.tar.gz
```

The repository uses SHA-256 git objects, which the `github:` flake fetcher rejects. Use the archive URL, or `archive/refs/tags/<tag>.tar.gz` to pin a release.

Prebuilt binaries for `x86_64-linux`, `aarch64-linux`, and `aarch64-darwin` are pushed to [lazyhand.cachix.org](https://lazyhand.cachix.org) on every commit to `main`. The flake's `nixConfig` offers the cache on first use. To trust it system-wide on NixOS:

```nix
nix.settings = {
  substituters = [ "https://lazyhand.cachix.org" ];
  trusted-public-keys = [ "lazyhand.cachix.org-1:xgqhV/BSmdtpUrYQERhSBCfZYtOKZVgFyp7XGtkY5+M=" ];
};
```

Consume the flake without `inputs.nixpkgs.follows`, or the derivation differs from the cached one and builds from source.

From a checkout, `nix build` produces `./result/bin/lazyhand`. That output also installs bash, zsh, and fish completions, the `lazyhand(1)` and `lazyhand-lua(7)` man pages, and editor assets under `share/lazyhand/`:

| Path | Contents |
| --- | --- |
| `share/bash-completion/completions/lazyhand.bash` | bash completions |
| `share/zsh/site-functions/_lazyhand` | zsh completions |
| `share/fish/vendor_completions.d/lazyhand.fish` | fish completions |
| `share/man/man1/lazyhand.1.gz` | `lazyhand(1)` |
| `share/man/man7/lazyhand-lua.7.gz` | `lazyhand-lua(7)` |
| `share/lazyhand/lua/lazyhand.d.lua` | LuaLS typings |
| `share/lazyhand/lua/lazyhand/test.lua` | `require("lazyhand.test")` |
| `share/lazyhand/schemas/manifest.schema.json` | manifest schema |
| `share/lazyhand/schemas/lazyhand.toml.schema.json` | workspace schema |
| `share/lazyhand/luarc.json` | LuaLS config for this store path |

`luarc.json` sets `Lua.runtime.version` to `Lua 5.5` and `Lua.workspace.library` to that package's `share/lazyhand/lua`, so a Home Manager module can point at the store path from the installed generation. Completions are generated from the built binary only when the build platform can run it. A cross build, such as `aarch64-linux` from `x86_64-linux`, still installs the binary, man pages, and editor assets.

Override Cargo features on the package. `buildNoDefaultFeatures` and `buildFeatures` are the same knobs later minimal and daemon feature sets can use:

```nix
lazyhand.override {
  buildNoDefaultFeatures = true;
  buildFeatures = [ "lua54" ];
}
```

That override selects the `lua54` feature and writes `Lua 5.4` into `luarc.json`. `packages.<system>.lazyhand-managed` keeps the default features and leaves out `setup`. NixOS and Home Manager modules default to that package. Standalone installs use `packages.<system>.lazyhand`. Configurations can apply `overlays.default` (`pkgs.lazyhand` and `pkgs.lazyhand-managed`) or consume the flake packages directly. `nix develop` opens a shell with the Rust toolchain, a C compiler, and `cargo-deny` when the host platform provides it. `nix flake check` builds `checks.<system>.package-contents` and `checks.<system>.managed-package-contents`, which check the binary, completions, both man pages, the editor assets, and that `luarc.json` is valid JSON. The managed check also asserts that `setup` and `init` are omitted and that `new`, `daemon`, and `tui` remain. It also evaluates `checks.<system>.nixos-module` (Linux) and `checks.<system>.home-manager-module`.

NixOS (`services.lazyhand`) and Home Manager (`programs.lazyhand`, including editor assets under `share/lazyhand/`) are documented in [NixOS and Home Manager](nix.md). The flake exports `nixosModules.lazyhand`, `nixosModules.default`, `homeManagerModules.lazyhand`, `homeManagerModules.default`, and the same Home Manager module as `homeModules`.

## Usage

The `lazyhand(1)` man page is in [`docs/man/lazyhand.1`](man/lazyhand.1). The Lua workflow API is in [`docs/man/lazyhand-lua.7`](man/lazyhand-lua.7).

```bash
# Configure this machine: provider, model, API key, and a live check
lazyhand init
lazyhand init --show
lazyhand init --non-interactive --provider openai --key-stdin

# Scaffold a project. Reads [defaults].provider from the user config.
lazyhand new my-workflows
lazyhand new . --provider ollama --no-lsp

# Shell completions and editor setup
lazyhand completions zsh
lazyhand completions --install
lazyhand setup status
lazyhand setup editors
lazyhand setup lsp

# List workspace workflow members (name + relative path)
lazyhand workflow list
lazyhand workflow diff <name>
lazyhand workflow promote <name>
lazyhand grants apply [dir] --from-events <jsonl> --dry-run
lazyhand tui [[ALIAS=]PATH]... [--connect [ALIAS=]URL]... [--token [ALIAS=]SECRET]...
lazyhand tui --connect http://127.0.0.1:7420
lazyhand run --remote http://127.0.0.1:7420 local/demo --input note=hello
lazyhand remote --url http://127.0.0.1:7420 health

# Target any workflow by path, workspace member name, draft name, or omit when inside a workflow directory
lazyhand check [target]
lazyhand test [target]
lazyhand run [target] [value]
lazyhand run [target] --input key=value
lazyhand run [target] --no-tui
lazyhand graph [target]
lazyhand graph [target] --view steps --expand --from-trace last
lazyhand repl [target]
lazyhand setup lsp [target]

# Inspect the most recent recorded trace, or one summary line
lazyhand trace last
lazyhand trace last --summary
lazyhand trace <run-id> --summary

# Check configured model providers
lazyhand providers doctor
```

## Build features

`cargo build`, `cargo install`, the default Nix package (`#lazyhand`), and the release binaries use the default features: `lua55`, `tui`, `setup`, `repl`, `daemon`, `remote`, `telegram`, and `onepassword`. That is the full CLI. The NixOS and Home Manager modules default to `#lazyhand-managed`, which keeps those features except `setup`. A smaller binary can omit optional pieces:

```bash
cargo build -p lazyhand-cli --no-default-features --features lua55
cargo build -p lazyhand-cli --no-default-features --features lua55,tui
cargo build -p lazyhand-cli --no-default-features --features lua55,setup,repl
cargo build -p lazyhand-cli --no-default-features --features lua55,telegram,onepassword
```

Use `lua54` instead of `lua55` for the Lua 5.4 runtime. Do not enable both.

| Feature | What it includes |
| --- | --- |
| `tui` | `lazyhand tui`, the interactive view of `lazyhand run`, and bare `lazyhand` opening the workspace on a terminal. Compiles `ratatui`, `crossterm`, and `shlex`. |
| `setup` | `lazyhand setup` and `lazyhand init`. Compiles `cliclack`. |
| `repl` | `lazyhand repl`. Compiles `rustyline`. |
| `daemon` | `lazyhand daemon`. Compiles `lazyhand-daemon`. |
| `remote` | `lazyhand remote`, `lazyhand run --remote`, and `lazyhand tui --connect`. Compiles `reqwest` and the SSE client. |
| `telegram` | Telegram approval and input prompts. Compiles `lazyhand-channels`. |
| `onepassword` | The 1Password `op` secret backend. |

`check`, `test`, `run`, `graph`, `trace`, `providers`, `completions`, `new`, `init-lsp`, `workflow`, `grants`, `mcp`, `spec`, and `schema` stay in every build. `lazyhand setup lsp` writes the same files as `init-lsp`. Default builds hide `init-lsp` from top-level help; a build without `setup` still lists it. `init-lsp` does not use `cliclack`. `lazyhand new` still scaffolds a project without `cliclack`. The template picker and the `.vscode` prompt need `setup`.

Compiled-out commands stay hidden from `--help` and from `lazyhand completions`. Invoking one exits with an error such as `init is not included in this build (rebuild with --features setup)`. `lazyhand help` for a command this build left out uses that same error. `--no-tui` remains available so scripts keep working when `tui` is omitted. Passing `--tui` to a build without that feature exits with the same kind of error, and `lazyhand run` on a terminal uses the line-oriented runner.

A build without `telegram` still reads `[approvals.telegram]`. If that table sets `enabled = true`, the run exits with `Telegram approvals are not compiled into this lazyhand build`. A build without `onepassword` leaves the 1Password backend out. If `[secrets]` enables 1Password and a secret is missing, `lazyhand run` says that 1Password support is not compiled into this build. `lazyhand providers doctor` reports the same. Neither prints a secret reference.

## Container

```bash
docker run --rm -it ghcr.io/itaywol/lazyhand --help
docker run --rm -it -v "$PWD:/workspace" ghcr.io/itaywol/lazyhand check
```

The image is a minimal `debian:trixie-slim` build for `linux/amd64` and `linux/arm64`. It runs as UID 10001. The process working directory is `/workspace`. User config is written under `/home/lazyhand/.config/lazyhand`.

## Machine setup

`lazyhand init` writes the user config at `$LAZYHAND_CONFIG_DIR/lazyhand.toml`, or `dirs::config_dir()/lazyhand/lazyhand.toml` when that variable is unset. It stores `[providers.<alias>]` and `[defaults] provider`. API presets (`openai`, `openrouter`, `openai-compat`) use the `openai_compat` adapter. Ollama does not need a key.

A `grok_cli` provider runs `agent.run` through the official Grok CLI and the existing subscription login in `~/.grok/auth.json`. Set `kind = "grok_cli"` and optionally `command` or `bin` when the binary is not `grok` on `PATH`. Lazyhand starts an isolated temporary `GROK_HOME`, exposes only the step `allow` list through a local MCP bridge, and still evaluates permissions, approvals, secret redaction, traces, and `mcp.lock.json` in the runtime.

Secrets are resolved from the environment, then the OS keychain, then `credentials.toml` in that same directory. The file is owner-only (`0600` on Unix). `init` tries the keychain first and falls back to the file when no secret service is running. `LAZYHAND_DISABLE_KEYCHAIN=1` skips the keychain. `init --show` prints which backend holds each key and never prints secret values. Pass a key with `--key-stdin` or an environment variable. Arguments are rejected.

`[secrets]` in the user config or a workspace `lazyhand.toml` can add 1Password to that order. The backend stays off unless `[secrets.onepassword] enabled = true` or `order` lists `1password`. When it is enabled and `order` is omitted, resolution is the environment, 1Password, the OS keychain, then the credentials file.

```toml
[secrets.onepassword]
enabled = true
vault = "Example"
account = "example.1password.com"
field = "credential"
op_bin = "op"
timeout = "10s"
cache_ttl = "5m"

[secrets.onepassword.refs]
OPENAI_API_KEY = "op://Example/OpenAI/credential"
```

A name in `refs` is read with `op read` of that `op://` URI. Each `refs` value has to be an `op://` URI. Other names use `op://<vault>/<name>/<field>` when `vault` is set (`field` defaults to `credential`). Resolved values stay in process memory for `cache_ttl` (default `5m`) and are zeroized when the cache entry expires. `timeout` (default `10s`) stops an `op` process that is waiting for an interactive sign-in. The `op` CLI reads `OP_SERVICE_ACCOUNT_TOKEN` from the environment for a headless service account; lazyhand does not put secret values on the command line. `account` is forwarded as `op --account` for a desktop session. If `op` is missing, not signed in, or times out, resolution continues with the next backend. `lazyhand providers doctor` reports whether the `op` binary is available, whether a service-account token is set or `op whoami` succeeds, and how many refs are configured. It does not print secret values or `op` stderr.

`init` copies `manifest.schema.json`, `lazyhand.toml.schema.json`, and `lazyhand.d.lua` next to the user config. Before it exits it runs the same authenticated check as `lazyhand providers doctor`. On a TTY, after that check, it prints what it detected and asks two questions that default to no: install shell completions for the current shell, and set up detected editors. `--non-interactive`, `--key-stdin`, and a non-TTY run skip those questions. A failure in that optional step does not change the exit code.

`lazyhand new` writes a project. `--template daemon` adds a loopback `[daemon]` block and a README for `lazyhand daemon` and `lazyhand tui --connect`. The workflow lives under `workflows/<name>/`, named from the project directory by replacing characters other than ASCII letters, digits, `_`, and `-` with `-`, then removing leading and trailing `-`. `new` prints the workflow name it chose. A folder named `root` keeps that name. If nothing valid remains, `new` exits with an error. The default project routes a task, explores it, and can draft reusable workflows under `_drafts/`. `--provider` selects the alias written to `providers.default` and `providers.allow`. Without that flag, `new` reads `[defaults].provider` and falls back to `ollama`. When that alias is already in the user config, the project `lazyhand.toml` omits a duplicate `[providers.<alias>]` block. Generated `manifest.yaml` files start with `# yaml-language-server: $schema=../../manifest.schema.json`. Generated `lazyhand.toml` files start with `#:schema ./lazyhand.toml.schema.json` when the project schema is written, or with the user-config schema path when `--no-lsp` skips it. Unless `--no-lsp` is set, `new` also writes `lazyhand.d.lua`, `.luarc.json`, `manifest.schema.json`, and `lazyhand.toml.schema.json` at the project root. `new` then runs offline `check` and `test`. It writes `[approvals] channel = "terminal"`. On a TTY it then asks whether to add `.vscode` workspace settings and extension recommendations. That question defaults to no and is skipped with `--non-interactive` or without a TTY. From the project folder, `check`, `test`, `run`, and `graph` use `[workspace].default` when it is set, or the only workspace member when `default` is omitted. After a promotion, the generated default keeps those commands on the original project workflow.

On a terminal, bare `lazyhand` and `lazyhand tui` open the TUI when the `tui` feature is compiled in, which it is by default, including in a folder with no workspace or workflow. With nothing loaded, the Workspaces pane is empty and the main area says how to create a workflow with `lazyhand new <name>` or open a workspace. Opening the TUI does not create files. A path that does not exist is an error. Scripted commands such as `check`, `test`, and `run` still fail when no workflow is found. Non-terminal bare `lazyhand` prints command usage. When the current directory has no workspace or workflow, a build without `tui` prints the next steps (`lazyhand --help`, `lazyhand init`, `lazyhand new <name>`, or opening an existing workspace or workflow path) and exits successfully.

## Shell completions and editor setup

`lazyhand completions` prints or installs a completion script for bash, zsh, fish, or powershell. `lazyhand setup` installs editor support or reports what is already set up. Flags are in `lazyhand completions --help` and `lazyhand setup --help`.

| Shell | File |
| --- | --- |
| bash | `~/.local/share/bash-completion/completions/lazyhand` |
| zsh | `~/.zsh/completions/_lazyhand` |
| fish | `~/.config/fish/completions/lazyhand.fish` |
| powershell | `lazyhand.ps1` in the lazyhand config directory, plus a marked block in `$PROFILE` |

## Workspaces

`lazyhand.toml` declares workspace workflow members under `[workspace]` (paths or single-segment `*` globs, relative to `lazyhand.toml`):

```toml
[workspace]
workflows = ["workflows/*"] # or flat: ["scraper", "triage"] / ["*"]; ["."] still loads a top-level workflow
promote_to = "workflows"         # destination for `lazyhand workflow promote <name>`
default = "my-workflows"         # used from the project folder when no workflow is named
```

When `[workspace].workflows` is omitted, workspaces default to `workflows/*`. Promoting a draft outside the configured globs appends its path to `[workspace].workflows`.

## Daemon

`lazyhand new --template daemon` writes a project whose `lazyhand.toml` already contains a loopback `[daemon]` block. `lazyhand daemon` serves workflows from `lazyhand.toml` over HTTP. The command is part of the default `daemon` Cargo feature. `--config` selects the file. Without it, the daemon uses the workspace `lazyhand.toml`, then the user config. If neither file exists, the daemon starts with the default settings: loopback bind, the existing auth rules, and the default state dir. The catalog is empty and no roots are watched. `--bind` overrides `[daemon].bind`. An explicit `--config` path that does not exist, or a file that is not valid, is still an error. A non-loopback bind without auth is still refused. A daemon run of a nested workflow uses the enclosing workspace, including when the daemon was started from that workflow folder.

```toml
[daemon]
bind = "127.0.0.1:7420"
state_dir = "/var/lib/lazyhand" # default: $XDG_STATE_HOME/lazyhand
roots = [
  { id = "local", path = "." },
]
max_concurrent_runs = 4
shutdown_drain = "30s"
event_retention_runs = 100

[daemon.auth]
methods = ["bearer"]

[daemon.auth.bearer]
token_secret = "LAZYHAND_DAEMON_TOKEN"
```

`token_secret` is a secret name. The daemon resolves it through the same secret chain as every other secret: the environment, then 1Password when `[secrets]` enables it, then the OS keychain, then `credentials.toml`. `methods` is an ordered list. `bearer` compares the token in constant time and grants every scope. Additional methods plug into the same middleware.

A non-loopback `bind` address is refused unless `[daemon.auth].methods` lists at least one method. When `[approvals].channel` is `terminal` and no remote approval channel is configured, startup prints a warning: prompts wait on `POST /v1/approvals/{request_id}` until they time out. When `[approvals.telegram]` is enabled, the same prompt is also sent to Telegram, and the first answer wins. A resolved prompt records `source` as `daemon` or `telegram`.

When a `lazyhand.toml` is found and `[daemon].roots` is omitted, the directory containing that file is the only root. `roots = []`, a workspace with no workflows, and a start with no config file all begin with an empty catalog. Startup prints one line that no workflows are configured and that a root can be added with `POST /v1/registry/roots`. Each root is a workspace directory or a single workflow directory. The catalog reloads when a workflow is added, edited, or removed. `POST /v1/registry/roots` adds a root and writes it to `state_dir/roots.json` without changing `lazyhand.toml`. A runtime root survives a restart. Canonical workflow ids are `<root_id>/<workflow_name>`. A bare name resolves when it is unique across roots. Otherwise `POST /v1/runs` returns `409` and lists the matching canonical ids.

Starting a run copies the workflow into `state_dir/snapshots/<run_id>` and executes that copy. A later edit does not change the in-flight run. Catalog entries include `trust`: `trusted` or `quarantined`. Each input schema property includes `default` when the manifest sets one, and `sensitive` when the input is sensitive. A sensitive input never includes its default value; `has_default` is set when a default exists. `GET /v1/workflows/{id}/graph` returns the expanded graph for a trusted workflow. The route uses a catch-all because canonical ids contain `/`. An unknown id returns `404`. A workflow with a `load_error`, or one that is quarantined, is refused the same way a run is refused.

`GET /v1/health` does not require authentication. Other routes require the scope in parentheses. Send `Authorization: Bearer <token>` when `bearer` is configured.

| Method | Path | Scope |
| --- | --- | --- |
| GET | `/v1/workflows` | `workflows:read` |
| GET | `/v1/workflows/{id}/graph` | `workflows:read` |
| POST | `/v1/runs` | `runs:write` |
| GET | `/v1/runs` | `runs:read` |
| GET | `/v1/runs/{id}` | `runs:read` |
| POST | `/v1/runs/{id}/cancel` | `runs:write` |
| GET | `/v1/runs/{id}/events` | `runs:read` |
| GET | `/v1/approvals` | `approvals:respond` |
| POST | `/v1/approvals/{request_id}` | `approvals:respond` |
| GET | `/v1/registry/roots` | `registry:admin` |
| POST | `/v1/registry/roots` | `registry:admin` |
| DELETE | `/v1/registry/roots/{id}` | `registry:admin` |
| POST | `/v1/registry/reload` | `registry:admin` |

`POST /v1/runs` accepts `{ "workflow", "inputs" }`. It returns `429` when `max_concurrent_runs` runs are already running. Run and approval payloads pass through the redactor. A sensitive input is stored as `[sensitive]` in the run record and in `GET /v1/runs` and `GET /v1/runs/{id}`. `GET /v1/runs/{id}/events` is a server-sent event stream of graph events with `id: <seq>`. Pending approvals are also sent as `event: interaction` with the full interaction request. The stream sends keep-alives and closes after the run has finished and its events have been delivered. `Last-Event-ID` replays missed events. If that id is older than the retained log, the stream sends `event: reset`. Event files are `state_dir/events/<run_id>.jsonl`. They are separate from workspace `runs/<run_id>.jsonl` span traces. Disconnecting a client leaves a pending prompt unanswered.

A run record `status` is `running`, `succeeded`, `failed`, `cancelled`, or `interrupted`. The daemon writes one `run.finished` event for the root run. `data.status` uses those same finished values. A failed run includes `data.error` with the redacted error text, whether the run failed before the runtime started or inside Lua. Local `lazyhand run --events` output is unchanged.

`event_retention_runs` keeps that many finished runs in memory and on disk, including run records and event logs. Active runs are never pruned.

On `SIGINT` or `SIGTERM` the daemon stops accepting runs, cancels active runs, resolves pending prompts as `unavailable`, marks runs that are still active as `interrupted`, and waits up to `shutdown_drain`. On the next startup, runs still recorded as `running` are marked `interrupted`. Recovery appends one `run.finished` event with `data.status` set to `interrupted` when that run log does not already contain `run.finished`.

## Remote client

The remote client is part of the default `remote` Cargo feature. It speaks HTTP and server-sent events to a running `lazyhand daemon`. The bearer token is a secret name, not a command-line value. `--token` selects that name. Otherwise the client reads `[daemon.auth.bearer].token_secret` from the discovered `lazyhand.toml`, then `LAZYHAND_DAEMON_TOKEN`. The name is resolved through the environment, the OS keychain, and `credentials.toml`. The token is sent as `Authorization: Bearer` and is never printed.

```bash
lazyhand tui --connect http://127.0.0.1:7420
lazyhand tui --connect http://100.64.0.10:7420 --token LAZYHAND_DAEMON_TOKEN
lazyhand run --remote http://127.0.0.1:7420 local/demo --input note=hello
lazyhand run --remote http://127.0.0.1:7420 local/demo --detach
lazyhand remote --url http://127.0.0.1:7420 health
lazyhand remote --url http://127.0.0.1:7420 workflows
lazyhand remote --url http://127.0.0.1:7420 runs
lazyhand remote --url http://127.0.0.1:7420 logs <run_id>
lazyhand remote --url http://127.0.0.1:7420 cancel <run_id>
lazyhand remote --url http://127.0.0.1:7420 approve <request_id> --value yes
lazyhand remote --url http://127.0.0.1:7420 approve <request_id> --outcome approved --scope once
lazyhand remote --url http://127.0.0.1:7420 roots
lazyhand remote --url http://127.0.0.1:7420 roots add extra /srv/workflows
lazyhand remote --url http://127.0.0.1:7420 roots remove extra
lazyhand remote --url http://127.0.0.1:7420 roots reload
```

`lazyhand tui --connect <url>` loads `GET /v1/workflows` into the same workspace view. An empty catalog opens with an empty Workspaces pane and an `Empty catalog` overview. Selecting a workflow loads `GET /v1/workflows/{id}/graph`. If that request fails, the view keeps a Start/Finish placeholder and shows a short notice. A catalog entry with `load_error` is shown and cannot be started. Starting a workflow calls `POST /v1/runs` and reloads the graph. The input form shows non-sensitive defaults. Sensitive fields are masked; a sensitive field with `has_default` can be left empty so the daemon applies its default. **h** lists that workflow's daemon runs and follows the chosen run id without starting a new one. A prompt that was already open appears and can be answered. Leaving a run that was attached this way does not cancel it. Ctrl-C on an attached run stops following, reports that the run is still running, and the footer shows `^C leave`. Graph events from `GET /v1/runs/{id}/events` feed the existing activity list and graph projector. A `reset` event clears the projector and activity list before replayed events are applied. The projector is also reset when another run starts. Pending `input.ask` and `permissions.request` prompts use the full request on the `interaction` frame and are answered with `POST /v1/approvals/{request_id}`. A resolved prompt shows the answering channel, such as `via telegram` or `via daemon`. If another channel answers or the prompt expires, the remote prompt closes. If the daemon is killed and restarted, the recovered `run.finished` event ends the run as `Interrupted` and shows `data.error` when the event includes it, such as `interrupted by daemon restart`. A failed run shows `data.error` and stops. If the stream ends and `GET /v1/runs/{id}` says the run is over, the client stops instead of reconnecting. A pruned run returns a not-found error instead of reconnecting. Ctrl-C on a run this session started cancels through `POST /v1/runs/{id}/cancel` and returns to the workspace. The header shows `connected` or `reconnecting` while a run is being followed.

`lazyhand run --remote <url> <workflow_id>` streams events until the run finishes. A resolved approval or input prints the answering channel when one is recorded, for example `approval.resolved approved via telegram`. A `failed`, `cancelled`, or `interrupted` finish prints `data.error` when one is present and exits nonzero. `--output json` prints NDJSON. `--detach` prints the run id and returns. A dropped event stream reconnects with `Last-Event-ID` and continues without replaying events the client already applied. Keep-alives detect a dead connection. If the stream ends and the run record is already finished, the client stops. A pruned run ends with `run <id> was not found`. If the daemon stays unreachable for about two minutes, `run --remote` exits nonzero and prints the run id plus `lazyhand remote logs <id>` so the stream can be resumed. The interactive TUI keeps retrying until Ctrl-C.

`lazyhand remote` is the line-oriented client for health, the workflow catalog, runs, logs, cancel, approvals, and workflow-root admin (`list`, `add`, `remove`, `reload`). `remote workflows` prints an empty list and exits 0 when the daemon catalog is empty. `remote logs` uses the same stream rules, prints the run error when the run failed, and exits nonzero when the run did not finish `succeeded`. The same two-minute outage limit applies to `remote logs`.

`lazyhand workflow diff <name>` prints the same draft review as the TUI: draft dependencies, the permissions diff, and a unified file diff against the promote destination. `lazyhand workflow promote <name>` shows that review before the confirmation prompt. `--no-diff` skips the review for scripts. Promote also promotes `_drafts/` callees named by literal `workflow.run` calls in that draft. It checks and tests every draft in the set, asks once, then moves them. A callee that is already a workspace member is left in place. `lazyhand check` and `lazyhand workflow check` accept a path, workspace member name, `_drafts/<name>`, or draft name.

## Interactive workspace

In the TUI, a workspace is a local directory (including a `lazyhand.toml` project) or a remote daemon. This does not change the `[workspace]` settings in `lazyhand.toml`. Open several together for this session:

```bash
lazyhand tui app=./my-app tools=./tools --connect server=http://100.64.0.10:7420 --token server=lazyhand_token
```

Aliases use letters, digits, `-` and `_`. An existing literal path wins over splitting at the first `=`. Otherwise an unnamed workspace uses the directory name or `host:port`. Repeated defaults get numeric suffixes; explicit aliases must be unique. The Workspaces pane always groups workflows by alias, including when only one workspace is open. Each group header shows a fold marker, a local or remote glyph, the alias, and a compact `local` or `remote` badge. Remote headers also show `connecting`, `offline`, or `reconnecting` when that applies. **←** collapses the current group and **→** expands it; the selected workflow stays visible while its group is collapsed. An empty group shows a hint to create a workflow with `lazyhand new` or **Ctrl-P**. The header identifies the selected workspace even during a run. Local editing and draft actions apply only within the selected local workspace. An offline daemon shows a short reason and retries independently.

Each `--token ALIAS=SECRET` names a secret for one remote workspace. With exactly one daemon, plain `--token SECRET` and the usual token lookup still work. With multiple daemons, there is **no** automatic token lookup: a daemon without its own `--token` is contacted without credentials.

Run `lazyhand` or `lazyhand tui [path]` in a terminal when the `tui` feature is compiled in. `lazyhand tui --connect <url>` opens the same view against a daemon; the sidebar lists that daemon's workflow catalog. Lazyhand walks up to the nearest `lazyhand.toml` and selects the enclosing member or draft. A standalone workflow opens on its own. A folder with no workflow opens with an empty Workspaces pane. On a TTY, `lazyhand run [target]` with no supplied inputs opens the interactive view; if the workflow declares inputs, the form is focused. A positional value, `--input`, pipes, `--output json`, `--events jsonl`, `--step`, `--step-lines`, `--hot`, `--trace console`, `--trace stdout-otel`, and `--no-tui` keep the line-oriented CLI. `lazyhand repl` remains a separate dry-run evaluator and needs the `repl` feature.

- **Ctrl-P** or **?** opens the command palette while browsing, running or replaying. Type to filter the available actions and CLI commands, then press **Enter** to choose. **Esc** closes the current layer. Palette commands reuse the same `check`, `test`, `new`, `providers doctor`, and `workflow diff` / `promote` logic as the CLI. `check` validates the selected local workflow, or every member when none is selected. `test` runs the selected workflow's tests and, when several `*.test.lua` files exist, asks which file to run. `new` asks for a directory and template, writes the project, then shows check and test output. `providers doctor` prints provider diagnostics for the selected local workspace. `review draft` and `promote draft` preview the shared file and permissions diff, listing drafts when the selection is not already a draft. `add workspace` asks for an optional alias plus a local directory or remote daemon URL (`http://100.64.0.10:7420`) and a token secret name. Forms use **Tab** / **Shift-Tab** to change fields, **←/→** to change a choice, and **Enter** to submit. Results open in the same scrollable viewer as draft review. Local-only commands say so on a remote workspace instead of failing silently. An empty folder can still run `new`, `providers doctor`, and `add workspace`.
- **↑/↓** selects a workflow while browsing. **←/→** collapse or expand the current workspace group. **w** opens the workspaces list, including on narrow terminals. **Enter** edits inputs or starts a zero-input run. In a form, **Tab** changes fields; **Enter** on the last field runs. Text fields take shortcut characters literally.
- **Tab** and **Shift-Tab** cycle focus. **z** zooms the focused pane (graph by default); **Esc** restores the split. **[** gives more space to the graph and **]** to activity. The sidebar hides during runs and replay by default; **b** overrides its visibility on wide terminals. Narrow terminals stack the panes.
- Activity shows messages, warnings, failures and a compact result preview. **v** switches to Run details for redacted inputs, diagnostic logs, checks, approvals and full JSON results. **Esc** returns to the summary. **g** switches the graph between steps and detailed nodes with timings and token counts; **Space** folds child graphs.
- Workflow opens as a node canvas when its pane is at least 50 columns wide and 12 rows tall. Smaller panes use a list. **c** switches between canvas and list when both fit. The same graph is available before a run, live and in replay. Edges show possible paths, not a record of every loop iteration.
- Focus the canvas with **Tab** or maximize it with **z** from the browser. **↑/↓** selects a row and **←/→** selects a sibling. **Enter** inspects the selected node's description, source and run metrics. **+** and **-** switch between compact, normal and expanded nodes. Pan with uppercase **H/J/K/L** (left/down/up/right).
- **PgUp/PgDn** pages the focused pane (activity by default). In list mode **←/→** scrolls the graph. **End** resumes automatic following after manual navigation. **Ctrl-C** cancels the run; pressing it again or while idle exits.
- **i** opens the inspector. Use **Tab** or **←/→** to browse Overview, Models, Permissions, Limits and Runs. **h** lists recorded runs for this workflow; **Enter** projects one onto the current source without executing it. On a daemon catalog, **h** lists that workflow's daemon runs and follows the chosen run id. A prompt that was already open appears and can be answered. Leaving a run that was attached this way does not cancel it. Replay starts with the graph focused. **Esc** leaves replay.
- **e** opens source or manifest in `$VISUAL` or `$EDITOR` and reloads on return. **x** selects another workflow and the input to prefill with this workflow's name or path. Review and edit the form before running it.
- **d** reviews a selected draft and its dependencies against their promotion destinations. **a** requests promotion after review, **n** requests deletion of the selected draft only. Both need a separate **y** confirmation. The same review and promote flow is available from the command palette. **r** reloads, **q** quits.

The TUI replaces terminal prompts, not policy. When asked, **y** approves once, **a** approves for this run, **n** denies. When available, **o** or **m** approves for the run and saves a grant to `overrides/` or `manifest.yaml` on completion. Existing grants run silently. Deny and scripted channels still apply.

## Steps and replay

```lua
function workflow.main()
  --- Choose a destination
  --- Ask where to deliver the result.
  --- @group Delivery
  return step("choose_destination", function()
    local reply = input.ask {
      prompt = "Destination?", type = "choice", options = {"local", "archive"},
      default = "local", fallback_default = true, timeout = "30s",
    }
    return { status = reply.status, destination = reply.value }
  end)
end
```

Place contiguous `---` lines immediately above the statement calling `step(id, fn)`. The first plain line labels the step, further lines describe it, and `@group` groups related steps. Without a label `choose_destination` becomes “Choose destination”. Use literal IDs to match live events; dynamic IDs can still have static labels.

`lazyhand graph` defaults to the detailed static graph (`v: 1`). `--view steps` keeps steps and workflow calls, falling back to individual actions when there are no steps. `--expand` adds statically resolvable child graphs. `--from-trace last` reads `.lazyhand/last-trace.jsonl`; a path accepts either `runs/*.jsonl` span records or `--events file:...` event streams. The `lazyhand.graph/1` snapshot shows status, elapsed time, nested activity and usage. After an `agent.run` starts, each tool call appears under that agent as a live subgraph with running, waiting approval, ok, and error states. `--view steps` attaches the same subgraph to the enclosing step when the agent node is hidden. `--format mermaid` also accepts these options.

`input.ask` accepts `text` (default), `confirm`, or `choice` with string `options`. Its status is `answered`, `cancelled`, `timeout`, or `unavailable`. Only an answer has a value. `secret = true` hides text and registers it for redaction. A default is used without an interactive channel only with `fallback_default = true`; cancellation and timeout do not select it. This is not a grantable host action. In Lua tests use `t.mock.input("local")` or queue responses with `t.mock.input({"local", false, {status = "cancelled"}})`.

## Approvals

`lazyhand run` picks an approval channel in this order:

1. `--approve deny|allow|terminal|<script>` wins, including when there is no TTY. A missing or invalid script file is an error.
2. Otherwise `[approvals].channel` in `lazyhand.toml`, when it is set:
   - `terminal` prompts when both stdin and stdout are terminals. With no TTY the run prints one line and denies.
   - `deny` denies every approval.
   - A script path loads that file. A relative path is resolved from the `lazyhand.toml` directory. A missing or invalid script is an error, not a silent deny.
3. Otherwise the workflow manifest's `approvals.channels` are used. A missing or invalid script on a `type: scripted` channel is an error at startup.

```toml
[approvals]
channel = "terminal" # or "deny", or "approvals.yaml"

[approvals.telegram]
enabled = false
bot_token_secret = "TELEGRAM_BOT_TOKEN"
allowed_chat_ids = [123456789]
# api_base_url = "https://api.telegram.org"
# poll_timeout_secs = 25
# request_timeout = "30s"
```

`lazyhand new` writes `channel = "terminal"`. With no `[approvals]` table and no `--approve`, manifest channels apply. Ask rules that do not name a channel use the built-in `terminal` channel, which denies when stdin and stdout are not terminals.

`[approvals.telegram]` is optional and off unless `enabled = true`. It fans the same prompt out to a Telegram bot and to the terminal or TUI. The first approval or input answer wins, and the other prompt is cleared. `bot_token_secret` is a secret name (`TELEGRAM_BOT_TOKEN` by default), resolved through the same secret chain as every other secret: the environment, then 1Password when `[secrets]` enables it, then the OS keychain, then `credentials.toml`. The token itself is never written in `lazyhand.toml` or in the Telegram message.

```toml
[secrets.onepassword]
enabled = true
vault = "Example"
account = "example.1password.com"

[secrets.onepassword.refs]
TELEGRAM_BOT_TOKEN = "op://Example/Telegram/credential"

[approvals.telegram]
enabled = true
bot_token_secret = "TELEGRAM_BOT_TOKEN"
allowed_chat_ids = [123456789]
```

`allowed_chat_ids` is required when Telegram is enabled; callbacks and replies from any other chat are rejected. The bot long-polls `getUpdates`, so it does not listen on an inbound port. `api_base_url` overrides the Bot API base URL. `poll_timeout_secs` is the long-poll timeout (0 through 50). `request_timeout` is the HTTP timeout for each Bot API call.

Telegram is attached only for a terminal channel, including the built-in terminal channel used when `[approvals].channel` is unset. `--approve`, `channel = "deny"`, and a script channel stay on that one channel. With no terminal attached, the terminal leg reports unavailable and Telegram can still answer. Inside `lazyhand tui`, replacing the terminal prompt keeps the Telegram leg. Messages are the redacted prompt the runtime already shows locally. Approve once, approve for this run, and deny are inline buttons. `input.ask` text waits for a reply in an allowed chat; confirm and choice use buttons. A late or unknown button is answered `Expired`. A button that already settled is answered `Already resolved`.

The runtime owns each prompt's deadline and decides the outcome once: an answer received before the deadline is the result, otherwise the prompt expires or is cancelled. Slow message edits cannot turn that accepted answer into a timeout. Every channel that showed the prompt is then told how it ended: answered, including by another channel, expired, or cancelled. A resolved approval or input records `source` as the answering channel id, such as `telegram`, `terminal`, or `tui`. The TUI shows `Approval · approved via telegram`. A winning Telegram prompt is edited to `Resolved: approved`. A losing Telegram prompt is edited to `Resolved: approved via terminal`. Expiry, cancellation, policy rules, saved grants, and `--approve` do not name an answering channel. Telegram edits that message and removes the buttons. Cleanup after an answer, expiry, or cancellation uses one two-second budget. Ctrl-C cancels the run and exits 1. `SIGTERM` and `SIGHUP` do the same cleanup, then exit 143 and 129. A second stop signal exits immediately.

A manifest channel loads a script relative to the workflow directory:

```yaml
approvals:
  default_channel: sim
  channels:
    sim:
      type: scripted
      script: approvals.yaml
  rules:
    - action: shell.run
      channel: sim
```

`script` is required when `type` is `scripted`, and it is rejected on any other type. `--approve` still overrides the manifest channel. The script file is the same format used by `--approve <script>`:

```yaml
default: denied
rules:
  - action: shell.run
    target_glob: echo
    outcome: approved
  - action: fs.write
    target_glob: "*allowed*"
    outcome: approved
```

`action` is a capability name (`shell.run`, `fs.read`, `fs.write`, …) or `*`. `target_glob` is optional. It is matched against the program name (and program path) for `shell.run`, the file name and full path for `fs.read` and `fs.write`, and also the full target summary. A glob of `echo` matches a shell run whose summary is `/usr/bin/echo ["hi"] (cwd=/tmp/work)` without having to include the `(cwd=…)` suffix. The first matching rule wins. `default` applies when nothing matches (`approved`, `denied`, `timeout`, or `unavailable`). Decisions are recorded on a `lazyhand.approval` span with `approval.outcome` and `target`. JSON (`.json`) is accepted as well as YAML.

## Positional value

```bash
lazyhand run
lazyhand run <target>
lazyhand run "<value>"
lazyhand run <target> "<value>"
```

- No positional uses the workflow in the current directory (or a parent workflow, stopping at the workspace root).
- The first positional is a workflow when that path exists or it is a workspace member name. `lazyhand run demo` runs the member `demo`.
- Otherwise one positional is the value of the only input on the workflow in the current directory. The directory must be a workflow, and that workflow must declare exactly one input, under any name. `lazyhand run "check git status"` fills that input.
- If the current directory is not a workflow, or the workflow declares no inputs or more than one, the command fails, names the declared inputs, and tells you to use `--input name=value`.
- `lazyhand run <target> <value>` requires that target workflow to declare exactly one input.
- A positional value together with `--input` for that same input is an error.

## Run errors

A Lua error or an uncaught capability error finishes the run with status `error`. `lazyhand run` prints that error, exits non-zero, and still writes `.lazyhand/last-trace.jsonl` in the current directory. When a workspace `lazyhand.toml` is found, it also writes `runs/<run_id>.jsonl` under that workspace root.

Inside a workflow, `pcall` around `fs`, `shell`, `http`, `judge`, `agent.run`, `workflow.run`, and `mcp.call` receives a table:

```lua
{
  kind = "denied", -- capability_error, child_failed, timeout, limit, or mcp.drift
  message = "permission denied for fs.read (...): ...",
  target = "/abs/path/secret.txt", -- when known
  span_id = "span id", -- when known
  run_id = "run id", -- when known
  detail = {}, -- child_failed: structured cause, when the child raised mcp.drift
}
```

`tostring` on that table is `message`.

`lazyhand run --output json` prints only the outputs object to stdout. `lazyhand trace --summary` prints that same summary line for `last`, a trace file, or a run id: elapsed time, model turns (judge calls plus agent turns) against tool and code steps, total tokens, and cost when the provider reported it.

`json.null`, `json.validate`, `introspect.policy()`, and `agent.run` `allow` are documented in `assets/lua/lazyhand.d.lua` and `lazyhand spec`. `max_chars` is a manifest and prompt input field in `assets/schema/manifest.schema.json` and `lazyhand spec`.

## Draft validation and sectioned spec

- `drafts.check(name)` (grant `drafts.check`) runs manifest, prompt, Lua syntax, entrypoint load (`workflow.main`), and static checks on `_drafts/<name>/`, returning `{ ok, loadable, errors, warnings }`.
- `drafts.test(name)` (grant `drafts.test`) runs `_drafts/<name>/tests/*.test.lua` in a sandbox with no host secrets, returning `{ ok, passed, failed, error?, cases }`.

### Tests

`local t = require("lazyhand.test")` (`assets/lua/lazyhand/test.lua`) is the workflow test helper. The test API is in `lazyhand spec`.

### Default project acceptance loop

The default `lazyhand new` project derives a contract and examples from the task, then drafts. It checks each draft and runs its sandboxed tests whenever the draft loads. A separate acceptance review reads the successful writes and traces the examples through the code, prompts, and tests. That review is a source review, not a live run of unpromoted code. A negative verdict goes back to repair, which reruns validation and review. Exercise independent fixtures before promotion.

## Model budgets and usage

`lazyhand providers doctor` checks configured providers. For `openai_compat` it calls `GET /models` with the resolved bearer token. HTTP 404 and 405 fall back to a HEAD of the base URL. HTTP 401 and 403 are authentication failures. When an Ollama model is not pulled, the doctor prints `ollama pull <model>`. For `grok_cli` it checks that the configured binary is present.

For an OpenAI-compatible endpoint that supports it, add `reasoning_effort = "low"` under the provider's table in `lazyhand.toml`. The adapter forwards this string on judge and agent requests. Supported values depend on the model; omit it to leave the provider default unchanged.

`usage.cost` is the provider-reported amount, in the provider's units, not a price estimate. It is absent when a reply omits cost. Look in the agent's `usage` object or the judge span's `usage.cost` attribute.

