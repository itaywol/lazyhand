# Reference

## Build and test

Install prebuilt binaries from [README.md](../README.md#install).

Prerequisites for a source build: Rust `>= 1.91` (see `rust-version` in `Cargo.toml`) and a C compiler (`cc` / `gcc` / `clang`) for the vendored Lua.

```bash
cargo test --workspace
```

Code coverage (requires `cargo-llvm-cov` and `llvm-tools-preview`):

```bash
cargo cov
```

Build the CLI from source:

```bash
cargo install --path crates/lazyhand-cli
```

## Usage

```bash
# Configure this machine: provider, model, API key, and a live check
lazyhand init
lazyhand init --show
lazyhand init --non-interactive --provider openai --key-stdin

# Scaffold a project. Reads [defaults].provider from the user config.
lazyhand new my-workflows
lazyhand new my-workflows --template bare
lazyhand new . --provider ollama --no-lsp

# Shell completions and editor setup
lazyhand completions zsh
lazyhand completions --install
lazyhand setup status
lazyhand setup editors
lazyhand setup lsp

# List workspace harness members (name + relative path)
lazyhand harness list

# Target any harness by path, workspace member name, or omit when inside a harness directory
lazyhand check [target]
lazyhand test [target]
lazyhand run [target] [value]
lazyhand run [target] --input key=value
lazyhand graph [target]
lazyhand repl [target]
lazyhand init-lsp [target]

# Inspect the most recent recorded trace, or one summary line
lazyhand trace last
lazyhand trace last --summary
lazyhand trace <run-id> --summary

# Check configured model providers
lazyhand providers doctor
```

## Machine setup

`lazyhand init` writes the user config at `$LAZYHAND_CONFIG_DIR/lazyhand.toml`, or `dirs::config_dir()/lazyhand/lazyhand.toml` when that variable is unset. It stores `[providers.<alias>]` and `[defaults] provider`. API presets (`openai`, `openrouter`, `openai-compat`) use the `openai_compat` adapter. Ollama does not need a key.

Secrets are resolved from the environment, then the OS keychain, then `credentials.toml` in that same directory. The file is owner-only (`0600` on Unix). `init` tries the keychain first and falls back to the file when no secret service is running. `LAZYHAND_DISABLE_KEYCHAIN=1` skips the keychain. `init --show` prints which backend holds each key and never prints secret values. Pass a key with `--key-stdin` or an environment variable. Arguments are rejected.

`init` copies `manifest.schema.json`, `lazyhand.toml.schema.json`, and `lazyhand.d.lua` next to the user config. Before it exits it runs the same authenticated check as `lazyhand providers doctor`. On a TTY, after that check, it prints what it detected and asks two questions that default to no: install shell completions for the current shell, and set up detected editors. `--non-interactive`, `--key-stdin`, and a non-TTY run skip those questions. A failure in that optional step does not change the exit code.

`lazyhand new` writes a project. On a TTY it asks for the `starter` or `bare` template; otherwise it uses `starter`. `--provider` selects the alias written to `providers.default` and `providers.allow`. Without that flag, new reads `[defaults].provider` and falls back to `ollama`. When that alias is already in the user config, the project `lazyhand.toml` omits a duplicate `[providers.<alias>]` block. Generated `manifest.yaml` files start with `# yaml-language-server: $schema=./manifest.schema.json`. Generated `lazyhand.toml` files start with `#:schema ./lazyhand.toml.schema.json` when the project schema is written, or with the user-config schema path when `--no-lsp` skips it. `new` then runs offline `check` and `test`. It writes `[approvals] channel = "terminal"`. On a TTY it then asks whether to add `.vscode` workspace settings and extension recommendations. That question defaults to no and is skipped with `--non-interactive` or without a TTY.

## Shell completions and editor setup

`lazyhand completions [shell]` prints a completion script for `bash`, `zsh`, `fish`, or `powershell`. With no shell, it uses `$SHELL`. If that is missing or not one of those four, it exits with an error that names them.

`lazyhand completions <shell> --install` writes a per-user file and a receipt under the lazyhand config directory (`$LAZYHAND_CONFIG_DIR`, or `dirs::config_dir()/lazyhand`):

| Shell | File |
| --- | --- |
| bash | `~/.local/share/bash-completion/completions/lazyhand` |
| zsh | `~/.zsh/completions/_lazyhand` |
| fish | `~/.config/fish/completions/lazyhand.fish` |
| powershell | `lazyhand.ps1` in the lazyhand config directory, plus a marked block in `$PROFILE` |

`--dir` chooses the completion file's directory. `--dry-run` prints the actions. `--force` overwrites a file that does not match the receipt. For zsh, if the install directory is not already on `fpath`, the command prints the `.zshrc` lines and does not edit `.zshrc`.

`lazyhand completions <shell> --uninstall` removes only receipt-tracked files and the PowerShell block. A completion file whose bytes no longer match the receipt is left in place unless `--force` is set.

`lazyhand setup` on a TTY opens a menu for completions, editors, and a status report. Without a TTY, or with `--non-interactive`, it prints `lazyhand setup status`.

`lazyhand setup status` is read-only. It reports the detected shell, completion receipts, VS Code, Cursor, Windsurf, Zed, Neovim, Helix, `lua-language-server`, and whether the user schema files exist.

`lazyhand setup editors` installs `sumneko.lua`, `redhat.vscode-yaml`, and `tamasfe.even-better-toml` for detected VS Code, Cursor, and Windsurf CLIs, skipping extensions that are already installed. Each CLI call has a timeout. It merges user `settings.json` (JSONC comments and trailing commas are kept) and writes a timestamped backup before the first change. The receipt records the managed keys so `--uninstall` removes only those entries. The managed settings are:

- `yaml.schemas` points `manifest.yaml` at `manifest.schema.json` in the lazyhand config directory
- `evenBetterToml.schema.associations` points `lazyhand.toml` at `lazyhand.toml.schema.json` there
- `Lua.workspace.library` includes that directory so `lazyhand.d.lua` is visible

`--workspace` writes `.vscode/settings.json` and `.vscode/extensions.json` for the current project. An existing file is left unchanged unless `--force` replaces it. `--print` prints Neovim, Zed, Helix, and `lua-language-server` snippets and does not change those tools. `--dry-run` prints the actions. `--non-interactive` applies the detected editor setup without asking.

`lazyhand setup lsp [dir]` is `lazyhand init-lsp`. Both write `lazyhand.d.lua`, `.luarc.json`, `manifest.schema.json`, and `lazyhand.toml.schema.json`.

## Workspaces

`lazyhand.toml` declares workspace harness members under `[workspace]` (paths or single-segment `*` globs, relative to `lazyhand.toml`):

```toml
[workspace]
harnesses = [".", "harnesses/*"] # or flat: [".", "scraper", "triage"] / ["*"]
promote_to = "harnesses"         # destination for `lazyhand harness promote <name>`
```

When `[workspace].harnesses` is omitted, workspaces default to `harnesses/*`. Promoting a draft outside the configured globs appends its path to `[workspace].harnesses`.

`lazyhand harness promote <name>` also promotes `_drafts/` callees named by literal `harness.run` calls in that draft. It checks and tests every draft in the set, asks once, then moves them. A callee that is already a workspace member is left in place.

## Approvals

`lazyhand run` picks an approval channel in this order:

1. `--approve deny|allow|terminal|<script>` wins, including when there is no TTY. A missing or invalid script file is an error.
2. Otherwise `[approvals].channel` in `lazyhand.toml`, when it is set:
   - `terminal` prompts when both stdin and stdout are terminals. With no TTY the run prints one line and denies.
   - `deny` denies every approval.
   - A script path loads that file. A relative path is resolved from the `lazyhand.toml` directory. A missing or invalid script is an error, not a silent deny.
3. Otherwise the harness manifest's `approvals.channels` are used. A missing or invalid script on a `type: scripted` channel is an error at startup.

```toml
[approvals]
channel = "terminal" # or "deny", or "approvals.yaml"
```

`lazyhand new` writes `channel = "terminal"`. With no `[approvals]` table and no `--approve`, manifest channels apply. Ask rules that do not name a channel use the built-in `terminal` channel, which denies when stdin and stdout are not terminals.

A manifest channel loads a script relative to the harness directory:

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

- No positional uses the harness in the current directory (or a parent harness, stopping at the workspace root).
- The first positional is a harness when that path exists or it is a workspace member name. `lazyhand run demo` runs the member `demo`.
- Otherwise one positional is the value of the only input on the harness in the current directory. The directory must be a harness, and that harness must declare exactly one input, under any name. `lazyhand run "check git status"` fills that input.
- If the current directory is not a harness, or the harness declares no inputs or more than one, the command fails, names the declared inputs, and tells you to use `--input name=value`.
- `lazyhand run <target> <value>` requires that target harness to declare exactly one input.
- A positional value together with `--input` for that same input is an error.

## Run errors

A Lua error or an uncaught capability error finishes the run with status `error`. `lazyhand run` prints that error, exits non-zero, and still writes `runs/<run_id>.jsonl` and `.lazyhand/last-trace.jsonl`.

Inside a harness, `pcall` around `fs`, `shell`, `http`, `judge`, `agent.run`, `harness.run`, and `mcp.call` receives a table:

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

`tostring` on that table is `message`. A direct `mcp.call` that detects breaking schema drift raises `kind = "mcp.drift"` with `server`, `tool`, `change`, `reason`, `locked_sha256`, and `live_sha256` on the same table. A child that fails while running raises `kind = "child_failed"` with that child's `run_id`; when the cause is drift, `detail` is that drift object. The parent trace still contains the child run span with status `error`. Denials before the child starts, such as `_drafts/` or `max_depth`, still return a result table.

`agent.run` raises `kind = "limit"` when the agent stops on `max_steps` or `max_tokens` without a result. This includes a model turn cut off at the per-turn output cap. The fault also carries `stop_reason`, `steps`, `usage`, `artifact`, `token_budget`, and `span_id` from that call, already redacted. The message names the limit and its value, and an uncaught raise ends the run with status `error` and a non-zero exit. `invalid_output`, `timeout` and `cancelled` stops still return `stop_reason` on the result table. `invalid_output` also includes `validation_error`, the redacted schema error from the last invalid reply. `finished`, `timeout`, and `cancelled` omit it.

`agent.run` `allow` entries are capability names or grant objects (`{ action, when }`). A grant is intersected with the parent grants and ask rules and cannot add an action or a wider `when`. Dispatch and elevation during that call stay inside the intersection: an ask rule cannot approve a path the narrowed `when` excludes. `limits.folders`, `limits.hosts`, and a parent sandbox still apply. A name with no `when` keeps the parent policy for that tool.

`introspect.policy()` (grant `introspect` or `introspect.policy`) returns the effective grants, approval channel and rules, limits, `providers.default` / `providers.allow`, and the mcp allowlist. It does not return secret values. The call is traced like the other introspect methods.

`json.null` is the JSON null sentinel. `json.decode("null")` returns it, `json.encode` emits `null`, and `json.is_null` is true for `nil` and `json.null`. Encoding a Lua `nil` is unchanged.

`json.validate(value, schema)` returns `true` when `value` matches the schema, or `false, errors` with one string per schema error and the instance path when there is one. It raises only when `schema` itself is not a valid JSON Schema. `value` uses the same conversion as `json.encode`, so `json.null` and `json.array` behave the same. The function is pure: no grant, span, or limit. It is available in harnesses, tests, and draft tests.

Manifest `max_chars` on a string input or output fails the run with `input `<name>` exceeds max_chars (N > M)` or `output `<name>` exceeds max_chars (N > M)`. Prompt-template inputs keep their own `max_chars` check at render time.

`lazyhand run --output json` prints only the outputs object to stdout. The default text summary adds one footer line: elapsed time, model turns (judge calls plus agent turns) against tool and code steps, total tokens, and cost only when the provider reported it. `lazyhand trace --summary` prints that same line for `last`, a trace file, or a run id. A provider failure on a text run also prints a one-line hint for `lazyhand init` or `lazyhand providers doctor`.

`judge` and `agent.run` require `providers.default` in the manifest and a matching `[providers.<alias>]` block in `lazyhand.toml`. A missing alias fails with the file to edit. Configuring `[providers.ollama]` still selects the Ollama adapter; an unconfigured workspace does not.

## Draft validation and sectioned spec

- `drafts.check(name)` (grant `drafts.check`) runs manifest, prompt, Lua syntax, entrypoint load (`harness.main`), and static checks on `_drafts/<name>/`, returning `{ ok, loadable, errors, warnings }`.
- `drafts.test(name)` (grant `drafts.test`) runs `_drafts/<name>/tests/*.test.lua` in sandboxed `RunMode::Test` with `json` (`json.encode`, `json.decode`, `json.array`, `json.validate`) available and no host secrets, returning `{ ok, passed, failed, error?, cases }`. Drafts with no test files or zero test cases fail validation. `t.mock.judge` requires boolean `true`/`false` values for `noul` questions; use `json.array()` for empty JSON arrays `[]`.

### Tests

`local t = require("lazyhand.test")` provides `t.test`, `t.run`, `t.expect`, `t.spans`, `t.calls`, `t.trace`, `t.checks`, `t.history`, and `t.mock`.

`t.run(inputs?)` runs `harness.main` in test mode and fills `t.calls`, `t.trace`, `t.checks`, and `t.history`. If the harness errors, those fields are still filled from the run and `t.run` raises that error.

`t.expect(fn):fails_with(substr?)` calls `fn`. It fails when `fn` is not a function, when the call succeeds, or when `substr` is given and `tostring(err)` does not contain it. The error object is returned.

`t.spans(name)` returns spans from the last `t.run` with that `name`, in trace order.

`t.calls.agent` and `t.calls.harness` count `agent.run` and `harness.run`. `t.history` is `{ capability, target?, args?, inputs?, prompt? }` in call order for `judge`, `agent`, `shell`, `http`, `mcp.call`, `harness.run`, `fs.read`, and `fs.write`. Entries are recorded after permission checks and passed through the trace redactor.

Unmocked `shell.run` fails with `no shell mock for ...` and unmocked `http.request` fails with `no http mock for METHOD url`, after the call is counted. `t.mock.allow_real("shell"|"http", enabled?)` opts that capability out for the current test (`enabled` defaults to true). The default is strict, and the opt-out resets between tests.

`t.mock.judge(prompt, answers)` stays sticky when `answers` is a map of question answers. When `answers` is a list of maps, each `judge` call consumes the next entry and the last one repeats. If the prompt exists, a question key it does not declare is an error.

`t.mock.agent(prompt, script)` errors when `prompt` does not exist. A turn may set `finish = "stop"` or `"length"` (`"length"` takes the real `max_tokens` limit fault) and `error = "message"` (that turn fails as a provider error).
- `introspect.spec()` returns the capability index, compact manifest schema, workspace layout and test API. `introspect.spec("prompt")` includes complete judge and agent files. Only `capability` (name required) and `manifest` (name optional) accept an item name. Use `introspect.spec("manifest", "grants")` for grant actions. `agent.run` is not a grant: grant the tools it uses and narrow them with `allow`. The `full` section is unavailable to agent tools.

### Starter acceptance loop

1. Before drafting, a tool-free `criteria` call derives the contract and two examples (typical and edge case) from the original task. The same criteria go to every evolve, repair and review call. One-off exploration without drift skips drafting when `repeatable` is false.
2. The starter checks each draft and runs its sandboxed tests whenever it loads, even if static checks failed. See the `pick` example in `introspect.spec("prompt")` and its matching tests in `introspect.spec("test")` for the file shape, typed arrays, and empty results. Membership checks and rejected model choices stay in the starter evolve prompt.
3. Only when all checks and tests pass does a separate tool-free `acceptance` call review the latest successful writes across all slugs. It traces both examples through the code, prompts and tests. The `draft.acceptance` check records three boolean verdicts and supporting evidence. **This is a source review, not a live run of unpromoted code.** Exercise independent fixtures before promotion. The review fails closed on missing writes, more than 32 KiB of JSON-encoded files, or an invalid reviewer result. Each assessment allows two turns and 16,384 total tokens.
4. Any negative verdict goes back as `repair.failures[].acceptance`. Repairs receive up to 12 KiB of complete files from failing drafts (all slugs for a joint review) and can read missing files with existing permissions. After a repair the starter reruns validation and review. All failures share two repairs, plus one more if earlier load failures prevented a test repair. `evolve.failed` reports unresolved failures. Compare `acceptance_repair_rounds` and `test_repair_rounds` with total `repair_rounds` in the trace.

If an evolve or repair call hits a step or token limit or returns `invalid_output` **after writing files**, the starter logs `evolve.interrupted` and revalidates those drafts within the same repair budget. It uses only successful writes from that call, never a directory scan. An interruption without new writes fails immediately. A single validated draft can supply a missing parent; multiple drafts need an explicit entry point.

## Model budgets and usage

`lazyhand new` with an OpenAI-compatible provider (`openai`, `openrouter`, or `openai-compat`) sets `max_agent_steps: 16`, `max_agent_tokens: 131072`, `max_context_tokens: 65536`, and `max_output_tokens: 16384`. The last limit applies to one completion, including reasoning. The starter uses narrower step and token budgets for evolve and repair, and reads `providers.default` from `introspect.policy()` when it drafts. `ollama` limits stay sized for local models. `providers doctor` calls `GET /models` with the resolved bearer token for `openai_compat` providers. HTTP 404 and 405 fall back to a HEAD of the base URL. HTTP 401 and 403 are reported as authentication failures. When an Ollama model is not pulled, the doctor prints `ollama pull <model>`.

For an OpenAI-compatible endpoint that supports it, add `reasoning_effort = "low"` under the provider's table in `lazyhand.toml`. The adapter forwards this string on both judge and agent requests. Supported values depend on the model; omit it to leave the provider default unchanged.

`lazyhand.agent` spans record `turns_used` (model replies) separately from `steps` (tool calls; one turn may issue several or none). They also record `prompt.system_chars`, `prompt.user_chars`, `prompt.chars`, `prompt.estimated_tokens`, `prompt.fuller`, and a bounded, redacted `truncated_turn` excerpt for a length stop. Inspect `usage.reasoning_tokens` when present; it is included in output tokens, not an additional charge.

Before each turn, the runtime reserves estimated input for the compacted messages and tool definitions. It caps the completion at the lesser of `max_output_tokens` and the remaining `max_tokens` after that reservation. If no output can fit, it stops before dispatch.

The `token_budget` object on `lazyhand.agent` and `agent.end` reports `remaining` before the latest attempt, `estimated_input`, `completion_cap` (zero if blocked), and cumulative provider-reported `overrun`. If usage is missing, `estimated_unreported` counts estimates against future turns without adding them to `usage`. Estimates are not exact tokenizer counts or a billing cap. A completed valid result is retained even if reported usage exceeds the estimate; no further turn is dispatched after exhaustion.

`usage.cost` is the provider-reported amount, in the provider's units, not a price estimate. It is absent when a reply omits cost. Look in the agent's `usage` object or the judge span's `usage.cost` attribute. The `agent.end` and `judge.finished` events include the corresponding `usage` object.
