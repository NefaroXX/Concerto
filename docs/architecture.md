# Concerto architecture

**Last source reconciliation: 2026-09-24.** The Cargo manifests and executable
code are authoritative when this overview and the implementation differ.

## System shape

Concerto is a 25-crate Rust workspace with shared execution services and three
frontends: native desktop, terminal UI, and HTTP API. `concerto-core` owns
cross-cutting contracts—events, IDs, provider/tool/policy traits, errors,
cancellation, and the tool executor—without depending on another workspace
crate.

```mermaid
flowchart TD
    UI["Desktop / CLI / API"] --> Runtime["Single-agent loop or Coordinator"]
    Runtime --> Provider["Provider + routing"]
    Runtime --> Executor["ToolExecutor + policy"]
    Runtime --> Memory["Project memory"]
    Executor --> Tools["Filesystem / shell"]
    Runtime --> Events["EventBus"]
    Events --> State["UI, audit, spend, replay, observability"]
```

The detailed internal dependency edges are maintained in
[crate-graph.md](crate-graph.md).

## Interaction modes

There is no routing control flow (ADR-71). Deterministic `route()` and the
keyword corpora were removed from `concerto-core`; `core/src/intent.rs` keeps
only the vocabulary types the workspace still speaks. Every non-empty run
enters the unified agent loop, and the run's permission envelope is derived at
runtime, not from a routed outcome:

- **ReadOnly** — task-level prohibitions (`negation_override`), unresolved
  `AskUser` ambiguity, and gate denials. No grants; the policy engine denies
  writes. This is an outcome of the intent gate, not a route class.
- **Acting** — everything else under full local agency
  (`auth.set_read_only(false)` in `runtime_runner.rs`). Grants hold exactly as
  confirmed; writes stay governed by the policy engine and the approval sink,
  never by a branch.

Chat is what the loop does when the model uses no tools (≈ one text-only call
in cost, zero forks); the requested outcome is a non-binding flavor hint that
selects the system prompt (`system_prompt_for(RequestedOutcome)`) and is
logged, never a code-path branch. The Coordinator owns the run shape:
`coordinator.rs::decide_run_shape` treats the outcome hint as "an input, not a
verdict," and the chosen shape (Plan/Execute) is recorded per run
(`record_run_shape_decision`; `RunShapeContext` is session context, not a
dispatch gate). With multi-agent disabled, `AgentLoop` owns the run. With it
enabled, the Coordinator decides — including which runs stay planning-only.

## Single-agent execution

`AgentLoop` sends messages and tool schemas to an `LlmProvider`, consumes the
stream, normalizes tool calls, evaluates each through `ToolExecutor`, returns
results to the model, and continues within configured budgets. It includes:

- context/token budget management;
- repeated tool-call cycle detection;
- cancellation tokens through async operations;
- configurable, cancellation-aware provider retry/backoff for transient failures;
- recoverable tool-error feedback;
- bounded autonomous continuation and non-convergence detection;
- blocked/partial outcomes that preserve useful progress.

## Multi-agent execution

The Coordinator plans a DAG of specialist subtasks. A task becomes ready only
after blocking dependencies complete; independent ready tasks may be dispatched
together. This prevents Reviewer or Validator from evaluating an implementation
that has not been produced.

The specialist registry contains Architect, Researcher, Coder, Reviewer, and
Validator. Only Coder receives write-capable tools. Directed collaboration
rules describe supervision, context, reporting, and design ownership; they are
configured through `MultiAgentConfig.relationships` and validated by
`RelationshipManager`.

Provider/model assignments are per role. Concerto uses objective compatibility
metadata—most importantly tool-call support for Researcher, Coder, and
Validator—not subjective capability tiers. Assignments are explicit only: the
runtime never searches or selects models by cost, and an unassigned role takes
the first capability-compatible configured profile in configuration order. All
roles share the session spend tracker.

The runtime topology is configuration-driven (ADR-35 phase 4): the Coordinator
plus every non-disabled built-in specialist and custom agent
(`CustomAgentConfig.disabled`) are the roles that get provider/model
resolution, in deterministic order (coordinator, built-ins, then custom
agents). Tool-calling routing follows the same topology: unconfigured
specialists keep the legacy Researcher/Coder/Validator requirement,
write/execute capabilities opt a built-in in, and custom agents opt in on any
capability; read-only capabilities never force a tool-calling model. The
Validator's eval engine is gated on `AgentCapabilities.eval` (default enabled,
including for configs written before the field existed).

Subtask failures are classified as `Recoverable` (retry same agent),
`LimitReached` (retries exhausted, or provider/model-specific hard failure:
auth, context overflow, no-affordable-model), or `NonRecoverable` (cancellation,
structural). `LimitReached` walks a ladder with two independent axes — the agent
axis is consulted *before* provider escalation:

1. The same agent re-dispatched on the global default model (same bound
   provider, no provider or agent change) — ADR-42 tier 1.
2. **Agent-axis takeover** — a same-stage peer first, then any agent whose
   effective coverage (own stage ∪ configured `can_cover`) includes the target
   stage. The failing agent is never its own candidate. ADR-74.
3. Default-provider re-target — ADR-45 tier 1b.
4. Coordinator self-execution, only for subtasks with no expected file artifact
   and only on roster exhaustion — ADR-45 tier 2, gated by the ADR-74
   `delegation-required` guard.

A successful takeover returns immediately and publishes a ladder note; a failed
or unattributable takeover publishes a note and the ladder continues. The run
then exits gracefully with a partial/checkpoint outcome.

Note that ADR-74 **deliberately reverses** the earlier invariant that hard
failures never reassign to another agent: a same-stage peer is now the preferred
takeover target rather than a forbidden one. Tier numbering is otherwise
unchanged. See ADR-42, ADR-45, and ADR-74.

### Evidence spine (ADR-65)

The whiteboard log is the append-only evidence chain. Every completed command
appends a `ToolExecuted` fact (agent attribution, tool + canonical args,
affected paths, success/failure, content hashes). `WorkspaceSnapshot` facts
bootstrap existing projects before planning. A derived `resource_facts` table
(migrations 029–031) provides the fast path for read deduplication: unchanged
files are served from cache with a `served_from` fact, avoiding redundant
disk reads.

Dispatch authority belongs to the Coordinator (ADR-35 amendment
2026-09-05): no compiled scheduler or planner governs dispatch. The
Coordinator decides through the policy-gated `call_specialist` tool, working
from the roster injected into its prompt and the session's recorded evidence;
every dispatch appends an evidence-backed `Decision` event. A deterministic
DesignDoc verifier (`design_doc_verifier.rs`) resolves proposed-file intents
against the snapshot and `resource_facts`, quarantining hallucinated docs —
an optional policy-gated check, never a mandatory stage.
Continuation restores state at the whiteboard cursor (`resume.rs`, checkpoint
schema v4) and never dispatches architect/researcher without a recorded,
evidence-backed decision. Vectors stay strictly derived (aggregate-only
consolidation, correct with vector memory disabled).

See [Multi-agent Collaboration](agent-collaboration.md).

## Provider layer

`LlmProvider` defines provider identity, streaming completion, connection
testing, and model metadata. `concerto-providers` implements a config-first
factory (`factory.rs`) covering OpenAI, Anthropic, Google, OpenRouter, Ollama,
NVIDIA NIM, OpenCode Zen, OpenCode Zen (Go relay), and a catalog of
OpenAI-compatible providers (DeepSeek, Groq, Together, Mistral, xAI, Fireworks,
Cerebras, Cohere, DeepInfra, Perplexity, SambaNova, DashScope, Moonshot, Zhipu,
Novita). It also
owns OpenAI-compatible protocol normalization, token metering, retry wrapping,
provider construction, model profiles, and routing.

The `opencode` provider type (Zen) also supports an **anonymous free tier**:
with no credential it sends the relay's `public` sentinel and presents exactly
the identity the real OpenCode client presents — an `opencode/*` User-Agent,
one minted `ses_` wire session id per run (stable for that caller session)
mirrored under `x-opencode-session`/`x-opencode-session-id` (the caller's real
ULID never goes on the wire; the real client also sends one stable `sessionID`
per session, and the relay uses that header for sticky provider selection), a
fresh per-request `x-opencode-request`, a construction-time
`x-opencode-client` surface, and `stream: true`. The caller's real tool
declarations go on the wire; `resolve_wire_builtin` maps any opencode builtin
name a model emits (`bash`/`read`/`edit`) onto the native
`shell`/`filesystem` tools.
`OPENCODE_ZEN_FREE_KNOWN` (`beam-free`, `big-pickle`, `cat-jam-free`,
`deepseek-v4.1-flash-free`, `glm-5.3-flash-free`) is the hand-verified usable
set (roster probed 2026-10-18, `deepseek-v4.1-flash-free` re-verified
2026-10-19), and the live catalog is volatile (several zero-priced
ids answer 410/400 upstream), so catalog drift is expected, not a code bug. An
anonymous *refusal* (403 refused request / 410 deprecated model) surfaces as
non-retryable `ProviderError::FreeTierRefused` and preserves the relay body; an
anonymous `429`, by contrast, is an ordinary rate limit: the relay maps every
`RateLimitError`/`FreeUsageLimitError`/`GoUsageLimitError`/`BlackUsageLimitError`
to a plain `429` with a `Retry-After` header, and on the anonymous tier it is a
**shared, IP-keyed daily bucket** (free models with no explicit per-model
`rateLimit` share one bucket per IP; TTL = seconds to the next UTC midnight),
so there is **no per-model quota**. It flows through the existing generic
retryable `ProviderError::RateLimit { retry_after }`, which honors
`Retry-After`. `opencode-free` (Go) and all other providers remain
credential-required, and the paid `opencode` path is unchanged.

The selected provider and model form a pair. Explicit session/role selection
is authoritative; there is no automatic cost- or capability-based model
selection (assignment is explicit only), and fallback routing operates only
where no authoritative pair can be used. An unassigned role resolves to the
first capability-compatible configured profile in configuration order. See
[models.md](models.md).

## Tool, policy, and filesystem layers

`ToolExecutor` looks up a registered tool, builds a `PolicyAction`, evaluates
policy/spend constraints, requests approval when needed, and emits events around
execution. The current desktop/CLI coding registry contains `filesystem` and
`shell`.

`SimplePolicyEngine` evaluates configured rules in order; the first match wins,
and the engine denies unmatched calls. The desktop explicitly installs an
allow-all rule for expert/no-rules mode so an empty configuration remains
functional. `ShellTool` still applies its own hard denylist before any allow-all
configuration. See [policy-rules.md](policy-rules.md) and
[Security Boundaries](../SECURITY_BOUNDARIES.md).

`VirtualFs` stages filesystem changes for review (the human review chains) and
supplies diffs. Agent `filesystem` writes happen on disk at execution time.
The loop probes for Git history at startup and leaves existing edits in
place. Explicit Git stash checkpoints capture tracked changes at the worktree
root. Restoration applies the captured object with its staged state and
retains the stash. Untracked files require a different recovery method.
Keep independent backups.

## Shell execution

`concerto-config` owns shell profiles and host discovery. ADR-30 defines one
canonical selected profile for the primary consumer—the agent shell tool—and
for validation and the integrated terminal. Profiles store executable,
arguments, environment additions, working-directory behavior, and availability.

Only detected host shells and explicit user profiles are presented. The
separate `concerto-shell` crate implements the foundation of a typed AI-native
command runtime, but it is not yet the desktop terminal runtime. See
[shell-profiles.md](shell-profiles.md) and
[custom-ai-shell-plan.md](custom-ai-shell-plan.md).

## State, audit, and spending

`concerto-sessions` owns SQLite session persistence, migrations, audit records,
replay, and spend types. Runtime calls and policy checks share the same
`concerto-core::SpendTracker` implementation (re-exported by sessions), avoiding
independent multi-agent accounting.

Typed events flow through `EventBus`. Desktop/CLI state, audit persistence,
tool logs, spend displays, replay, and optional observability subscribers derive
from those events. Delivery is in-process; it is not a durable message broker.

## Memory

Memory is layered:

- **Short-term (session) memory** — per-session context assembled by
  `ContextEngine` within the token budget, with overflow handled by
  `NoOpOverflowStrategy` (ADR-67: one ContextEngine owns all budget pools).
  `SummarizeOldest` also exists in `crates/memory/src/short_term.rs` as a
  tested summarise-then-slide strategy, but it is opt-in and not wired into the
  production path, so `NoOpOverflowStrategy` remains the default.
- **Long-term (project) memory** — the active retrieval path:

  1. walk the selected project and filter supported files;
  2. create line-based chunks for recognized code/text and sliding-window chunks
     for other text;
  3. produce local BGE small embeddings through `fastembed` (first use may
     download model data);
  4. store chunks, embeddings, and FTS data in SQLite;
  5. combine vector and FTS5 results with reciprocal-rank fusion;
  6. isolate queries by project and refresh changed files via `notify`.

- **Global memory** — `GlobalMemoryStore` (`crates/memory/src/global.rs`) is a
  separate SQLite database scoped by `user_id_hash`, storing cross-project notes
  and preferences with plain-string (`LIKE`) retrieval. It is fail-soft and does
  not use embeddings or FTS.

Tree-sitter is used for AST-aware chunking in supported languages (Rust,
Python, Go, TypeScript), with line-based and sliding-window fallbacks for other
content. SQLite is the vector store. Embedding failures can leave FTS-only/zero-vector
entries rather than silently calling a cloud embedding provider.

## Frontends

Desktop and TUI are presentation adapters over the shared interactive
application in `concerto-orchestrator::conversation` ([ADR-84](adrs/ADR-84-shared-conversation-application.md)).
It owns submission, session preparation, follow-ups, cancellation and
completion/checkpoint state. Both always converse with the coordinator, which
can answer or do work without an execution-mode switch.

- **Desktop (`concerto-desktop`):** Iced views for Chat, Agents, Memory, Tool
  Log, Diff, Terminal, and Settings; recent sessions and session spend
  (status-bar chip, Spend Log modal) live in Chat. Async work is bridged into
  Iced messages/subscriptions.
- **CLI (`concerto-cli`):** `ratatui` presentation with setup, chat,
  approvals and diffs; headless commands retain explicit execution modes.
- **API (`concerto-api-server`):** Axum sessions/tasks/SSE surface with shared
  API types, authentication rules, and optional OpenAPI docs.
- **Top-level (`concerto`):** desktop by default and CLI behind its feature.

## Plugins

`concerto-plugins` loads WASM modules with wasmtime, validates manifests,
tracks lifecycle/capabilities, and bridges executable tool descriptors into the
tool registry. `concerto-plugin-sdk` is the guest-side `no_std` interface.

Current boundaries:

- Tool, provider, and memory-adapter plugins all execute. `PluginBackedProvider`
  and `PluginBackedVectorStore` are the host-side wrappers; the `completion`
  host function routes through the configured LLM provider.
- The workspace crates `test-plugin-wasm`, `test-provider-plugin-wasm`,
  `test-adapter-plugin-wasm`, and `test-dialect-plugin-wasm` are the
  example/end-to-end test plugins, one per plugin kind.
- Fuel, size, time, and capability constraints reduce risk but are not complete
  OS-level isolation.
- `SandboxProfile::Containerized` **is** implemented and enforced on
  Linux/macOS (ADR-72): opt-in `docker`/`podman` `PATH` detection, a
  fail-closed policy admission gate, and shell invocations routed through
  `<runtime> run` with a required `CommandRouting::Containerized` producer
  marker. It is not a plugin sandbox — plugins still run under WASM capability
  limits — and it is unsupported on Windows, where it fails closed. Selection
  is programmatic only; there is no user-facing config key yet.

## Skills and MCP extensions

Two extension crates (ADR-43) add instruction packs and external tool servers
without new agent loops:

- **Skills (`concerto-skills`):** local filesystem packs (`skill.toml` or
  `SKILL.md` + resources) discovered and parsed by `SkillManager`. They never
  execute code; `SkillsContext` (`crates/orchestrator/src/skills_context.rs`)
  formats the enabled packs into one budgeted, truncation-marked markdown
  section injected into every prompt path (single-agent `PromptBuilder` and
  coordinator specialist assembly). See [skills.md](skills.md).
- **MCP client (`concerto-mcp`):** stdio-only JSON-RPC client
  (protocol pin `2025-11-25`, newline-delimited framing) that spawns each
  configured server as a child process and bridges its tools into the shared
  registry as `mcp:<server_id>:<tool_name>`. `McpManager` is runtime-owned and
  registers collision-checked tools through the normal `ToolExecutor`, so
  policy, spend, audit, and events apply; unmatched `mcp:*` tools default to
  `RequireApproval`. Server crash marks its tools unavailable and publishes
  `EventKind::McpServerStateChanged`. See [mcp.md](mcp.md).

Both are surfaced in the desktop Settings (Skills and MCP collapsible sections,
config-driven v1) and via the CLI's `concerto extensions list`.

## LSP and evaluation

`concerto-lsp` contains client/manager/tool abstractions and default server
configuration such as rust-analyzer. LSP tools (`GetHover`, `FindReferences`,
`RenameSymbol`, `GetDiagnostics`, `GetSemanticTokens`, `GetCodeActions`,
`ExecuteCodeAction`, `GetInlayHints`) are registered unconditionally in the
agent tool registry (`crates/orchestrator/src/runtime_runner.rs:1805-1812`, with
`GitTool` at line 1800), and the LSP server starts lazily on first use.

`concerto-eval` detects common project test runners and owns standard,
categorized, and multi-agent scenarios. `concerto-eval-runner` constructs the
runtime needed to execute those benchmarks. Evaluation results are evidence for
a specific task/environment, not proof of general correctness.

## Configuration and schema

`concerto-config` merges defaults, a platform global file, a project
`.concerto.toml`, and environment variables. It owns schema migration (current
version 8 — `[skills]` and `[mcp]` were added in v5 per ADR-43, v6 dropped the
retired `mode` key and the Build/Chat/Plan mode picker along with `[intent]`,
v7 added `[intent]` classifier keys, and v8 dropped those again once ADR-56
retired the classifier from the run hot path; the intent *gate* itself stays
always-on), keychain credential lookup, retry settings,
providers/models, multi-agent relationships, policy definitions, and shell
profiles.

Credentials are stored through the OS keychain. In automated tests, credential
access is selected explicitly per call via `CredentialStore::from_env()`,
which is environment-variable backed and touches no keyring — for example
`anthropic/api_key` becomes `CONCERTO_ANTHROPIC_API_KEY`. There is no global
test-mode switch: `CONCERTO_TEST_MODE=1` is documented for parity with CI but
is not read by any code.

## Known architectural gaps

- Recoverable runs are not yet durable enough to promise restart-and-resume
  across application process loss.
- Memory indexing uses hybrid SQLite FTS5 + vector retrieval with local
  embeddings and tree-sitter chunking; scale/quality measurements are still
  needed.
- LSP integration is maturing but still limited; provider and memory-adapter
  plugins are implemented. Container isolation is implemented for Linux/macOS
  command execution (ADR-72) but is not a plugin sandbox, is unsupported on
  Windows, and has no user-facing config key; the full AI-native shell remains
  incomplete.
- Model catalogues, prices, and provider protocols evolve and require ongoing
  live verification.
