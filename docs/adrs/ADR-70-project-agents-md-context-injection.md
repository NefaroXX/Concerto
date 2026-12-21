# ADR-70: Project AGENTS.md context injection

**Status:** Accepted. Amended on 2026-12-21 for bounded input and inspection.

Composes with [ADR-43](./ADR-43-skills-mcp-and-extension-manager.md) (skills
are local instruction packs injected into prompts) and the custom-ai-shell
plan's OS/shell identity card (`docs/custom-ai-shell-plan.md`, Phase C),
which defines the environment-card slot that AGENTS.md precedes. Supersedes:
none.

**Date:** 2026-09-20

**Deciders:** Concerto architecture + maintainer direction

## Context

The AGENTS.md convention (a per-repository instruction file, plus a
user-global one) is the de-facto way real projects, teams, and users
communicate durable working rules to AI agents. Concerto ignores both files
today:

- Skills ([ADR-43](./ADR-43-skills-mcp-and-extension-manager.md)) cover
  reusable, versioned instruction packs, but they are opt-in artefacts —
  nothing reads a project's `AGENTS.md` at run time, so the most common
  carrier of team conventions never reaches the model.
- The single-agent `PromptBuilder` and the coordinator dispatch assembly have
  different assembly code paths, so any new context section must be wired into
  **both** to keep prompts consistent.

Requirements distilled from the lived convention:

1. **Both sources.** The user-global AGENTS.md (platform config dir) and the
   project's `<root>/AGENTS.md` must both be readable and injected.
2. **Deterministic precedence.** On conflict the project file wins; the prompt
   must say so explicitly rather than silently concatenating.
3. **Bounded.** The assembled section must fit a single UTF-8 byte budget.
   Label shortened files explicitly and bound the work before formatting.
4. **Failure handling.** An unreadable source must have a defined result.
   Work mode preserves available instructions. Inspection stops before
   contacting a provider.
5. **Explicit opt-in.** AGENTS.md content is injected into every prompt of a
   run; reading a user's files into every conversation should not happen by
   default.

## Decision

Ship project AGENTS.md context injection as a run-scoped orchestrator feature,
gated on an explicit `[project_context]` config section (ADR-70 — additive
serde-default only, no schema migration).

### 1. Two sources, project-over-global, both named

`ProjectContext` reads the user-global `AGENTS.md` — from
`ProjectContextConfig.global_path`, or the platform default
`~/.config/concerto/AGENTS.md` (POSIX) / `%APPDATA%\concerto\AGENTS.md`
(Windows) via `default_global_agents_path` — plus the per-project
`<root>/AGENTS.md`. When both are present the injected section names both
sources (`### <path>` headings, global first) and emits a precedence line:
"the project AGENTS.md overrides the global AGENTS.md on conflict."

Resolve an explicit global path as an absolute path or expand a leading
`~/` from the user's home directory. Reject other relative paths. A project
folder named `~` must never supply the user's global instructions.

### 2. Bounded regular files and a shared byte budget

Each input must be a regular file. Reject symbolic links and Windows
reparse points at the final component. Read at most `max_bytes + 1` bytes
per file. The extra byte distinguishes a full file from a prefix. Reject
binary or malformed input in the retained prefix. Drop incomplete UTF-8
at the cut point.

Reserve space for headings, paths and precedence. Divide the rest evenly
and return unused bytes from shorter sources to longer ones. Mark shortened
content within its share. A budget too small for the framing and markers
produces an error and an empty section. The default is 32 KiB for the
entire section (`DEFAULT_PROJECT_CONTEXT_MAX_BYTES`).

### 3. Run-scoped: one instance per run, one refresh, cheap reads

`ProjectContext` needs the run's project dir, so the runtime
(`run_shared_agent`) constructs one instance per run from
`services.config.project_context` and `req.project_dir` and calls `refresh()`
once at startup. `section()` just clones a pre-formatted `String`; no
filesystem work happens in the prompt hot path. This is deliberately
different from the process-scoped `SkillsContext` (ADR-43) — the desktop UI
refresh story does not apply to AGENTS.md.

### 4. Failures

- A missing or empty file silently clears that source.
- On an error, retain that source's last good contents, if any, and update
  the other source independently. Work mode warns and continues with the
  available section. Read-only and planning runs return an error before
  inference. No contents are retained between runs.
- A disabled configuration performs no instruction file I/O.

### 5. Opt-in config, validated at load time

`[project_context]` defaults off (`enabled = false`). Load-time validation
requires `update_frequency` greater than zero and `max_bytes` between 1
and 1,048,576 inclusive.

### 6. Coordinator maintenance nudge (advisory, never a file write)

The coordinator only suggests maintenance when `auto_update_agents_md = true`,
both reads succeeded and the project file fits in full.
Its decision loop injects `PROJECT_CONTEXT_NUDGE`, a bounded
user message before the dispatch request — every `update_frequency`-th
(decision-loop) dispatch (default 1 = every dispatch). The nudge is text
only: it points the orchestrated agent at the policy-gated filesystem tool to
refresh a stale AGENTS.md. The coordinator itself never edits AGENTS.md.

### 7. Wire points: both prompt paths, same ordering

The section is injected **between the skills section and the environment
card** in both assemblies so prompt order is identical everywhere:

- Single-agent: `PromptBuilder::with_project_context` (`prompts.rs`),
  threaded from `execute_agent_loop` via `run_shared_agent`.
- Multi-agent: `CoordinatorAgent::with_project_context` (`coordinator.rs`),
  threaded from `run_multi_agent` via `run_shared_agent`, rendered in
  `render_dispatch_system_prompt` between the skills section and the
  environment card.

## Consequences

- **Consistent prompt anatomy.** Skills → project AGENTS.md → OS/shell
  identity card holds across single-agent and coordinator paths, so the model
  sees project rules in the same position regardless of dispatch mode.
- **Opt-in privacy.** Enabled instructions become provider input.
  Review them independently from project configuration.
- **Bounded bytes.** The shared default of 32 KiB includes formatting
  and truncation markers. Token counts depend on the model.
- **Desktop controls.** Settings includes activation and reminder toggles.
  Advanced settings exposes the shared byte limit and reminder cadence.

## Acceptance criteria

- **C1** — With `[project_context] enabled = true`, an `AGENTS.md` in the
  project root is injected into single-agent and coordinator dispatch prompts,
  between the skills section and the environment card.
- **C2** — Global + project both present: section names both sources, orders
  global first, and states project-over-global precedence.
- **C3** — A source larger than `max_bytes` is truncated with the marker and
  the assembled section never exceeds the budget.
- **C4** — Missing files are silent. Failed reads preserve the other
  source. Disabled loading performs no instruction I/O. Inspection fails
  before inference on unreadable input.
- **C5** — Reject zero update frequency and byte limits outside 1–1,048,576.
- **C6** — Require fresh, complete project instructions and an explicit
  opt-in before issuing an advisory update reminder at the chosen cadence.
- **C7** — `cargo test -p concerto-orchestrator --lib` and
  `cargo test -p concerto-config` pass; fmt/clippy clean on the touched
  crates.

---

*Last updated: 2026-12-21*
