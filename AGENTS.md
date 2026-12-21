# AGENTS.md — Concerto

Compact, verified guidance for AI coding agents in this repo. Trust executable
sources (Cargo.toml, CI, scripts) over this prose. Last reconciled with the
current workspace layout and CI.

## What this repo is
A pure-Rust Cargo workspace (crates/): a local-first, policy-governed AI coding
agent. `concerto-core` is the foundation; everything depends upward on it. There
is **no TypeScript/Bun code** despite earlier plans — don't look for it.

## Workspace layout (25 crates)
All members live under `crates/` and depend upward on `concerto-core`.
- `core` — traits, `EventBus`, `SimplePolicyEngine`, `ToolExecutor`, error taxonomy
- `providers` — LLM providers + factory/routing: OpenAI, Anthropic, Google, OpenRouter, Ollama, Nvidia NIM, OpenCode Zen (anonymous free tier supported)
- `orchestrator` — `AgentLoop` (single-agent) + `CoordinatorAgent` (multi-agent, 5 specialists, write gates)
- `tools` — `VirtualFs` overlay + shell/git tools (all policy-gated)
- `shell` — typed AI-native command runtime consuming canonical shell profiles
- `sessions` — SQLite persistence, audit log, replay, spend tracking
- `memory` — SQLite FTS5+vector hybrid search, local embeddings, re-index watcher
- `config` — layered `figment` config + keyring credential storage
- `desktop` — Iced 0.14 GUI (chat, diffs, agent graph)
- `cli` — `ratatui` TUI + headless one-shot `concerto run` (JSON contract, exit codes)
- `plugins` / `plugin-sdk` — WASM plugin host ABI + capability manager + guest SDK
- `skills` — local instruction-pack discovery/loading (`SkillManager`); never executes code
- `mcp` — MCP stdio client + `McpManager` + `McpTool` bridge
- `api-types` / `api-server` — shared types + Axum API
- `eval` / `eval-runner` — benchmark harness + runner binary
- `lsp`, `observability`, `concerto` (entry binary)
- `test-plugin-wasm`, `test-provider-plugin-wasm`, `test-adapter-plugin-wasm` — WASM plugin examples/end-to-end tests

Deeper maps: `docs/architecture.md`, `docs/crate-graph.md`, `ROADMAP.md`.

## Build & verify commands
```bash
cargo build --workspace                 # full build (needs system deps, see below)
cargo fmt --all -- --check              # rustfmt: max_width=100, use_small_heuristics="Max"
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace                  # or: cargo nextest run --workspace (CI)
cargo test -p concerto-<crate>          # single crate
cargo nextest run -p concerto-<crate> <testname>   # one focused test
cargo deny check                        # licenses / duplicates / advisories (deny.toml)
cargo audit
```
- **Build location:** keep Cargo artifacts in the repository's `target/`
  directory and use disk-backed repository worktrees for isolation.
- GitHub Actions at `.github/workflows/ci.yml` runs fmt, clippy, test, deny,
  and audit as separate jobs without `needs:`, so they run in parallel
  (alongside build/wasm/ui-color jobs). Match `.github/workflows/ci.yml` locally
  before pushing.

- CI sets `RUSTFLAGS="-D warnings"`; treat rustc warnings as errors locally too.
  `[workspace.lints]` already denies `clippy::all` and `unsafe_code`, so never
  add `unsafe` and keep warnings clean.
- CI pins fmt/clippy to toolchain **1.96.0**; the workspace MSRV declared in
  `Cargo.toml` is **1.94**. Use a current stable locally — just keep fmt/clippy
  output matching 1.96.0.

## Non-obvious environment requirements
- **System libraries**: a from-scratch full-workspace build needs a C toolchain
  and platform development libraries for SQLite, TLS, keyring, and Iced/wgpu
  (X11/Wayland/GL/Vulkan on Linux) — on Debian/Ubuntu: `build-essential`,
  `libdbus-1-dev`, `pkg-config`, `libssl-dev`, `libsqlite3-dev` (matching the
  apt lists in `.github/workflows/ci.yml` and `CONTRIBUTING.md`). No protobuf
  system library or `protoc` is required: CI installs none, no workspace
  `Cargo.toml` declares `prost`/`prost-build`/`protobuf-src`, and the only
  `prost` in `Cargo.lock` is a transitive runtime dependency of
  `opentelemetry-otlp`'s pre-generated proto code (`http-proto` +
  `reqwest-client`, `crates/observability/Cargo.toml:14`). The self-hosted
  runner already has the listed libraries; package names differ across
  distributions.
- **WASM target**: CI runs `rustup target add wasm32-wasip2` before building —
  required to compile any `test-*-plugin-wasm` crate. Those crates fail without
  the target.
- **Keychain in tests**: test-mode credential access is selected explicitly per
  call via `CredentialStore::from_env()` (env-var backed, no keyring). The only
  test reaching the real keychain (`config::credentials::default_store_is_not_test_mode`)
  asserts constructor semantics without touching the backend, so no special
  environment is required; `CONCERTO_TEST_MODE=1` is documented for parity with
  CI but is not read by any code.

## Conventions that differ from defaults
- **Branching**: feature/fix branches must be merged to `dev` via PR. `main`
  is never worked on directly.
- **Review and merge ownership (user direction, 2026-11-29):** the lead
  developer owns approvals, merge decisions and continuation for the harness
  reliability work. Review and merge verified topic PRs into `dev`
  autonomously after the required checks pass. This supersedes older handoff
  instructions to wait for owner approval. Keep the work log current, inspect
  post-merge CI, and never force-push shared branches.
- **No `unwrap()`/`expect()` in library crates** (enforced by review).
  `expect()` allowed only in a binary `main()` for mandatory startup config,
  with an explicit message.
- **`CancellationToken`** is threaded through every async op; a missing one is a
  defect, not a style nit.
- **UI colors**: desktop `views/` and `ui/` must use palette colors
  (`theme.palette.*`), never `Color::from_rgb`/`from_rgba`,
  `Color::{BLACK,WHITE,TRANSPARENT}`, or hex literals. Enforced by
  `scripts/check-hardcoded-colors.sh` in CI; `widgets/` and `theme/` are exempt.

## Gotchas — do NOT "fix" these without review
- **cargo-deny exceptions are intentional**: many `RUSTSEC-*` advisories are
  ignored for unmaintained *transitive* deps, and `wasmtime` is pinned to
  the **36.0.x LTS** line (minimum 36.0.25; December 2026 advisories require
  the 36.0.24 and 36.0.25 security backports). Read `deny.toml`
  justification/scope before changing anything. The two supply-chain gates are
  complementary: `cargo-deny` resolves features and cannot see
  optional/unactivated lockfile deps (e.g. `quinn-proto` via an unenabled
  `reqwest` HTTP/3 feature); `cargo-audit` scans the raw `Cargo.lock` and can.
  Keep both green — audit suppressions live in `.cargo/audit.toml` (1:1 with
  `deny.toml`).
- **Dependencies**: historical phase comments are not authorization to retain
  unused crates. Add a dependency only for a current, tested need. Wasmtime is
  pinned to the patched 36.0.x LTS line (36.0.25) for the current RustSec advisories; do not
  move it to an unpatched release without checking the advisory and API
  (`crates/plugins/src/host.rs` pins `config.wasm_memory64(false)` — keep
  `winch` off on any bump, see deny.toml).
- **utoipa-swagger-ui is vendored on purpose**: `vendor/utoipa-swagger-ui` is
  a patched copy of upstream 9.0.2 consumed via `[patch.crates-io]`. Upstream
  pins the yanked `zip ^3.0` build dependency; the vendored copy uses the only
  unyanked `zip` (`9.0.3+`, `deflate-flate2-zlib-rs`). Do not "fix" a
  `cargo deny` yanked failure by deleting the Swagger UI again — update the
  vendored patch instead. See `vendor/utoipa-swagger-ui/README.vendored.md`.
- **SQLx SQLite driver dependency patch**: `vendor/sqlx-sqlite` retains the
  published 0.9.0 Rust source but permits `libsqlite3-sys` 0.40 for
  RUSTSEC-2026-0459. The 0.39.x binding patches plain SQLite but still bundles
  affected SQLCipher; keep the runtime SQLite version regression and encrypted
  storage tests. Remove the patch when a published SQLx accepts the repaired
  binding. See `vendor/sqlx-sqlite/README.vendored.md`.
- **Policy gates**: every file write / shell / git op is policy-gated, but do
  not read "reversible via git stash/branch rollback" as a universal property:
  there is no automatic rollback pipeline (`ToolExecutor` never calls
  `Tool::rollback`; `RollbackSnapshot` is never constructed), `VirtualFs::restore`
  reverts overlay state only, never disk (`crates/tools/src/virtual_fs.rs:743-746`),
  agent `filesystem` writes hit disk at execute time
  (`crates/tools/src/filesystem.rs:450`), and git-stash undo omits untracked
  files (no `-u`; `crates/tools/src/undo.rs:56-57`) — see the ADR-62 amendment
  (2026-10-09). Don't bypass `SimplePolicyEngine` or `VirtualFs`.
- **Write-gate authorization is single-point and `execute_pre_approved` is
  gate-only.** The in-process `WriteGate` is the one authorization point for
  gated writes: on an approval-required verdict it consults the run's approval
  sink once (approve proceeds; deny / no sink / sink error / cancellation fail
  closed) and then executes via `ToolExecutor::execute_pre_approved`, which
  skips policy re-evaluation by design so one gated action is one decision.
  Never call `execute_pre_approved` from any other site.
- **OpenCode Zen anonymous free tier is a client-identity mirror**, not a
  fingerprint gate and not session registration (corrected 2026-10-18 after the
  upstream client was read directly:
  `~/Projects/opencode/packages/opencode/src/session/llm/request.ts:187-206`).
  Concerto presents exactly the identity the real OpenCode client presents: an
  `opencode/<version>` `User-Agent` (shipped: `opencode/1.19.3`, mirroring a
  released build; bump it only to track the upstream contract) and, per
  anonymous run, one opencode-format `ses_` wire session id minted by
  `mint_wire_session_id` on first use and reused for that caller session (the
  map is in-memory on the provider instance, capped at 256 entries), mirrored
  under `x-opencode-session` + `x-opencode-session-id`, plus a fresh
  per-request `x-opencode-request` and a construction-time
  `x-opencode-client` (`cli` default; the desktop app sets `desktop`). The
  real client sends its `sessionID` stably for the whole session, and the
  relay pins provider selection on that header
  (`~/Projects/opencode/packages/console/app/src/routes/zen/util/handler.ts`
  — `stickyId = sessionId` at :129,176-178, the provider picked by hashing the
  last four chars of the sticky id at :643-650, then pinned after the first
  HTTP 200 at :307), so the stable minted id is both the faithful mirror and
  the cache-friendly route; session-less anonymous requests (discovery,
  probes) still mint one id per completion. The relay validates that session
  identity against the client's own format: raw orchestration ULIDs and
  requests with no session identity are refused (live-verified 2026-10-18), so
  the caller's real ULID never goes on the anonymous wire; keyed Zen requests
  still mirror the run's real session id when present (and omit the headers
  when absent), byte-identical to the pre-patch wire. Anonymous requests must
  `stream: true` **and** declare a tool named `read`: the free-tier branch
  rejects credential-less completions whose `tools` lack it (name-only check;
  schema content ignored — live-verified 2026-10-18: `read` alone suffices,
  `bash`/`edit`/`glob`/`grep`/`write` do not unlock it, extras are tolerated,
  and the title prompt is accepted only on tool-less requests). Concerto
  mirrors the client with `ensure_anonymous_read_tool` in
  `crates/providers/src/openai.rs` — appended to the caller's declarations,
  never duplicating one. There is **no** tool rewriting: the caller's
  **real** tool declarations go on the wire. The identity plumbing lives in
  `crates/providers/src/opencode.rs` (`per_request_headers`,
  `mint_wire_session_id`) and
  `crates/providers/src/openai.rs`
  (`stream_completion_with_extra_headers`); `crates/core/src/executor.rs`
  `resolve_wire_builtin` still maps `bash`→`shell` and `read`/`edit`→`filesystem`
  so a model that emits opencode's builtin names executes real tools — **never a
  general alias mechanism, keep it exactly that small**. Anonymous fail-open
  exists **only** for provider type `opencode` (Zen); `opencode-free` (Go relay)
  stays fail-closed `CredentialMissing`. An anonymous **429** is an **ordinary
  rate limit**, not special free-tier gating: the Zen relay maps every
  `RateLimitError`/`FreeUsageLimitError`/`GoUsageLimitError`/
  `BlackUsageLimitError` to a plain `429` with a `Retry-After` header and an
  `{type:"error",error:{type:<Class>,message}}` body. On the anonymous tier it
  is a **shared, IP-keyed daily bucket** — free models with no explicit
  per-model `rateLimit` share one bucket per IP (TTL/`Retry-After` = seconds
  to the next UTC midnight) — so there is **no per-model quota**: it flows
  through the existing generic retryable `ProviderError::RateLimit
  { retry_after }` and the single-agent loop retries it with backoff, honoring
  `Retry-After`; the **403** (refused request) and **410** deprecated-model
  verdicts stay terminal `ProviderError::FreeTierRefused`.
  The free roster itself churns; `OPENCODE_ZEN_FREE_KNOWN`
  (`crates/providers/src/provider_defs.rs`) holds the last hand-verified set
  and live discovery (`GET /zen/v1/models`) covers the rest.

## Project settings and trust (ADR-88)

Use `concerto_config::load_config` for effective settings and
`load_global_config` for global edits. Project permissions are scoped to
the canonical root and exact `.concerto.toml` revision. An operator reviews
and explicitly approves guarded settings with `workspace trust`. Never grant
trust automatically on behalf of a repo. Keep generic settings saves under
the configuration lock, separate project data from global profiles, and
recheck cached configuration with `project_trust::verify_for_run` before
accepting prompts. An unapproved project must never choose a provider,
enable tools or increase the user's spend cap.

## Provider history and runtime outcomes (ADR-87)

Root single-agent and coordinator dispatch turns are persisted separately from
rendered UI summaries. Keep original assistant calls, reasoning/native replay
and completed tool results; never replace them with a synthetic assistant
summary or duplicate aggregate usage. Runtime verification and stop reasons are
labeled system observations with no usage. `provider_transcript.rs` bounds
cleanup independently of generation cancellation. Context assembly adds
request-only unknown-outcome responses for interrupted calls: never treat them
as executed evidence or automatically rerun a historical call. Specialist and
supervised-child histories are stored separately from root history. Restored
specialist prompts are bounded at 512 messages; durable rows are not pruned.
Each runner attempt owns fresh produced-message/usage state, preserving only
the intended seed. Account for every completed request before repair parsing,
including paid repair requests; retain each message's own usage on disk.

Runtime `recording_integrity` covers the session event log and display
transcript, independently of task completion. Missing health is unknown, never
complete. Recorders save `RecordingFinished` directly to the session store,
outside their bounded queues; failures also reach runtime output and rendered
summaries without changing canonical provider messages. Keep session filtering
before enqueue and queue close before final drain. A zero drop count from the
CLI's separate event export does not certify either runtime recorder. Provider
history, spend and policy-audit writes are outside this recording status.

## Key entrypoints (start reading here)
- Interactive application: `crates/orchestrator/src/conversation.rs` — shared
  controller for TUI and desktop (ADR-84). Put conversation submission,
  session preparation, follow-up delivery, cancellation and settlement fixes
  here; frontend adapters own presentation, not separate execution lifecycles.
- Single-agent loop: `crates/orchestrator/src/agent_loop.rs`
- Supervised agent-process (ADR-60 S5): `crates/orchestrator/src/gate_proxy.rs` (agent-process facade), `crates/orchestrator/src/supervisor.rs` (Completed semantics, ADR-60 S5)
- Multi-agent coordinator: `crates/orchestrator/src/coordinator.rs`
- Evidence spine — dispatch consults evidence (no separate scheduler module):
  `crates/orchestrator/src/coordinator.rs` decision loop cites
  `supporting_evidence_ids`; snapshot digest via `workspace_snapshot.rs`.
  Advisory, not a dispatch gate (pre-smoke review 2026-09-07).
- Evidence spine — DesignDoc verifier: `crates/orchestrator/src/design_doc_verifier.rs` (deterministic lifecycle Proposed→Verified/Active|Quarantined|Skipped)
- Evidence spine — workspace snapshot: `crates/orchestrator/src/workspace_snapshot.rs` (readiness barrier, inventory)
- Evidence spine — tool facts: `crates/orchestrator/src/tool_facts.rs` (hot-path fact writer with agent attribution)
- Evidence spine — read cache: `crates/orchestrator/src/read_cache.rs` (safe read dedupe + action digest)
- Evidence spine — resume: `crates/orchestrator/src/resume.rs` (continuation restores state at whiteboard cursor)
- Evidence spine — resource facts store: `crates/sessions/src/resource_facts.rs` (derived `resource_facts` table, migrations 029–031)
- Provider abstraction + factory: `crates/core/src/traits/provider.rs`, `crates/providers/src/factory.rs`
- Tool execution safety: `crates/tools/src/virtual_fs.rs` (`VirtualFs`), `crates/core/src/policy.rs`
- Plugin provider execution: `crates/plugins/src/provider_host.rs` (`PluginBackedProvider`)
- Plugin memory adapter execution: `crates/plugins/src/memory_adapter_host.rs` (`PluginBackedVectorStore`)
- Generic WASM dispatch: `crates/plugins/src/active_plugin.rs` (`call_json_export`)
- Plugin manager (load, create, collect): `crates/plugins/src/manager.rs`
- Guest SDK macros: `crates/plugin-sdk/src/lib.rs` (`plugin_entry!`, `plugin_entry_provider!`, `plugin_entry_adapter!`)
- Skill discovery/loading: `crates/skills/src/manager.rs` (`SkillManager`), `crates/skills/src/lib.rs`
- MCP stdio client: `crates/mcp/src/client.rs` (`McpClient`); runtime manager: `crates/mcp/src/manager.rs` (`McpManager`); tool bridge: `crates/mcp/src/tool_bridge.rs`
- Skill injection into prompts: `crates/orchestrator/src/skills_context.rs` (`SkillsContext`)
- App roots: `crates/desktop/src/app.rs` (Iced), `crates/cli/src/` (ratatui)
- Headless one-shot CLI run: `crates/cli/src/dispatch/run.rs` (`concerto run`: prompt/JSON/exit-code contract, `--approvals`, `--timeout`, observability flags `--run-id`/`--events-json`/`--report-path`)
- Event bus (everything flows through it): `crates/core/src/event.rs`

## Plugin system (WASM)
- Three plugin kinds: `ToolPlugin`, `ProviderPlugin`, `MemoryAdapterPlugin`.
- Each kind has a corresponding host-side wrapper and guest-side SDK macro.
- The ABI uses linear memory + scratch buffer + exported functions (`allocate`, `deallocate`, `call_tool`, `call_provider`, `call_adapter`).
- Plugins are loaded from configured `.wasm` files; MCP tools arrive from external stdio servers via `concerto-mcp` (see Skills & MCP below).
- Provider and memory-adapter plugins are auto-discovered at CLI startup via `PluginManager::collect_providers()` / `collect_memory_adapters()`. The single-agent loop uses the first discovered plugin-backed provider if configured.
- Integration tests in `crates/plugins/tests/integration.rs` cover WAT-compiled provider and adapter plugins end-to-end.

## Skills & MCP (ADR-43)
- Skills are local instruction packs (`skill.toml` or `SKILL.md` + resources) discovered by `SkillManager` (`crates/skills/`) and injected into prompts by `SkillsContext` (`crates/orchestrator/src/skills_context.rs`); they never execute code. Config: `[skills]` (`enabled` default **false**, `search_paths`, `auto_load`, `enabled_ids`, `max_chars`).
- MCP servers are stdio child processes (protocol pin `2025-11-25`, newline-delimited JSON-RPC — no `Content-Length` framing). Tools are namespaced `mcp:<server_id>:<tool_name>`, collision-checked on registration, and policy-gated like any tool: unmatched `mcp:*` → `RequireApproval` preset. `[mcp]` defaults to disabled; no secrets in TOML.
- Docs: `docs/skills.md`, `docs/mcp.md`. Desktop Settings → Skills/MCP are config-driven v1 (next-run semantics); CLI has `concerto extensions list`.

## LanceDB feature gate
LanceDB support was removed in pre-release cleanup; `SqliteVectorStore` is the only vector store.

## Where to learn more
- `README.md` (status, quick start), `CONTRIBUTING.md` (process), `SECURITY_BOUNDARIES.md`
- `docs/architecture.md`, `docs/crate-graph.md`, `docs/adrs/`, `ROADMAP.md`, `docs/STATUS.md`
- `TESTING.md` (automated checks + manual release verification sheet)
- CI: `.github/workflows/ci.yml` (GitHub Actions).
