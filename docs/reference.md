# Reference

## Usage

The `lazyhand(1)` man page is in [`docs/man/lazyhand.1`](man/lazyhand.1). The Lua harness API is in [`docs/man/lazyhand-lua.7`](man/lazyhand-lua.7).

```bash
# Configure this machine: provider, model, API key, and a live check
lazyhand init
lazyhand init --show
lazyhand init --non-interactive --provider openai --key-stdin

# Scaffold a project. Reads [defaults].provider from the user config.
lazyhand new my-workflows
lazyhand new my-workflows --template agent
lazyhand new my-workflows --template judge
lazyhand new my-workflows --template router
lazyhand new my-workflows --template pipeline
lazyhand new my-workflows --template approval-gate
lazyhand new my-workflows --template map-reduce
lazyhand new my-workflows --template diff-watch
lazyhand new my-workflows --template critic-loop
lazyhand new my-workflows --template plan-execute-verify
lazyhand new my-workflows --template best-of-n
lazyhand new my-workflows --template council
lazyhand new my-workflows --template guardrail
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
lazyhand tui [path]

# Target any harness by path, workspace member name, or omit when inside a harness directory
lazyhand check [target]
lazyhand test [target]
lazyhand run [target] [value]
lazyhand run [target] --input key=value
lazyhand run [target] --no-tui
lazyhand graph [target]
lazyhand graph [target] --view steps --expand --from-trace last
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

`lazyhand new` writes a project. On a TTY it asks for a template; otherwise it uses `self-evolving-workflow`. `lazyhand new --help` lists every `--template` value. `self-evolving-workflow` routes, explores, and drafts reusable harnesses. `agent` runs one `agent.run` with an explicit `fs.read` grant. `judge` grades a candidate against criteria and returns a verdict, score, and rationale. `router` classifies with a judge and dispatches in Lua. `pipeline` extracts structured JSON, validates it in Lua, and writes the accepted record. `approval-gate` drafts a write and uses native approvals before `fs.write`. `map-reduce` summarizes each file, then synthesizes one report. `diff-watch` diffs state in Lua and calls a model only when something changed. `critic-loop` drafts, critiques, and retries. `plan-execute-verify` plans, executes, and verifies. `best-of-n` compares candidate answers and picks a winner. `council` gathers three views and synthesizes one verdict. `guardrail` proposes an answer and checks it against policy. `bare` writes a minimal harness. `--provider` selects the alias written to `providers.default` and `providers.allow`. Without that flag, new reads `[defaults].provider` and falls back to `ollama`. When that alias is already in the user config, the project `lazyhand.toml` omits a duplicate `[providers.<alias>]` block. Generated `manifest.yaml` files start with `# yaml-language-server: $schema=./manifest.schema.json`. Generated `lazyhand.toml` files start with `#:schema ./lazyhand.toml.schema.json` when the project schema is written, or with the user-config schema path when `--no-lsp` skips it. `new` then runs offline `check` and `test`. It writes `[approvals] channel = "terminal"`. On a TTY it then asks whether to add `.vscode` workspace settings and extension recommendations. That question defaults to no and is skipped with `--non-interactive` or without a TTY.

On a terminal, bare `lazyhand` opens the workspace TUI. When the current directory has no `lazyhand.toml` workspace and is not a harness, it prints the next steps (`lazyhand init`, `lazyhand new <name>` with `--template` options, or opening an existing workspace or harness path) and exits successfully. `lazyhand tui` in that same directory prints those steps and exits non-zero. Scripted commands such as `check`, `test`, and `run` still fail when no harness is found.

## Shell completions and editor setup

`lazyhand completions` prints or installs a completion script for bash, zsh, fish, or powershell. `lazyhand setup` installs editor support or reports what is already set up. Flags are in `lazyhand completions --help` and `lazyhand setup --help`.

| Shell | File |
| --- | --- |
| bash | `~/.local/share/bash-completion/completions/lazyhand` |
| zsh | `~/.zsh/completions/_lazyhand` |
| fish | `~/.config/fish/completions/lazyhand.fish` |
| powershell | `lazyhand.ps1` in the lazyhand config directory, plus a marked block in `$PROFILE` |

## Workspaces

`lazyhand.toml` declares workspace harness members under `[workspace]` (paths or single-segment `*` globs, relative to `lazyhand.toml`):

```toml
[workspace]
harnesses = [".", "harnesses/*"] # or flat: [".", "scraper", "triage"] / ["*"]
promote_to = "harnesses"         # destination for `lazyhand harness promote <name>`
```

When `[workspace].harnesses` is omitted, workspaces default to `harnesses/*`. Promoting a draft outside the configured globs appends its path to `[workspace].harnesses`.

`lazyhand harness promote <name>` also promotes `_drafts/` callees named by literal `harness.run` calls in that draft. It checks and tests every draft in the set, asks once, then moves them. A callee that is already a workspace member is left in place.

## Interactive workspace

Run `lazyhand` or `lazyhand tui [path]` in a terminal. Lazyhand walks up to the nearest `lazyhand.toml` and selects the enclosing member or draft. A standalone harness opens on its own. `lazyhand run [target]` opens the input form on a TTY; `--tui` requests that view explicitly. Use `--no-tui` for a direct run. A supplied input, pipes, `--output json`, `--events jsonl`, stepping, hot reload, and console trace output keep the line-oriented CLI. `lazyhand repl` remains a separate dry-run evaluator.

- **Ctrl-P** or **?** opens the command palette while browsing, running or replaying. Type to filter the available actions, then press **Enter** to choose. **Esc** closes the current layer.
- **↑/↓** selects a harness while browsing. **w** opens the workspace list, including on narrow terminals. **Enter** edits inputs or starts a zero-input run. In a form, **Tab** changes fields; **Enter** on the last field runs. Text fields take shortcut characters literally.
- **Tab** and **Shift-Tab** cycle focus. **z** zooms the focused pane (workflow by default); **Esc** restores the split. **[** gives more space to the workflow and **]** to activity. The sidebar hides during runs and replay by default; **b** overrides its visibility on wide terminals. Narrow terminals stack the panes.
- Activity shows messages, warnings, failures and a compact result preview. **v** switches to Run details for redacted inputs, diagnostic logs, checks, approvals and full JSON results. **Esc** returns to the summary. **g** switches the graph between steps and detailed nodes with timings and token counts; **Space** folds child graphs.
- Workflow opens as a node canvas when its pane is at least 50 columns wide and 12 rows tall. Smaller panes use a list. **c** switches between canvas and list when both fit. The same graph is available before a run, live and in replay. Edges show possible paths, not a record of every loop iteration.
- Focus the canvas with **Tab** or maximize it with **z** from the browser. **↑/↓** selects a row and **←/→** selects a sibling. **Enter** inspects the selected node's description, source and run metrics. **+** and **-** switch between compact, normal and expanded nodes. Pan with uppercase **H/J/K/L** (left/down/up/right).
- **PgUp/PgDn** pages the focused pane (activity by default). In list mode **←/→** scrolls the graph. **End** resumes automatic following after manual navigation. **Ctrl-C** cancels the run; pressing it again or while idle exits.
- **i** opens the inspector. Use **Tab** or **←/→** to browse Overview, Models, Permissions, Limits and Runs. **h** lists recorded runs for this harness; **Enter** projects one onto the current source without executing it. Replay starts with the graph focused. **Esc** leaves replay.
- **e** opens source or manifest in `$VISUAL` or `$EDITOR` and reloads on return. **x** selects another harness and the input to prefill with this harness's name or path. Review and edit the form before running it.
- **d** reviews a selected draft and its dependencies against their promotion destinations. **a** requests promotion after review, **n** requests deletion of the selected draft only. Both need a separate **y** confirmation. **r** reloads, **q** quits.

The TUI replaces terminal prompts, not policy. When asked, **y** approves once, **a** approves for this run, **n** denies. When available, **o** or **m** approves for the run and saves a grant to `overrides/` or `manifest.yaml` on completion. Existing grants run silently. Deny and scripted channels still apply.

## Steps and replay

```lua
function harness.main()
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

`lazyhand graph` defaults to the detailed static graph (`v: 1`). `--view steps` keeps steps and harness calls, falling back to individual actions when there are no steps. `--expand` adds statically resolvable child graphs. `--from-trace last` reads `.lazyhand/last-trace.jsonl`; a path accepts either `runs/*.jsonl` span records or `--events file:...` event streams. The `lazyhand.graph/1` snapshot shows status, elapsed time, nested activity and usage. `--format mermaid` also accepts these options.

`input.ask` accepts `text` (default), `confirm`, or `choice` with string `options`. Its status is `answered`, `cancelled`, `timeout`, or `unavailable`. Only an answer has a value. `secret = true` hides text and registers it for redaction. A default is used without an interactive channel only with `fallback_default = true`; cancellation and timeout do not select it. This is not a grantable host action. In Lua tests use `t.mock.input("local")` or queue responses with `t.mock.input({"local", false, {status = "cancelled"}})`.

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

`tostring` on that table is `message`.

`lazyhand run --output json` prints only the outputs object to stdout. `lazyhand trace --summary` prints that same summary line for `last`, a trace file, or a run id: elapsed time, model turns (judge calls plus agent turns) against tool and code steps, total tokens, and cost when the provider reported it.

`json.null`, `json.validate`, `introspect.policy()`, `agent.run` `allow`, and `max_chars` are documented in `lua/lazyhand.d.lua` and `lazyhand spec`.

## Draft validation and sectioned spec

- `drafts.check(name)` (grant `drafts.check`) runs manifest, prompt, Lua syntax, entrypoint load (`harness.main`), and static checks on `_drafts/<name>/`, returning `{ ok, loadable, errors, warnings }`.
- `drafts.test(name)` (grant `drafts.test`) runs `_drafts/<name>/tests/*.test.lua` in a sandbox with no host secrets, returning `{ ok, passed, failed, error?, cases }`.

### Tests

`local t = require("lazyhand.test")` (`lua/lazyhand/test.lua`) is the harness test helper. The test API is in `lazyhand spec`.

### Self-evolving workflow acceptance loop

The self-evolving-workflow template derives a contract and examples from the task, then drafts. It checks each draft and runs its sandboxed tests whenever the draft loads. A separate acceptance review reads the successful writes and traces the examples through the code, prompts, and tests. That review is a source review, not a live run of unpromoted code. A negative verdict goes back to repair, which reruns validation and review. Exercise independent fixtures before promotion.

## Model budgets and usage

`lazyhand providers doctor` checks configured providers. For `openai_compat` it calls `GET /models` with the resolved bearer token. HTTP 404 and 405 fall back to a HEAD of the base URL. HTTP 401 and 403 are authentication failures. When an Ollama model is not pulled, the doctor prints `ollama pull <model>`.

For an OpenAI-compatible endpoint that supports it, add `reasoning_effort = "low"` under the provider's table in `lazyhand.toml`. The adapter forwards this string on judge and agent requests. Supported values depend on the model; omit it to leave the provider default unchanged.

`usage.cost` is the provider-reported amount, in the provider's units, not a price estimate. It is absent when a reply omits cost. Look in the agent's `usage` object or the judge span's `usage.cost` attribute.

