# Desktop ↔ CLI Parity Plan

**Status: settings and configuration parity expanded 2026-10-03; checkpoint
runtime inspection added 2026-10-10; topology/evidence-reference views and TUI
navigation added 2026-10-16; memory/structured management validated 2026-10-18;
file/context and language workflows implemented 2026-10-18; shared conversation
lifecycle integrated 2026-10-28. PR #378 incorporates #357, #365 and #367,
retaining their inspection and editing capabilities on the shared controller.** The August R2–R4/P1–P7 checklist below is a
historical milestone, not proof of complete parity. [ADR-80](adrs/ADR-80-cli-settings-and-studio-parity.md)
corrects the former blanket exclusions. See [CLI settings reference](cli-settings.md).

## Objective

Desktop is a graphical wrapper around the same application behavior as the
TUI. Shared services alone are insufficient if each frontend separately owns
the user flow. Conversation lifecycle now lives in the shared
`ConversationController`: both adapters use the same submit, session, follow-up,
cancel and completion path. See [ADR-84](adrs/ADR-84-shared-conversation-application.md).

Parity applies to capabilities, settings, data and actions. Only graphical
presentation is exempt. A Studio layout does not exclude agent configuration;
a graph has textual data; desktop appearance preferences can be set from CLI.

The terminal and desktop both support [read-only questions and plans](cli-settings.md#inspection-and-planning).
An explicit `/ask`, `/read-only` or `/plan` selects the same restricted runner
used by headless inspection. The coordinator handles ordinary work turns.

## Implemented settings and management parity

| Desktop capability | CLI equivalent | Behavior |
|---|---|---|
| Shared settings | `config show/get/keys/set/unset/path` | Effective/global reads, global/project writes, TOML values, indexed records, file input, dry-run previews |
| Providers, default model, assignments, profiles | `providers add/remove/refresh`; `config set model_settings…` | Same provider routes and discovery; in-use removal requires reassignment |
| API keys | `credentials status/set/delete` | OS keychain; hidden prompt or stdin; values never accepted as arguments |
| Policies, order, time windows | `config set policy…` | Existing policy engine and approval boundaries |
| Retry, memory, context, spend | `config set retry…/memory…/context…/session_spend_cap_usd` | Same load-time validation and runtime readers |
| Shell profiles and selection | `shell list/test/select`; `config set shell_settings…` | Same canonical profile and argument vectors |
| Managed Bash | `shell managed install/remove/verify/export/import` | Existing service and integrity checks; import does not copy binaries |
| Skills settings and lifecycle | `config set skills…`; `extensions skills list/show/create/edit/remove/enable/disable` | Existing SkillManager; deletion keeps recoverable manifest backups |
| MCP configuration and CRUD | `config set mcp.enabled`; `extensions mcp list/show/add/set/remove/enable/disable` | Same server records; environment values redacted |
| MCP connection probe | `extensions mcp probe ID` | Explicit spawn/initialize/list/stop; bounded/cancellable; no saved switch changes |
| Plugins | `plugin installed/install/remove/revoke`; `plugin list` for grants; `config set plugins…` | Existing installer; replacement revokes stale grants; consent remains required |
| Project AGENTS.md | `config set project_context…` | Same injection and advisory nudge controls |
| Studio agent settings | `agents list/show/import/set/clone/remove` | Global canonical per-agent files; prompts, lifecycle, coverage, models and capability requests |
| Advisory blueprints | `blueprint list/show/select/import`; `config set orchestration.blueprint.inline…` | Same resolver; global only; Coordinator retains dispatch authority |
| Desktop theme and font size | `preferences show/set ui_theme/set ui_font_size` | Existing preference store and instance lock; effective next Desktop startup |
| CLI display | `config set display…` | Same flag/env precedence; CLI theme and desktop theme preferences are separate settings |
| Roots, audit, updates, observability | `config set project_roots/audit…/updates…/observability…` | Existing readers and startup/run semantics |
| Saved Coordinator runtime state | `sessions runtime ID [--view VIEW] [--json] [--limit N]`; TUI Esc → i | Same checkpoint reader, world model, decisions, diagnoses and suitability projection as Desktop; read-only database access alongside a running frontend |
| TUI quick settings | Scrolling selection | Memory, retention, retries, extensions, context, Git init, motion, title, theme, shell and update check; conversation execution has no single/multi-agent toggle |

Standard builds now include both frontends. Commands automatically select CLI
mode without a setup wizard or provider. CLI-only builds remain available via
`--no-default-features --features cli`. `--desktop` plus a CLI command is an error.

### Scope, validation and runtime semantics

- Reads default to the effective config; `--global` excludes project/env
  overrides. Writes default to global; `--project-scope` changes only the
  selected project's `.concerto.toml`. `--project DIR` selects the project.
- Roster, blueprint and legacy model pins remain global only. Agent commands
  write canonical agent files, never an ignored inline `custom_agents` array.
- Document edits preserve unrelated comments/keys, reject unknown new keys,
  validate through the existing load seam before writing, and replace files
  atomically. Agent reference cleanup uses one document edit. The existing
  multi-file roster save is not a transaction across all files: an OS write
  failure can still require recovery/retry.
- `--dry-run` returns redacted JSON and writes nothing. `--file` accepts one
  TOML value for multiline/structured settings. Numeric indexes address
  existing records; replace the full array or use lifecycle commands to add
  and remove records. `unset` restores defaults/inheritance.
- Changes generally apply to the next run; startup preferences apply after
  restart. Config writes cannot remotely control a running Desktop instance.
  Higher-priority project/env/startup flags can override saved values.
- Exposing config does not make unwired runtime knobs operational: scheduling
  concurrency limits remain a separate runtime issue. Agent capabilities are
  access requests, not policy grants. Policy and write gates remain authoritative.

## Portable interaction checklist

These capabilities are evaluated against current Desktop behavior. Presentation
differences do not exclude their underlying data or actions.

| Priority | Capability | Planned CLI acceptance |
|---|---|---|
| Done on current dev | Staged change review | TUI unified diff and accept/reject through the shared overlay; narrow-terminal checks |
| Shared application | Live conversation, steering, stop and resume | One controller and inbox; preserved checkpoint on follow-up; decisions remain coordinator-owned. Cross-process control requires a shared authenticated API. |
| Current Desktop behavior covered | Runtime Studio inspection | Desktop loads persisted snapshots on opening Runtime/Studio. CLI exposes the same checkpoint reader with topology, world model, decisions, evidence, diagnoses and suitability in text/JSON and selectable TUI views. `--event ID` and the TUI picker resolve full evidence records. Neither frontend exposes a separate continuously live inspector. |
| Validated | Rich memory explorer | `memory list/search/show/delete/reindex` plus graph/explain; TUI search, type filters, full details, confirmed deletion, refresh/re-index and bounded navigation through the shared memory service |
| Validated | Structured TUI editors | Hierarchical config/provider/policy/MCP and canonical-agent inspection; multiline strings and JSON edits, scope selection, validated saves, stale-draft rejection and discard confirmation. Roster membership and hidden environment edits use existing CLI lifecycle commands. |
| Implemented | Editor operations | `workspace list/read/search/context/write/delete`; revision-checked external-editor import; Rust diagnostics, hover, definition, completion and references; TUI file preview/filter and explicit context insertion. Existing TUI diff review handles agent changes. Text editing, replace, undo/redo and local editor navigation use the external-editor workflow. |
| Current Desktop behavior covered | Terminal workflow | Both current frontends use `concerto_shell::client::open` for the native audited console. CLI exposes interactive `shell`, `shell exec` and security settings; neither Desktop's current terminal nor CLI starts a PTY/system shell. Profile selection still configures agent execution separately. |

### File and context workflows (2026-10-18)

`workspace` commands use the shared filesystem executor, policy and audit path,
without provider setup. Complete UTF-8 reads return a revision; writes preserve
bytes and require either `--create` or the displayed `--expect REVISION`, plus
`--stdin --yes`. Deletes also require the revision and confirmation. Stale edits
are rejected before mutation; this is not a cross-process atomic compare-and-swap.
Files are limited to 1 MiB, selected context to 4 MiB/32 files, and literal search
to 1,000 matching lines. Truncation and failures are explicit. Writes materialize
through the existing VFS tool and do not promise automatic undo.

F1/Ctrl+P → Workspace files and context (command-mode `b`) opens the TUI file
browser. Enter opens directories or previews a file, `/` filters names, left/backspace
returns to the parent, and `a` inserts the previewed snapshot into the existing
chat draft. It never submits the draft. Previews/context are capped at 64 KiB;
combined drafts at 128 KiB. Escape cancels outstanding loads and ignores late results.

Rust language queries use the existing `LspClient` and an operation-owned
`rust-analyzer` process. Diagnostics wait for a publication and report `pending`
with a null diagnostic list if none arrives; missing tooling is an error.
Navigation positions are zero-based UTF-16 offsets. No query executes code actions
or applies LSP workspace edits. General text editing, find/replace and undo/redo
remain available through any external editor using the revision-checked export/import
workflow in [CLI settings reference](cli-settings.md#workspace-files-and-context).

### Evidence record inspection (2026-10-17)

`sessions runtime ID --event EVENT_ID [--json]` and the TUI evidence picker
resolve full durable log records through a shared, cancellable, session-scoped
lookup. Missing or foreign-session IDs are explicit empty results. Lookup does
not alter checkpoints, approvals, or verification state. The TUI cancels and
discards old results when the user navigates away. Validation includes scoped
reads, missing/malformed records, cancellation, payload/provenance preservation,
held-lock command execution, and narrow-terminal rendering. CI status is
recorded in the PR; the control comparison above describes the current Desktop contract.

### Runtime inspection navigation (2026-10-16)

The TUI now switches between seven views with Tab/Shift+Tab or 1–7, preserves
the selected view on refresh, and clamps paging/Home/End to the rendered report.
The complete saved task graph retains edge direction and saved statuses even
when `--limit` restricts history. Evidence references preserve fact grounding,
contradictions and decision citations without claiming to load full events.
Tests cover graph-only checkpoints, filtering/limits, cached view switching,
late load results, process commands alongside a held frontend lock, and render
bounds at 24×8–120×40. This branch's build/test/lint validation is tracked in its
PR; the local implementation environment has no Rust toolchain.

### Runtime inspection validation (2026-10-10)

Focused coverage exercises checkpoint projection, malformed/missing state,
cancellation, immutable database reads (including encrypted storage), command
routing/JSON/filtering while another frontend holds the instance lock, stale
TUI result disposal, keyboard navigation and rendering at 24×8–120×40.
The implementation environment lacks Rust; build/test/lint results must be
confirmed by PR CI before merging. Earlier validation below applies only to
the October 3 branch, not to this change.

### Regression checks

Config tests cover comments, invalid/unknown edits without writes, scope and
inheritance, dry runs, indexed records, authoritative roster files and redaction.
Process tests cover fresh installs, agents, MCP CRUD and a real stdio handshake,
skill-pack lifecycle and recoverable deletion, providers, blueprints and desktop
preferences. TUI selection rendering is checked at 24×8, 40×12, 80×24 and 120×40.
Launcher routing skips startup-option values. Formatting, tests and Clippy are
required before handoff.

Branch validation on 2026-10-03: formatting, workspace Clippy with warnings
denied, dependency checks and 5,052 workspace unit/integration/doc tests passed
(12 existing ignores). One unchanged Linux CPU-watchdog test was excluded after
also failing in isolation: this sandbox's process IDs differ from `/proc` IDs,
preventing its process-group accounting. A live TUI smoke check covered settings
navigation, persistence and clean exit.

---

## ✓ Achieved (from Issue #58 work)

| Item | Status | Notes |
|------|--------|-------|
| CLI uses `ProjectSessionManager` | Done | Both frontends resolve sessions through the same path |
| Structured `Vec<Message>` history | Done | No more text-flattening / MAX_HISTORY_TURNS |
| Shared `ServicesBuilder` / `RequestBuilder` | Done | Single construction path for both frontends |
| Unified `ContextOverflowStrategy` trait | Done | Core trait, `SummarizeOldest` wired in `runtime_runner` |
| CLI `conversation_history` field removed | Done | No unbounded in-memory history cache |

---

## Regressions to Fix (shared, both frontends affected)

| # | Item | Status | File(s) |
|---|------|--------|---------|
| R1 | Token-budget-aware context cap replacing deleted `history_limit` | Deferred — handled on a separate branch; not duplicated here | `orchestrator/session_manager.rs` |
| R2 | `ProviderSummarizer` cancellation leak (fresh `CancellationToken` instead of run's) | Done — `ProviderSummarizer::new` accepts the run's token | `orchestrator/services/summarizer.rs:42-44` |
| R3 | Integration test asserting convergent request-building path | Done | `orchestrator/tests/parity.rs` |
| R4 | CI grep-check: fail if frontend crates contain `Vec<Message>` field or `MAX_HISTORY` constant outside display code | Done | Former self-hosted CI (grep-check not carried into `.github/workflows/ci.yml`) |

---

## Portable Features (CLI should have these)

### P1 — Event rendering (CLI ignores events Desktop shows)

| Event | Desktop | CLI | Source |
|-------|---------|-----|--------|
| `AgentThought` | In chat | Done — rendered in `event_line()` | `cli/src/app.rs:1139` |
| `ShellOutputChunk` | In chat | Done | `cli/src/app.rs:1170` |
| `SubTaskCreated` | Agent activity inline | Done | `cli/src/app.rs:1140` |
| `SubTaskCompleted` | Agent activity inline | Done | `cli/src/app.rs:1143` |
| `SubTaskFailed` | Agent activity inline | Done | `cli/src/app.rs:1155` |
| `SpendUpdated` | Live cost display | Done | `cli/src/app.rs:1175` |
| `IndexingCompleted` | Shown | Done | `cli/src/app.rs:1190` |
| `SessionSaved` | Shown | Done | `cli/src/app.rs:1198` |

**File**: `crates/cli/src/app.rs` — function `event_line()` (line 1530)

### P2 — Session list / resume screen

Done — `Screen::Sessions` variant (`crates/cli/src/app.rs:683`) loads the
session list and resumes on Enter (key handling at `:634`).

### P3 — Provider/model inline picker

Done — `SettingsField::Provider` cycles configured providers
(`crates/cli/src/app.rs:70`, applied at `:923`).

### P4 — Agent model assignments in settings

Done — `Screen::AgentAssignments` (`crates/cli/src/app.rs:760`, key handling at
`:636`).

### P5 — Tool log modal overlay

Done — `Screen::ToolLog` (`crates/cli/src/app.rs:688`, key handling at `:635`)
using the same centered-overlay pattern as `draw_approval_modal()`
(`crates/cli/src/ui.rs:328`).

### P6 — Memory status in status bar

Done — `draw_status_bar()` renders a `mem: N` chunk count when memory is
populated (`crates/cli/src/ui.rs:239`, `:250`).

### P7 — Project directory switching

Done — `switch_project()` (`crates/cli/src/app.rs:229`) plus the interactive
project picker invoked from the status screen (`:654`).

---

## Presentation differences (historical exclusions corrected)

| Feature | Reason |
|---------|--------|
| `AgentGraph` canvas | Canvas layout is graphical; topology/status data remains portable |
| `DiffViewer` side-by-side layout | Unified terminal diffs and review actions implemented |
| `Terminal` panel | Both frontends use the native audited console; profile/environment configuration remains portable |
| `OrchestrationStudio` layout | Agent/blueprint commands and persisted runtime inspection implemented |
| `Editor` layout | File/context/search and Rust language queries implemented; external editors supply text editing and undo/redo |
| Dashboard CSV export (removed) | Dropped with the Dashboard page (ADR-41): CSV export no longer exists in the desktop UI, so file export is CLI shell piping — the original parity note now describes reality |
| Theme switching / font size | Both configurable in CLI; desktop font size affects Desktop |
| Screenshot capture | Not applicable to terminal |
| Toast notifications | Popup layout differs; warnings and completion notices remain portable |
| Circuit tick animation | Visual animation — not applicable |
| In-chat code block copy button | Not applicable to TUI |

---

## Historical August execution order

All steps are merged on `dev` except R1, which is tracked on a separate branch:

1. **R2** — Cancellation leak fixed
2. **R3** — Integration test added
3. **R4** — CI tripwire added
4. **P1** — Event rendering
5. **P2** — Session list/resume screen
6. **P3** — Provider picker
7. **P4** — Agent model assignments
8. **P5** — Tool log modal
9. **P6** — Memory status
10. **P7** — Project dir switching

---

## Notes

- R1 (token-budget-aware context cap) is being addressed on a separate branch
  and is not duplicated here. Once parity is properly set up, fixing R1 will
  benefit both frontends simultaneously.
- All changes in this plan must preserve `cargo test --workspace` passing.
- Every complete step gets its own atomic commit.
