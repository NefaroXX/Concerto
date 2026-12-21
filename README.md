# Concerto

Concerto is a local-first coding agent written in Rust. Run it from the
terminal, the desktop app or a script. Choose a model, give it a project,
and inspect its tool calls, changes and verification results. A shared policy
engine governs model-initiated file, shell and Git operations. Sessions and
project memory live on your machine.

Version 0.1.0, source builds only, nothing published yet — this README
describes what is actually implemented. For what is still open, see
[Honest boundaries](#honest-boundaries) and the 24-row
[deferred register](docs/DEFERRED.md).

[![CI](https://github.com/NefaroXX/Concerto/actions/workflows/ci.yml/badge.svg)](https://github.com/NefaroXX/Concerto/actions/workflows/ci.yml)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE-MIT)
[![License: Apache-2.0](https://img.shields.io/badge/license-Apache--2.0-blue.svg)](LICENSE-APACHE)
![Rust](https://img.shields.io/badge/rust-1.94%2B-orange?logo=rust)
[![Docs](https://img.shields.io/badge/docs-architecture-blue)](docs/architecture.md)
[![ADRs](https://img.shields.io/badge/design-ADRs-blueviolet)](docs/adrs/README.md)

> **Release status:** pre-release (0.1.0) entering wider live testing. Source
> builds and the automated workspace checks are the supported distribution
> path; nothing is published to crates.io yet. Read
> [Current Status](docs/STATUS.md) and [Testing](TESTING.md) before reporting a
> result.

## Origins

Concerto is a Rust reimplementation inspired by
[OpenCode](https://github.com/sst/opencode), whose fingerprints are still on
the architecture. The core idea this project is built around — one unified agent
loop where the model picks its own tools and acts on tool feedback, governed by
per-tool permission rules instead of pre-classifying the request — comes from
OpenCode's single-loop design together with Anthropic's *"Building Effective
Agents"* augmented-LLM pattern; ADR-55
([docs/adrs/ADR-55-intent-routing-and-authorization.md](docs/adrs/ADR-55-intent-routing-and-authorization.md))
credits both.

Concerto has its own Rust implementation. It can use OpenCode Zen as a
model provider. That connector is independent of the OpenCode agent.

## Why Concerto?

| What you control | How it works |
| --- | --- |
| Where work runs | Tools run locally. A remote provider receives prompts and any source or tool results included in them. Choose a local model for local inference. |
| Permissions | A policy engine checks tool requests. Actions requiring approval wait for a decision. |
| Changes | Agent file writes take effect on disk. Diffs show changes and explicit checkpoints can restore covered files. Keep independent backups. |
| Continuity | SQLite stores conversations, events and spend by session. Scripts can start fresh or resume by ID. |
| Extensions | Add local skills, WASM plugins and MCP servers. |

## Features

**Precise file edits.** Ask the agent to change a specific line or block.
The [filesystem tool](docs/cli-settings.md#exact-text-edits) can replace one
unique match while preserving the rest of the file byte for byte. It checks
for competing edits before publishing the approved result.

**Two native frontends.** The `concerto-desktop` Iced 0.14 GUI provides chat,
a diff viewer, an in-app code editor, an integrated terminal panel, a memory
explorer and graph, an agent graph, settings, an orchestration studio, a tool
activity log, and a spend log. The `concerto-cli` ratatui 0.30 TUI provides an
chat, approvals, diff review and provider setup. Both interfaces use the
same conversation controller. Type `/ask Where is this setting used?` to
inspect files or `/plan Add a request timeout` for an advisory plan.
[Read-only turns](docs/cli-settings.md#inspection-and-planning) leave
pending execution checkpoints in place.

**Single- and multi-agent execution.** A streaming plan/act/observe loop with
bounded continuation, cancellation, cycle detection, and recoverable-error
handling. In multi-agent mode, the coordinator decides when to reply directly
or delegate work. It selects agents, orders tasks and decides when to stop.
The five specialists (Architect, Researcher, Coder, Reviewer, Validator) are
config-driven seeds with dependency-aware task scheduling and per-role
provider/model assignments. Tools are granted per confirmed policy decision,
never by a chat/plan/build keyword: boundaries are enforced by deny-class
policy rules and the approval sink.

**Delegation doctrine (ADR-74).** Delegating is the default. The Coordinator
self-executes a subtask only when the roster is exhausted, and an attempt to do
so is refused by a named `delegation-required` policy rule and recorded as
`CoordinatorSelfImplementing`. A hard-failed subtask is first offered to another
registered specialist — an agent whose `can_cover` list includes the target
stage is eligible — and only then does the ladder escalate across providers. A
provider that is merely *throttled* is **held** (30 s × 2, three recovery
rounds) and retried rather than abandoned; the fallback pipe bridges the run
instead of demoting a rung that was only breathing. Agent coverage is
configuration, not code: `can_cover` in `[[multi_agent.custom_agents]]` widens
what an agent can do without a code change.

**Auditable tool trail.** Every file, shell, and git decision is written to an
append-only audit row recording the operation, the attempted and resolved
paths, the destinations, and whether it succeeded. Read-only operations record
what they returned — `exists`, entry counts, byte sizes, never content. Read a
session's trail with `concerto --cli audit <session-id>`, filtered by
`--tool`/`--operation`/`--failed`/`--limit`/`--json`.

**Evidence-gated acceptance (C-06).** A mutating run does not report Success on
a validator's say-so. It completes only on checkable evidence — a successful
mutating tool call against a declared deliverable, a successful build/test
command, or a recorded coordinator declaration. No evidence still reports
Partial rather than Success. (The remaining C-06 work is the *manual*
build-then-accept/reject cycle on disk, tracked in `docs/DEFERRED.md` row 34.)

**Provider support.** **23 provider ids** are registered in `PROVIDER_TYPE_IDS`
(`crates/providers/src/provider_defs.rs`): Anthropic, OpenAI, Google,
OpenRouter, NIM, Ollama, OpenCode Zen, OpenCode Zen (Go relay), DeepSeek, Groq,
Together, Mistral, xAI, Fireworks, Cerebras, Cohere, DeepInfra, Perplexity,
SambaNova, DashScope, Moonshot, Zhipu, and Novita — all reachable from one
config-first catalog through a shared streaming interface with retry/backoff
and token metering. What is *not* here is the Tier-3 tier: GitHub Copilot,
Amazon Bedrock, Azure OpenAI, Google Vertex, and IBM watsonx are full agent
SDKs rather than API endpoints, and none has a wrapper (DEFERRED row 6;
[missing-providers.md](docs/missing-providers.md)).

**Policy governance.** `SimplePolicyEngine` applies the first matching rule.
The default rule denies unmatched operations. When MCP is enabled, a
`RequireApproval` rule for `mcp:*` follows the configured rules. The runtime
records decisions in its audit log.

**Working files.** Agent filesystem writes go directly to disk. The
`VirtualFs` overlay provides diffs and supports staged editor review.
Starting a turn leaves existing worktree edits, staged changes and Git
stashes in place. [Checkpoints](docs/adrs/ADR-82-harness-contract-surface.md)
have explicit coverage limits. Cancellation does not automatically undo
completed work.

**Sandboxing.** An opt-in containerized profile runs shell invocations through
`docker` or `podman` on Linux/macOS, with a fail-closed admission gate and a
required routing marker (ADR-72). Windows is not supported and fails closed.
WASM plugin capability enforcement is a second layer, not OS-level isolation.

**Persistence.** SQLite-backed sessions with audit log, replay primitives, and
shared token/USD spend tracking (`concerto-sessions`).

**Project memory.** SQLite FTS5 + vector hybrid retrieval with reciprocal-rank
fusion, local `fastembed` embeddings (first use may download model data),
tree-sitter AST chunking, project isolation, and a debounced file watcher for
re-indexing (`concerto-memory`). SQLite is the only vector-store backend.

**Extensibility.** WASM plugins for tools, providers, and memory adapters via
`concerto-plugin-sdk`, with manifest validation and capability grants
(TTL/hash pinning/revocation). Runtime discovery requires persisted approval;
plugin tools use `plugin:<id>:<tool>` names. Host file, shell, and HTTP effects
pass through shared policy, with file writes tracked in the shared `VirtualFs` for diff and undo.
MCP stdio servers (protocol `2025-11-25`)
expose tools namespaced `mcp:<server>:<tool>`, collision-checked and
policy-gated like any tool. Local Skills (`skill.toml` or `SKILL.md`
instruction packs) are injected into prompts by `SkillsContext` and never
execute code. Skills and MCP are disabled by default; enable them in
configuration.

**Security posture.** API keys live in the OS keychain, not in TOML files.
The API server binds loopback by default and refuses non-localhost binds
without `CONCERTO_API_KEY`. Logs sanitize secrets, and there is no built-in
telemetry (optional exporters are opt-in).

## Honest boundaries

What Concerto is not, stated plainly so nobody discovers it by surprise:

- **Pre-release.** Version 0.1.0, every crate marked `publish = false`, so
  nothing is on crates.io. A tag-triggered
  [release workflow](.github/workflows/release.yml) can build and attach a
  GitHub release, but no tagged release exists yet. The supported path today is
  a source build plus the workspace checks below. It is entering wider live
  testing, not finished testing.
- **One project at a time.** Concerto opens a single project directory per
  session. That is an accepted limitation, not a bug in progress
  (`docs/DEFERRED.md` row 16).
- **Sandboxing is Linux/macOS only.** The opt-in container profile routes
  shell invocations through `docker`/`podman` with a fail-closed admission
  gate; Windows has no container path and fails closed (row 36). WASM plugin
  capability enforcement is a second layer, not OS-level isolation.
- **The desktop UI is mid-polish.** Minimal and Medium rework stages are
  merged; the hybrid-UI finish work is still open (row 37).
- **No gateway layer.** No remote-execution gateway is built or scheduled;
  native direct connections are the default and the config-first catalog can
  already express a gateway as an OpenAI-compatible endpoint. Whether one is
  ever wanted is explicitly *undecided*, not refused (row 8).
- **Acceptance evidence is gated, acceptance itself is manual.** A mutating
  run cannot report Success without checkable evidence (a mutating tool call,
  a passing build/test command, or a recorded coordinator declaration), but
  the build-then-accept/reject cycle on disk is still yours (row 34).
- **macOS and Windows are not in the verified test matrix.** Linux is the
  primary development platform.

The bullets above are the highest-impact user-facing gaps. They are **not** the
whole picture: the register also carries Tier-3 provider SDKs, memory and
recall depth, eval breadth and flake quarantine, the plugin trust model and
marketplace, shell CPU limiting, provider transport resilience, catalog and
fallback controls, cross-process continue, and the unbuilt phases of the
AI-native shell. The full list — 24 rows, each with its size, its evidence, and
what unblocks it — lives in
[docs/DEFERRED.md](docs/DEFERRED.md), which is the source of truth for
"not done". This section is only a summary.

## Architecture

Concerto is a 25-member Rust workspace — 21 product crates plus four
`test-*-plugin-wasm` example crates. `concerto-core` is the foundation: it
owns cross-cutting contracts — events, IDs, provider/tool/policy traits,
cancellation, the `EventBus`, `SimplePolicyEngine`, and `ToolExecutor` — and
depends on no other workspace crate. Everything else builds upward from it:
providers and tools, the single-agent `AgentLoop` and multi-agent
`CoordinatorAgent` in the orchestrator, persistence (sessions, memory), the
desktop/CLI/API frontends, and the plugin/skills/MCP extension crates.

See [Architecture](docs/architecture.md) for runtime data flow and
[crate dependency graph](docs/crate-graph.md) for ownership and dependency
details.

## Screenshots

> Placeholder — screenshots of the desktop chat canvas, diff viewer,
> orchestration studio, and terminal UI will accompany the public release.
> Until then, build and run from source below; the desktop app is the default
> frontend and the CLI is one flag away.

## Prerequisites

Linux is the primary development platform; macOS and Windows are not yet part
of the verified test matrix.

- Rust 1.94 or newer (the workspace MSRV). CI, and `rust-toolchain.toml`,
  pin formatting, linting, and testing to Rust 1.96.0.
- The `wasm32-wasip2` Rust target — required to build the
  `test-*-plugin-wasm` crates in the workspace.
- A C toolchain and the platform development libraries used by SQLite, TLS,
  keyring, and Iced/wgpu (X11/Wayland/GL/Vulkan on Linux).
- `cargo-deny` and `cargo-audit` to reproduce both supply-chain jobs, and
  `cargo-nextest` only if you want the faster local test runner
  [TESTING.md](TESTING.md) uses.

CI installs exactly this system set on `ubuntu-latest`:

```bash
sudo apt-get install -y --no-install-recommends \
  libdbus-1-dev pkg-config libssl-dev libsqlite3-dev
```

A local full-GUI build additionally needs the X11/Wayland/Vulkan development
packages wgpu links against. Package names vary by distribution.

## Installation

Install from source:

```bash
git clone https://github.com/NefaroXX/Concerto.git
cd Concerto
rustup target add wasm32-wasip2
cargo build --workspace
```

Launch the desktop application:

```bash
cargo run -p concerto-desktop --release
```

Launch the terminal UI:

```bash
cargo run -p concerto-cli --release
```

The top-level binary includes both frontends by default. Desktop opens when no
command is supplied; explicit commands automatically select the CLI:

```bash
cargo run -p concerto -- --desktop
cargo run -p concerto -- --cli
cargo run -p concerto -- config keys
cargo run -p concerto -- config set retry.max_attempts 5
```

Seventeen subcommands are dispatched by `concerto-cli` — `audit`, `agents`,
`blueprint`, `config`, `credentials`, `extensions`, `harness`, `health`, `logs`,
`memory`, `plugin`, `preferences`, `projects`, `providers`, `sessions`,
`shell`, and `run` — so a default build runs any of them without `--cli`;
`--cli` forces the terminal UI.
On a build compiled with only the desktop feature, a subcommand such as
`concerto audit <id>` launches the GUI and ignores the arguments. Run
`concerto --help` for the per-subcommand action lists, or
[CLI settings and management commands](docs/cli-settings.md) for the full
reference.

For a terminal-only build, use `--no-default-features --features cli`.

## Quick start

On first launch, the setup flow (or the desktop Settings page) configures
providers. API keys are stored in the operating-system credential store, not
in the TOML configuration file. See [Provider and model
configuration](docs/models.md) and the [configuration
example](docs/config.toml.example) for details.

Select a project directory, choose a provider/model pair, and start with a
Chat or Build prompt. Multi-agent mode can be toggled in the desktop Settings
or enabled with `concerto --cli --multi-agent`.

Useful read-only checks (a default build selects the CLI for them; `--cli`
forces it):

```bash
concerto --cli health              # resolved provider stack, tier-1 default
concerto --cli config doctor       # config file, key presence
concerto --cli audit <session-id>  # one session's policy/tool audit trail
concerto --cli extensions list     # skills and MCP servers actually present
concerto --cli memory graph        # the project memory graph
```

`concerto --help` prints the top-level options and the CLI subcommand summary.

### Headless runs (automation)

`concerto run` executes one agent task without a terminal and exits with a
status code an external orchestrator can branch on
(`crates/cli/src/dispatch/run.rs`):

```bash
concerto run [PROMPT] [-p|--project DIR] [-m|--multi-agent] [-f|--fast] \
    [--new | --resume ID|active] [--provider ID] [--model MODEL] \
    [--read-only | --plan] [--file PATH]... \
    [--json] [--approvals deny|auto] [--timeout SECS] [--run-id LABEL] \
    [--events-json PATH] [--report-path FILE]
```

`PROMPT` is one shell-quoted argument (extra words are joined); `-`, or no
prompt at all, reads piped stdin — a terminal with no prompt fails fast with
exit 1. `run`'s options must follow `run` (`concerto run --json`).

**Choosing a conversation.** By default, a run continues the project's
active session or creates one when there is none. Use `--new` for an
independent task. Capture its `session_id` from the result and pass it to
`--resume` for later turns. Both options preserve the active selection.
Conversations in the same project still share its files and project memory.

```sh
concerto run --new --read-only --json "Explain how the parser handles errors" > analysis.json
concerto run --plan --resume "$(jq -er .session_id analysis.json)" "Plan a fix for missing line numbers"
concerto sessions list --json
```

Use `concerto sessions search "parser"` to find an earlier discussion.
`concerto sessions fork ID --through 4` creates a new conversation from the
first four messages, leaving the original and the files in place. Read the
[recovery guide](docs/cli-settings.md#reading-test-results-and-recovering-a-run)
for interpreting the `verification` results in JSON and resuming a failed test.

Use `--resume active` to require a current session. A missing session, wrong
project or unreadable history stops the run before a provider request.
See [session commands](docs/cli-settings.md#session-selection) for details.

**Selecting context.** Use `--file` once per project file or line range.
For example, `concerto run --read-only --file 'Cargo.toml#L1-L15' --file README.md "Compare the project metadata"`.
The selected text goes to the model for this turn under the project's
read policy. See [file limits and privacy](docs/cli-settings.md#attaching-project-files).

**Inspecting a project.** Use `run --read-only` for questions or `run --plan`
for an advisory proposal. Both allow recursive text and path searches,
file reads, directory listings and existence checks. They disable shell
commands, edits, extensions and test execution. Concerto still contacts
the selected provider and records the conversation. A later edit requires
a separate work request. See
[inspection rules](docs/cli-settings.md#inspection-and-planning).

To inspect files locally without choosing a provider, run
`concerto workspace search "AgentLoop" crates --recursive --json` or
`concerto workspace read Cargo.toml --lines 1-25 --json`. Check `complete`
before relying on an empty search. Add `--regex` to match patterns,
`--ignore-case` for case-insensitive matching, or `--glob '*.rs'` to narrow
a directory search to Rust files. See the
[search limits](docs/cli-settings.md#workspace-files-and-context).

**Choosing a model for one turn.** Run `concerto providers list --json`
to see configured IDs, accepted model names and the default route.
`concerto run --provider work --model gpt-4o "Fix the failing tests"`
requires that exact combination. Omit the provider to use the first
configured provider offering the model. See the
[routing rules](docs/cli-settings.md#one-turn-provider-and-model-selection)
for specialist assignments and fallback behavior.

- **`--json` contract.** Exactly one compact object on stdout, with the keys
  `mode` (`single`|`multi`), `status`, `session_id`, `run_id`,
  `provider_error_class`, `provider_metrics`, `recording`, `final_message`, `files_modified`,
  `tool_call_count`, `tokens_in`, `tokens_out`, `cost_usd`. Inspection adds
  `inspection` (`read_only` or `plan`). `run_id` echoes
  the `--run-id` label (`null` when not supplied); `provider_error_class` is a
  machine-readable class code for provider-family terminal failures (e.g.
  `PROVIDER_RETRIES_EXHAUSTED` when provider retries are exhausted) and is
  `null` for other terminal errors (e.g. missing provider configuration,
  max-iterations) — the human-readable detail stays in `final_message`.
  Nothing else is written to stdout: diagnostics (the `--approvals auto`
  warning, refusal notes) go to stderr. The one failure that is not guaranteed
  to produce the JSON object is argument parsing itself — an unknown flag, a
  bad `--timeout`, or a missing `--project` directory — which reports on
  stderr and exits 1. Text mode prints the final message on stdout and
  `status: … (exit N)` plus the session/files summary on stderr.
- **Exit codes** are `0` done, `1` error, `2` needs_user, `3` awaiting_approval,
  `4` blocked, `5` iteration_cap and `6` timeout. During execution, Ctrl+C
  exits `130` and Unix SIGTERM exits `143`. Both report `cancelled`.
  [Interrupted runs](docs/cli-settings.md#interrupted-runs) retain the session
  ID once available and report observed usage and single-agent edits.
  Inspect the workspace before retrying an interrupted action.
- **[Session spending](docs/cli-settings.md#session-spending)** is estimated
  across resumes. Set `session_spend_cap_usd` to a positive amount. The
  default multi-agent multiplier is 3. Set `multi_agent.spend_cap_multiplier`
  to `1.0` for the same limit across modes. A response can exceed its
  estimate. The next request stops if the balance is exhausted.
- **Observability for orchestrators.** Three opt-in, file-based side channels —
  stdout stays reserved for the single result object. A value starting with
  `-` is rejected for all three (mid-form missing-value guard), and
  `--events-json -` is rejected with a dedicated message. Use two distinct
  files in trusted, writable directories. Each export replaces its directory
  entry with a fresh file (mode `0600` on Unix). Concerto refuses symlinks
  as output files. A shared destination stops the run with exit 1.
  - `--run-id LABEL` — caller-supplied correlation id (trimmed, non-empty, at
    most 128 characters, no control characters). It is echoed as `run_id` in
    the stdout JSON, the report, and every events line; `null` when not
    supplied.
  - `--events-json PATH` — live NDJSON progress while the run executes,
    opened before dispatch. Each line is a flushed JSON object
    `{"seq","ts","run_id","event":…}` with strictly monotonic `seq`; run
    events are externally tagged (`{"<variant>":…}`), a `heartbeat` line
    arrives every 10 s during quiet periods, and the run always ends with a
    terminal `run_finished` line carrying `status`, `exit_code` and
    `session_id`. A hard kill (`kill -9`) may truncate the trace mid-file —
    flushed lines survive, and the last line then simply is not
    `run_finished`. Multi-agent tool activity is visible here even though the
    report's `tool_calls` is `[]` for multi-agent runs.
  - `--report-path FILE` — publishes the stdout object and an ordered
    `tool_calls` array at the end of a run. This includes single-agent
    attempts observed before errors and interruptions. Multi-agent traces
    are available through `--events-json`. A failed report write warns on
    stderr and preserves the last report and the task exit code.
- **Approvals.** With the default `--approvals deny`, a request for
  approval is refused. This can include ordinary file writes under the
  configured shell security settings. A run that stops for approval reports
  `awaiting_approval` (exit 3). Use `--approvals auto` only in trusted
  environments. Explicit policy denials still apply.
- **Configuration.** Providers and settings come from the normal layered
  configuration (see [Configuration](#configuration)) — no headless-specific
  setup, and no config editing. Runs persist to the same sessions/audit
  database the TUI uses, so a run can be inspected afterwards with
  `concerto sessions show <id>`, `concerto sessions events <id>`, and
  `concerto audit <id> --json`.

The JSON object and report include `recording.status`: `complete`,
`incomplete`, or `unknown`, covering the session event log and display transcript.
Separate `event_log` and `transcript` outcomes
report dropped events, failed writes, recorder failure and whether the integrity
record was saved. `unknown` means no terminal recording result is available
(including error/timeout responses), not a complete audit trail. Task status
and exit code describe execution; an executed task can be `done` with incomplete
recording. Human summaries show that warning. Automation requiring both
recordings must also require `recording.status == "complete"`. This status
does not certify separate provider-history, spend or policy-audit writes.
The terminal `RecordingFinished` events are saved directly to the session store,
independently of the bounded recording queue. An `--events-json` export's drop
count only describes that export subscription.

Known v1 semantics: on a completed run `final_message` carries the composed
run summary (files changed, verification, notes); on error or timeout
`session_id` is `null` and the token/cost metrics are zeroed even though a
session row may exist; a multi-agent coordinator ask-user ends as
`awaiting_approval` (exit 3), while the single-agent loop's "needs user input"
continuation ends as `needs_user` (exit 2); `--timeout SECS` bounds the agent
loop after startup — the process exits with code 6 shortly after expiry, but
total wall time can exceed the value by startup plus teardown (worst on a cold
memory / fastembed model cache); a multi-agent run reports `tool_calls: []` in
the report, so use `--events-json` when its tool activity matters.

Example — an external agent driving one run:

```bash
json=$(printf '%s' "$prompt" | concerto run - --json --timeout 600)
case $? in
  0)   jq -r .final_message <<<"$json" ;;                # done
  2|3) echo "needs input/approval: $(jq -r .final_message <<<"$json")" ;;
  *)   echo "failed ($?): $(jq -r .final_message <<<"$json")" ;;
esac
```

Example — the observability flags together:

```bash
json=$(printf '%s' "$prompt" | concerto run - --json --timeout 600 \
    --run-id nightly-42 --events-json /tmp/run.ndjson --report-path /tmp/run.json)
jq -r '.run_id, .provider_error_class' <<<"$json"   # label echo; null unless a provider failed
tail -n1 /tmp/run.ndjson                            # terminal run_finished line
jq '.tool_calls | length' /tmp/run.json             # per-call trace ([] for multi-agent)
```

## Configuration

Concerto loads built-in defaults, your profile (`~/.config/concerto/config.toml`
on Linux), allowed project settings, then `CONCERTO_*` environment overrides.
Shell settings, shell security and project approvals come from the profile.

**Review project settings before sending a prompt.** A repository can
include a `.concerto.toml` that selects a provider, activates extensions
or changes tool permissions. Run `concerto workspace trust status` and
inspect the file. If you trust it, use
`concerto workspace trust approve REVISION` with the revision you reviewed.
Each approval covers one project directory and the exact file bytes.
Use `concerto workspace trust revoke` to remove it. See
[project settings and trust](docs/cli-settings.md#project-settings-and-trust).

[Project instructions](docs/cli-settings.md#project-instructions) are
opt-in. When enabled, Concerto reads regular user and project `AGENTS.md`
files into a shared 32 KiB prompt section by default. Check the files
before enabling this for unfamiliar projects.

The optional `project_roots` list restricts which project directories can be
opened. Set it as an array in the config file
(`project_roots = ["/path/to/project"]`) or via the `CONCERTO_PROJECT_ROOTS`
environment variable (platform-separated paths; the environment wins). When it
is non-empty, the desktop asks for consent before opening an out-of-root
project; when unset, behavior is permissive. The api-server reads
`CONCERTO_PROJECT_ROOTS` directly: a non-empty allowlist refuses out-of-root
session roots, and binding to a non-loopback address requires both
`CONCERTO_API_KEY` and a non-empty `CONCERTO_PROJECT_ROOTS`.

Useful guides:

- [CLI settings and management commands](docs/cli-settings.md)
- [Desktop/CLI capability parity and remaining work](docs/desktop-cli-parity.md)
- [Provider and model configuration](docs/models.md)
- [Multi-agent relationships](docs/agent-collaboration.md)
- [Policy rules](docs/policy-rules.md)
- [Shell profiles](docs/shell-profiles.md)
- [Native shell and security settings](docs/native-shell-security.md)
- [Skills](docs/skills.md) and [MCP servers](docs/mcp.md)
- [Configuration example](docs/config.toml.example)

### Use a new OpenAI-compatible endpoint (config-only)

Any OpenAI-compatible gateway — OpenRouter, NVIDIA NIM, OpenCode Zen, or a
self-hosted proxy — needs no code, only a `[[model_settings.providers]]` entry
(schema fields: `ProviderConfig` in `crates/config/src/schema.rs`):

```toml
[[model_settings.providers]]
id = "my-openai"
provider = "openai"                    # "opencode" for OpenCode Zen
model = "deepseek-r1"
api_base = "https://gateway.example.com/v1"
timeout_seconds = 60
keyring_key = "openai/api_key"
extra_models = ["other-model-1", "other-model-2"]   # optional
reasoning_echo = "always"              # "always" | "if-present"
# cache_breakpoints = true             # Anthropic providers only
```

- `extra_models` — extra model names this provider offers (resolution only).
- `reasoning_echo` (ADR-46) — DeepSeek-family gateways require
  `reasoning_content` (or `""`) on assistant messages once tool calls exist in
  history. `"always"` emits it on every assistant message (empty when none was
  captured); `"if-present"` (default) emits only captured reasoning; omit for
  the provider's built-in policy.
- `cache_breakpoints = true` — Anthropic only; marks system prompt + first
  user turn for prompt caching. No-op elsewhere.

**Key without the keychain.** `keyring_key` names an entry in the OS
credential store. At runtime, when no entry is stored, the provider factory
falls back to `<PROVIDER>_API_KEY`, with the provider type uppercased verbatim
(`crates/providers/src/factory.rs`): `OPENAI_API_KEY`, `OPENCODE_API_KEY`,
`NIM_API_KEY`, `OPENROUTER_API_KEY`. Note the one hyphenated id —
`provider = "opencode-free"` becomes `OPENCODE-FREE_API_KEY`, not
`OPENCODE_FREE_API_KEY`. Separately, with `CONCERTO_TEST_MODE=1`, lookups
derive env vars from `keyring_key` (uppercased, `/`/`-` → `_`):
`keyring_key = "openai/api_key"` → `CONCERTO_OPENAI_API_KEY`.

**Verify the setup:**

```bash
concerto --cli health        # resolved provider stack, tier-1 default
concerto --cli config doctor # config file, key presence
```

Example (`concerto --cli health`):

```
[my-openai] openai — model: deepseek-r1
    api base: https://gateway.example.com/v1
=== Tier-1 Default ===
  model: deepseek-r1 (served (tool-calling))
```

In multi-agent mode the fallback ladder re-dispatches a failed role on
`[multi_agent].default_model`, falling back to
`model_settings.global_default_model` when unset (see "Tier-1 Default" in
`concerto --cli health`).

## Testing and verification

The GitHub Actions workflow at `.github/workflows/ci.yml` is authoritative. It
runs on pushes and pull requests to `main` and `dev`, pins the toolchain to
1.96.0 via `rust-toolchain.toml`, and splits the checks into nine independent
jobs that deliberately declare no `needs:`, so one failure never masks another:

| Job | What it runs |
|---|---|
| `fmt` | `cargo fmt --all -- --check` |
| `clippy` | `cargo clippy --workspace --all-targets -- -D warnings` |
| `test` | `cargo test --workspace` (unit, integration, **and** doc tests) |
| `build` | `cargo build --workspace`, plus CLI smoke-runs and both single-frontend feature combinations |
| `bench` | compiles and smoke-runs every `[[bench]]` target with `--test` (no timing assertion) |
| `wasm-plugins` | builds the four `test-*-plugin-wasm` crates for `wasm32-wasip2` |
| `deny` | `cargo deny check` (licenses, bans, advisories — policy in `deny.toml`) |
| `audit` | `cargo audit` against `Cargo.lock` (advisories — policy in `.cargo/audit.toml`) |
| `ui-colors` | `scripts/check-hardcoded-colors.sh` — desktop `views/` and `ui/` must use `theme.palette.*`, never `Color::from_rgb`, `Color::{BLACK,WHITE,TRANSPARENT}`, or hex literals |

To reproduce them locally:

```bash
rustup target add wasm32-wasip2     # required before building the workspace
cargo build --workspace
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
CONCERTO_TEST_MODE=1 cargo test --workspace
cargo deny check
```

- `CONCERTO_TEST_MODE=1` matches the `test` job. It is safe to omit: the only
  test that reaches the real keychain
  (`config::credentials::default_store_is_not_test_mode`) asserts constructor
  semantics without touching the backend, and test-mode credential access is
  otherwise selected per call via `CredentialStore::from_env()`. `TESTING.md`
  additionally uses `cargo nextest run --workspace` plus
  `cargo test --workspace --doc` as its faster local equivalent.
- Warnings are errors, but not via `RUSTFLAGS`: the `clippy` job passes
  `-D warnings` on the command line, and `[workspace.lints]` in `Cargo.toml`
  denies `clippy::all` and `unsafe_code` for every crate. Match that locally.
- Other workflows, not part of the PR gate: `bench-baseline.yml` (scheduled
  timing regression against a stored baseline), `dev-build.yml`,
  `native-shell.yml`, and the tag-triggered `release.yml`.

## Project layout

The Cargo workspace contains 25 crates, all under `crates/` (version 0.1.0,
edition 2021, `publish = false`, MIT OR Apache-2.0):

| Area | Crates |
|---|---|
| Foundation | `core`, `config`, `api-types` |
| Orchestration and execution | `orchestrator`, `providers`, `tools`, `shell`, `lsp` |
| Persistence and state | `sessions`, `memory` |
| Frontends | `desktop`, `cli`, `api-server`, `concerto` (entry binary) |
| Extensibility | `plugins`, `plugin-sdk`, `skills`, `mcp` |
| Evaluation and observability | `eval`, `eval-runner`, `observability` |
| WASM plugin examples | `test-plugin-wasm`, `test-provider-plugin-wasm`, `test-adapter-plugin-wasm`, `test-dialect-plugin-wasm` |

See [Architecture](docs/architecture.md) and the
[crate dependency graph](docs/crate-graph.md) for ownership and dependency
details.

## Documentation map

[docs/README.md](docs/README.md) is the index for everything under `docs/`.
Start with these:

- [Current Status](docs/STATUS.md) — implemented, maturing, and deferred scope
- [Deferred Work Register](docs/DEFERRED.md) — the single source of truth for
  "not done", with a re-entry condition per row
- [Testing](TESTING.md) — automated checks and tester report sheet
- [Roadmap](ROADMAP.md) — active priorities, not an assertion of completion
- [Architecture](docs/architecture.md) — runtime data flow and crate ownership
- [Crate graph](docs/crate-graph.md) — who depends on whom
- [Architecture Decision Records](docs/adrs/README.md) — numbered, append-only design history
- [Security Boundaries](SECURITY_BOUNDARIES.md) — enforced boundaries and gaps
- [Security threat model](docs/security-threat-model.md) — the analysis behind them
- [HTTP API schema](docs/api/openapi.json) — the api-server surface
- [Changelog](CHANGELOG.md) — released and unreleased changes
- [AGENTS.md](AGENTS.md) — the map AI coding agents are pointed at in this repo
- [TODO.md](docs/TODO.md) — unstarted work that has no deferral decision yet

## Contributing

Issues and test reports are especially valuable during this stage. Include the
Concerto commit, operating system, frontend, mode, provider/model assignments,
selected shell, policy summary, exact reproduction steps, and sanitized error
details. Do not include API keys or private source code.

- Development and review requirements: [CONTRIBUTING.md](CONTRIBUTING.md)
- Community conduct: [Code of Conduct](CODE_OF_CONDUCT.md)
- Security-sensitive findings: [SECURITY.md](SECURITY.md) (never in public issues)
- Issue templates: [bug report](.github/ISSUE_TEMPLATE/bug_report.yml),
  [feature request](.github/ISSUE_TEMPLATE/feature_request.yml),
  [question](.github/ISSUE_TEMPLATE/question.yml)

## Acknowledgements

Concerto stands on the Rust ecosystem — notably Tokio, SQLx, Axum, Iced,
ratatui, figment, wasmtime, tree-sitter, fastembed, gix, imara-diff, and
syntect — and follows the [Contributor Covenant](CODE_OF_CONDUCT.md) for
community conduct.

## Citation

If Concerto contributes to published research, please cite the repository:

```bibtex
@software{concerto,
  title  = {Concerto: A Local-First, Policy-Governed AI Coding Agent Harness},
  author = {NefaroXX},
  url    = {https://github.com/NefaroXX/Concerto},
  year   = {2026}
}
```

## License

Licensed under either:

- Apache License 2.0 ([LICENSE-APACHE](LICENSE-APACHE)); or
- MIT ([LICENSE-MIT](LICENSE-MIT)).

at your option.
