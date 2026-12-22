# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Security

- Reject linked or special `AGENTS.md` files during optional project
  instruction loading. Enforce `max_bytes` on the combined UTF-8 section
  and avoid asking for updates to partial project instructions.
- Require explicit approval of a project's `.concerto.toml` before it
  can select providers, enable extensions, raise spending limits or
  change tool permissions. Inspect a checkout with
  `concerto workspace trust status`. Changes to approved project settings
  require a new review. Failed switches preserve the active session.
- Require Wasmtime 36.0.25 on the existing 36 LTS line and serde_json 1.0.157
  to include the December 2026 security fixes. Retain the minimal
  Cranelift/async feature set and disabled memory64 configuration. Replace
  yanked owned_ttf_parser and pin-project-lite lockfile versions with 0.25.3
  and 0.2.19, respectively, with ab_glyph 0.2.33 for parser compatibility.
- Keep path globs separate from regular expressions in policy rules.
  Refuse invalid rules, check links again after a missing path returns
  to an existing directory, and honor cancellation before rate or
  shell permission checks.

### Added

- [Team coordination](docs/agent-collaboration.md) now supports scheduled
  dependencies, declared file reservations, optional reassignment and
  persistent peer messages. Supervised execution workers receive one
  assignment at a time. Strict verification requires independent review
  and fresh project tests for reported team changes.
- Find and fork saved project conversations with `sessions search` and
  `sessions fork`. Select an inclusive message number with `--through`.
- Filter workspace searches by regular expression, case and file glob.
  Choose a smaller result limit without changing read permissions.
- Inspect verification outcomes, test exit codes and incomplete capture in
  `run --json` and `--report-path`.

- Ask a question with `/ask` or request a read-only `/plan` from terminal
  or desktop chat. Follow-ups retain the restriction until the turn
  finishes. Opening the terminal no longer creates an empty session or
  initializes Git.
- Attach up to eight project files or line ranges with `run --file`.
  Enforce read permissions before inference and report the selected
  revisions without copying the file bodies into subsequent turns.
- Search project text or paths recursively under the user's file policy.
  The CLI also supports provider-free recursive search and line selection.
  Results report skipped files and incomplete searches.
- Read selected lines in the normal and inspection modes. Pages preserve
  complete lines and report the file revision and continuation position.
  Whole reads are capped at 1 MiB and paged sources at 8 MiB.
- Recheck workspace edits and deletions after approval. Create-only writes
  refuse an intervening file, and stale operations preserve the new content.
- Replace one exact text match with the filesystem tool. Concerto checks
  read permission, presents the full proposed write for approval and
  refuses ambiguous matches and stale versions.
- Preserve observed session IDs, usage, recording results and single-agent
  tool activity when `run` fails or times out. Ctrl+C and Unix SIGTERM
  now request cancellation during execution and produce terminal reports.
- Ask questions with `run --read-only` or request an advisory implementation
  plan with `run --plan`. Both modes limit tools to filesystem reads and
  skip project commands. Ordinary work now stops after one correction for
  consecutive text-only replies with no edit evidence.
- Choose a configured model for a single turn with `run --provider ID` and
  `--model MODEL`. Inspect accepted names with `providers list --json` and
  review each run's usage records in `provider_metrics`.
- Start a separate headless conversation with `concerto run --new`, or
  continue a specific session with `--resume ID` or `--resume active`.
  Discover IDs with `concerto sessions list --json` and inspect a transcript
  with `concerto sessions show ID --json`.
- **Recording integrity independent of task completion.** Normal single-agent,
  coordinator and supervised runs now report event-log and display-transcript
  integrity in their output and persist each recorder's final outcome. Queue
  drops, failed writes, worker failures and failed outcome persistence produce
  an incomplete recording warning without rewriting the model's reply or task
  status. Headless JSON and reports expose `recording`; responses without a
  recording results explicitly report `unknown`.
- **Accurate specialist request accounting.** Paid text-tool repair requests
  remain charged when repair fails or exhausts its budget. Reused or cloned
  fallback contexts reset attempt-local usage, preventing a later dispatch
  from charging an earlier attempt again, including when history loading fails.
- **In-process specialist spend attribution (H39b review).** `ProviderMetrics`
  now carries an optional `agent_id` identifying the specialist/child that
  consumed the tokens (`None` for root/coordinator or single-agent calls).
  Coordinator specialist results stamp their role, and terminal spend
  persistence copies that attribution into `SpendRecord.agent_id`; provider
  metrics rows remain unattributed, and root settlement is still the only
  writer for coordinator-path spend.
- **Supervised child history and spend attribution (H39b step 3).** ADR-60
  agent-process children now restore their prior typed conversation from a
  parent-owned per-run file and append only the turns they complete, so a
  supervisor restart resumes with the prior process's flushed history without
  giving the child session-database access. The parent trims an unanswered
  trailing tool call, the child rewrites any crash-left unanswered tail at
  startup without dropping an in-flight call between periodic flushes, and
  history is capped at 32 MiB (an oversized rewrite is refused without
  damaging the existing file) and metrics at 4 MiB. Files are written
  atomically with mode `0600` under a mode-`0700` directory, and the parent
  harvests before the cancellation early return. Each child's metrics become
  `provider_metrics` rows and `SpendRecord`s attributed to that child agent
  with the run's root task; root settlement does not re-record them. The IPC
  protocol is unchanged; terminal events gain an additive compact
  `provider_metrics` payload.
- **Agent-scoped message persistence and spend attribution (H39b foundation).**
  The session store can now keep an independently sequenced message stream per
  `(session_id, agent_id)` in the new `agent_messages` table, with the same
  role/content/tool/reasoning/usage/Gemini-replay fidelity as root messages.
  `SessionStore::append_agent_messages` / `load_agent_messages` are additive
  methods whose defaults fail closed for stores without agent-scoped storage,
  and root/agent streams are isolated in both directions. `SpendRecord` gains
  an optional `agent_id` (backward-compatible; existing rows read as `None`)
  so specialist costs can be attributed. That foundation change did not yet
  wire specialist history, child history files or IPC.
- **In-process specialist history restore/persist (H39b step 2).** The
  multi-agent runner loads each role's previously completed turns from the
  agent-scoped stream before dispatch and appends only the turns that dispatch
  actually completed, even when the run is cancelled. Freeform and structured
  submission agents record completed assistant/tool turns without re-recording
  restored history, and a trailing unresolved tool call is never persisted as
  provider history. Root conversation `messages` is untouched, history is
  best-effort (load/write failures log and never fail a run), and supervised
  child history files, spend attribution, and IPC changes remain out of scope.
- **Integrated terminal inspection and editing.** Runtime topology and full
  evidence records, project-scoped memory exploration, structured settings,
  workspace file/context commands and Rust language queries now accompany the
  shared desktop/TUI conversation flow. File context can be sent during work;
  cancellation from management screens uses the same conversation controller.
- **One conversation flow for desktop and TUI.** Both interfaces now use the
  same controller for session setup, submission, follow-ups, cancellation and
  checkpoint recovery. The coordinator moves between discussion and work
  without a single/multi-agent switch. Messages sent during work are read at
  the next decision boundary; status replies can accompany continued work.
  Questions retain unfinished tasks, rejected messages retain their drafts,
  and unconsumed follow-ups return to the composer when work stops. See
  [ADR-84](docs/adrs/ADR-84-shared-conversation-application.md).
- **Headless `concerto run`.** One-shot, non-interactive agent execution for
  external orchestrators (`crates/cli/src/dispatch/run.rs`): the prompt comes
  from an argument, `-`, or piped stdin — a terminal with no prompt fails fast
  — with `-p/--project DIR`, `-m/--multi-agent`, `-f/--fast`,
  `--timeout SECS`, and `--approvals deny|auto`. The default `deny` posture
  refuses actions that need approval. This can include local edits under
  shell security. The `auto` setting is an explicit opt-in and still
  uses policy and the audit log. `--json` emits one compact object
  on stdout (`mode`, `status`, `session_id`, `final_message`,
  `files_modified`, `tool_call_count`, `tokens_in`, `tokens_out`, `cost_usd`)
  with diagnostics on stderr; argument-parse errors are the one path that
  bypasses it. Exit codes: 0 done, 1 error, 2 needs_user, 3 awaiting_approval,
  4 blocked, 5 iteration_cap, 6 timeout, 130 Ctrl+C, 143 SIGTERM on Unix.
  Runs persist to the same
  sessions/audit database as the TUI.
- **`concerto run` observability flags.** Three opt-in, file-based side
  channels (stdout stays reserved for the single result object; a value
  starting with `-` is rejected for all three, and `--events-json -` gets a
  dedicated message). `--run-id LABEL` is a caller-supplied correlation id
  (trimmed, non-empty, ≤128 characters, no control characters) echoed as
  `run_id` in the stdout JSON, the report, and every events line (`null` when
  unset). `--events-json PATH` streams live NDJSON progress into a
  freshly published file. Each line contains one flushed
  `{"seq","ts","run_id","event":…}` object per line with strictly monotonic
  `seq`, externally tagged run events, a 10 s `heartbeat` line during quiet
  periods, and a terminal `run_finished` line carrying `status`, `exit_code`
  and `session_id` on every outcome (a hard kill may truncate the trace).
  Multi-agent tool activity is visible there even though the report's
  `tool_calls` is `[]` for multi-agent runs. `--report-path FILE` writes, at
  the end of a run, the stdout object plus an ordered `tool_calls` array
  (`[]` for multi-agent runs). Each output replaces an ordinary writable
  file with a fresh private file (mode `0600` on Unix). A shared destination
  stops the run before dispatch. Neither export writes through a symlink.
  A failed report write warns on stderr and preserves the last complete
  report and exit code. The stdout JSON additionally
  always carries `run_id` and `provider_error_class` (`null` when not
  applicable; populated for provider-family terminal failures, e.g.
  `PROVIDER_RETRIES_EXHAUSTED` when provider retries are exhausted, and `null`
  for other terminal errors such as missing provider configuration or
  max-iterations — the human-readable detail stays in `final_message`).
  `--timeout SECS` bounds the agent loop after startup, so total wall time can
  exceed the value by startup and teardown. Exit codes are unchanged.
- **OpenCode Zen anonymous free tier.** The `opencode` provider type now builds
  and streams without an API key against Zen's anonymous free tier by
  mirroring the real OpenCode client identity (`stream: true`, an
  `opencode/*` User-Agent, one minted opencode-format `ses_` wire session id
  per run under `x-opencode-session`/`x-opencode-session-id`, a fresh
  per-request `x-opencode-request`, and a construction-time
  `x-opencode-client` surface). The caller's raw ULID never goes on the
  anonymous wire — the relay refuses it — so the provider mints one opaque
  wire id per caller session and reuses it for that run, mirroring the real
  client's stable session header (which the relay also uses for sticky
  provider selection); session-less anonymous requests mint one id per
  completion. The caller's real tool declarations go on the wire
  (`resolve_wire_builtin` still maps any opencode builtin name a model emits
  onto the native shell/filesystem tools). An anonymous refusal (403/410)
  surfaces as non-retryable `FreeTierRefused`, while an anonymous 429 is an
  ordinary rate limit on the relay's shared, IP-keyed daily bucket (no
  per-model quota) and flows through the generic retryable `RateLimit`,
  honoring `Retry-After`. The default free model set
  (`OPENCODE_ZEN_FREE_KNOWN`) was refreshed against the 2026-10-18 relay roster
  and re-verified 2026-10-19 (`beam-free`, `big-pickle`, `cat-jam-free`,
  `deepseek-v4.1-flash-free`, `glm-5.3-flash-free`).
  `opencode-free`
  (Go) and other providers stay credential-required. On the paid path, body
  rendering and error treatment are unchanged; paid Zen requests now carry the
  run's real session id under `x-opencode-session`/`x-opencode-session-id` and
  a fresh per-request `x-opencode-request` (replacing the retired static
  dev-tree-minted values), plus the `x-opencode-client` surface header, and
  prompt-cache/backend affinity granularity shifts from a per-process constant
  to per-run.
- Optional provider cache usage and durable per-attempt telemetry, audit-backed
  benchmark accounting, shared desktop/CLI session cache reports, versioned
  reporting prices, and opt-in stable Anthropic prompt-cache boundaries.
  Offline comparison and reviewed dataset exports are documented in
  `docs/cache-benchmarks.md`.
- Native editor workspace with session-local file tabs that preserve unsaved
  buffers, cursor positions and undo history; dirty-tab closure requires an
  explicit discard decision. Includes a filterable Explorer, breadcrumbs,
  floating find/replace and completion, a resizable bottom Problems panel,
  diagnostic navigation and a compact status bar.
- Selected-file staged review with a unified diff and per-file accept/discard
  actions. Unsaved edits and changed proposals block a review decision;
  unrelated staged files are retained. LSP replies are scoped to the originating
  document revision and cursor.

### Changed

- **Restored agent prompt history is bounded (H39b review).** In-process
  specialist and supervised child restore seeds are trimmed to the most recent
  512 messages, dropping leading tool results so a window never starts with an
  orphaned result; assistant tool-call/result pairs inside the window are
  preserved. This bounds prompt growth only — persisted agent-scoped message
  rows still accumulate.

### Fixed

- Prevent a Linux desktop crash when starting a team conversation. The
  shared runner keeps large execution state off the worker stack, including
  the path to the first provider request and specialist dispatch.

- Give the default team reviewer read-only project inspection. It can
  search and read changes under the run's policy without inheriting the
  writer's tools. Checking the read cache no longer consumes a consultation
  call or records a duplicate decision.

- Send shorter built-in tool descriptions in a consistent order across
  processes. The available writer and coordinator operations are unchanged.

- Keep paths from coordinator filesystem inspections out of the changed
  file list and avoid reporting those reads as unclassified writes.

- Prevent a single-agent `verify_run` call from waiting on its own execution
  slot when it needs to run project tests. Test commands still pass through
  normal approvals, logging and command limits.

- Show agents how to pass a native command and its arguments separately
  when an executable lookup fails on a full command line. Literal paths
  containing spaces remain valid.

- Continue a blocked team task without counting previous requests again
  in provider metrics or spend. Preserve the author through repeated
  reviews and list each changed file once.
- Allow a corrected edit when a provider reuses a tool call ID. Keep
  exact retries from repeating the original write.
- Reject truncated, refused and malformed model turns before using their
  tool calls. Preserve reported usage and avoid retries of explicit failures.
- Keep earlier edits visible when a later step blocks. Count unsuccessful
  tool attempts without treating them as completed actions. Explain how
  to recover from stale file revisions.

- Check estimated spending before single-agent requests, response repairs
  and coordinator decisions. Include earlier calls and saved usage on
  resume. A blocked first request reports zero spend and no provider call.
- Keep project provider rows out of global desktop saves. Restore budgets,
  policy and extension toggles on discard. Keep the draft and show an error
  if validation or publication fails. Spending caps must be positive and
  finite. Omit the cap to leave spending unlimited.
- Prevent an intermittent Linux CLI crash after printing a session error.
  Headless runs now drain the session database before runtime shutdown,
  with bounded waits for stalled workers.
- Reject missing or incompatible provider selections before inference.
  Single-agent and coordinator runs use the same model selection, including
  alternate models with different tool capabilities.
- Starting a turn preserves staged and unstaged edits, even when the project
  is inside a larger repository. Explicit stash checkpoints capture tracked
  changes at the worktree root and restore by object ID.
- Resume validates project ownership before reading history. A missing,
  unreadable or mismatched session stops the run before the model is called.
- Native verification commands report whether their output was fully
  captured. Successful checks can now confirm edits, while truncated output
  still leaves the run blocked.
- Specialists and supervised agents now restore recent SQLite history even
  when an older turn outside the 512-message window contains malformed JSON.
  Restoring a prompt no longer decodes the entire session history.
- **Supervised child history keeps its harvest offset and hardens its files
  (H39b review).** A child now receives the parent's exact seed message count
  (`CONCERTO_AGENT_HISTORY_SEED_LEN`); startup trims its in-memory restore but
  rewrites the accumulated file only when it grew past the seed, so an
  externally truncated or seed-length file is never shrunk below the parent's
  `initial_seed_len` slice (which previously dropped the first child turn).
  The parent still warns loudly when the harvested file is shorter than
  expected. History rewrites sync the temporary file before the atomic rename
  (a sync failure fails the write and leaves the old file intact) and use a
  ULID-bearing temporary name; metrics appends force mode `0600` even when
  reopening an existing file. At the 4 MiB metrics cap, the sidecar now keeps
  the contiguous prefix of whole lines that fits and logs the dropped count
  instead of discarding the entire batch. Directory cleanup retries once and
  logs the leaked path if both attempts fail. H39 remains open.
- **Cancelled/errored runs persist provider metrics and spend exactly once.**
  Terminal accounting no longer takes the run's cancellation token: the
  persist helpers own a fresh token, so tokens/cost consumed before a
  cancellation or error still reach `provider_metrics`, `spend_records` and
  the session totals instead of being dropped by the store's cancellation
  check. A run-scoped settlement latch is claimed before the writes so a run
  writes its metrics/spend at most once even if a terminal tail is reached
  twice; a partial write failure is logged and not retried (duplicate
  telemetry is worse than a missing row). Specialist/process-scoped history
  remains tracked under H39.
- **Checkpoint tooling fails loudly and opens the sessions DB with a bounded
  retry.** When the sessions database cannot be opened, the standalone harness
  no longer leaves `checkpoint_create`/`checkpoint_inspect` unregistered and
  reports the executor's misleading `tool not found`. The service now returns
  a specific `CheckpointUnavailable` error naming the checkpoint
  store/database before invoking, and the audit-pool open retries three times
  (25 ms then 50 ms) while logging each failed attempt; degraded builds also
  warn that checkpoint tools are unavailable. Registered checkpoint tools
  still dispatch without a wired `CheckpointAccess`. The original intermittent
  database-open failure was not reproduced.
- **MCP probe timeouts are attributable and give the first stage a startup
  allowance.** Child spawn is bounded separately, and `initialize` gets the
  configured stage budget plus a bounded startup allowance because
  `Command::spawn` returns after fork/exec while interpreter bootstrap is
  observed by the first response; `tools/list` keeps the configured stage
  budget. Probe failures name the stage and server, and a stage timeout stops
  and reaps the child before the error is reported. Deterministic
  delayed-`initialize` success and hung-`initialize` failure regressions cover
  the behavior; the original intermittent stall was not reproduced and this
  change does not claim to have proven its trigger.
- **Incomplete subprocess capture cannot certify tests.** `ProcessOutput` now
  records whether both streams were captured completely, and eval verdicts
  refuse a passing prefix when the capture was truncated or a pipe read
  failed (`EvalResult.incomplete`). `run_checked` keeps rejecting incomplete
  evidence as a hard error.
- **Root conversation recovery.** Persist original completed provider turns,
  reasoning, native replay and each tool result through later failures and
  cancellation. Preserve runtime verification and stop reasons as labeled
  observations, with per-turn usage counted once. Interrupted call batches get
  explicit unknown-outcome responses when history is assembled; historical
  calls are never executed automatically. Status replies and errors retain
  their separate rendered transcript. Specialist/process history recovery
  remains tracked under H39.
- **Headless multi-agent history.** One-shot multi-agent runs now give the
  coordinator the persisted conversation as typed messages instead of a
  clipped, role-flattened prose block. Long-preamble constraints and older
  unresolved obligations survive, and earlier assistant turns keep their
  role. Approved-plan executions still use the verified structured artifact
  and decision ledger rather than an old rendered transcript.
- **Settings CLI test isolation.** The settings command fixture is restricted
  to Linux, whose XDG isolation it actually uses; on macOS the same code paths
  can reach the real user profile. Linux behavioral coverage is retained.
- **Gemini native response replay.** Retain original part order, signed text,
  empty signed trailing parts and native function-call IDs through completion
  collection and stored messages. Thought parts go to reasoning rather than
  visible answer text. Replay capture is bounded and committed only for a
  completed stream; edited canonical content cannot be overridden by stale
  native parts. Independent specialist/process history remains tracked under H39.
- **Instruction continuity through compaction.** Earlier user instructions and
  assistant commitments retain their text, roles and order across durable
  checkpoints. Provider context reduction preserves active task state and
  rejects oversized mandatory conversation before sending it. Literal markers
  in user text cannot authorize truncation. Historical tool payloads remain
  reducible; text-only histories may reach explicit context overflow sooner.
- **Native provider prompt preservation.** Anthropic and Gemini retain all
  system messages, so checkpoint evidence cannot replace the policy prompt.
  Gemini retains assistant text beside tool calls; Anthropic preserves the
  first system message's cache prefix when checkpoints follow it.

- **Complete security audit gate:** reject registry-check errors even when
  cargo-audit returns zero, and update locked quinn-udp to 0.5.16 for
  RUSTSEC-2026-0538 without changing the advisory exception policy.

- **Coverage verification:** discover coverage tools through the configured
  build shell, collect reports separately from diagnostics, and require
  executed passing tests. Tarpaulin reports use the released field names;
  malformed metrics, missing/stale reports and incomplete captured output
  fail explicitly. Standalone and scoped coverage preserve cancellation and
  deadlines, and Unicode diagnostics no longer panic.

- **Cargo regression fixture isolation.** Give temporary test projects unique
  package identities so parallel verification cannot run another fixture's
  binary when `CARGO_TARGET_DIR` points to a shared build directory.

- **Dependency footprint.** Remove unused API-server dependencies on the
  orchestrator, old Axum integration and HTTP middleware, plus unused direct
  serialization/ID declarations. Consolidate desktop directory lookups on the
  workspace dependency and remove the orchestrator's unused older copy.

- **Filesystem dependency soundness.** Update locked `rustix` to 1.1.6 for
  RUSTSEC-2026-0486, which affects zero-length extended-attribute buffers.

- **SQLite/SQLCipher security.** Upgrade the linked database engine for
  RUSTSEC-2026-0459, including the encrypted database path, and verify the
  runtime SQLite version in the native CI matrix. A vendored SQLx driver
  manifest permits the patched binding without changing driver implementation.

- **Dependency maintenance.** Update the locked WASM timer dependency to 0.4.5,
  removing unmaintained `pin-utils` (RUSTSEC-2026-0441) and including the
  upstream timer Arc leak fix.

- **Multi-agent completion stages.** Partial runs and requests for user input
  preserve the last stage reached instead of reporting Complete. Single-agent,
  coordinator and supervised runs settle their stage from the returned status.

- **Native CI builds.** Restrict the supervisor's Linux parent-death syscall
  to Linux, enable portable rollback tests on Windows, and align Unix fixture
  helpers with their tests. Required CI workflows use the Node 24 checkout
  action, retaining warnings-as-errors.

- **Benchmark validity.** Agent-driven fixtures now explicitly allow and audit
  their tool calls. Tasks without optional file constraints can pass when
  completed with passing tests; unreadable required content fails its checks.
  Nine category task IDs are valid ULIDs, and every committed category is
  covered by a corpus-loading regression.

- **Read-version protection survives resumed runs.** Identified sessions retain
  observed file hashes and absence claims across gate recreation. Unknown
  legacy provenance and unavailable storage require rereading; stored claims
  remain bounded and are removed with their session.
- **Provider context guard counts replayable reasoning.** Large reasoning
  payloads can no longer bypass the input budget behind short visible answers;
  fitting requests retain their reasoning unchanged.
- **Compaction budgets current content independently of historical usage.**
  Prior prompt/completion counts no longer inflate or erase current context
  size. The estimate includes replayable reasoning and structured tool payloads
  without counting legacy tool display text twice; accounting stays unchanged.
- **Structured JSON preserves Unicode data.** Both model-response parsers try
  original JSON before repair. Fallback repair changes only smart delimiters
  and nonbreaking whitespace outside strings, preserving punctuation in keys
  and values across strict, fenced and prose-wrapped responses.
- **Cached reads validate current bytes and native paths.** Metadata equality
  no longer hides same-size external edits. Cache keys must resolve to the same
  contained file as the requested tool path, including native backslash and
  symlink behavior. Bounded byte validation runs after advisory policy Allow
  and honors cancellation; uncertainty falls through to normal execution.
- **Continuation rounds retain execution progress.** Action-required tasks can
  finish after work done in earlier rounds without repeating writes. Tool-call
  minimums accumulate across rounds and are enforced at completion; a capped
  round with progress can continue. Counts remain scoped to one run, and
  required verification still governs the completion result.
- **Verification failures cannot report successful completion.** The single-agent
  loop includes failures from earlier continuation rounds before publishing
  completion. Denied, errored and cancelled checks remain Partial; required
  verification must have a passing check. Matching rechecks can resolve failures,
  while skipped/unavailable checks cannot erase them. An absent test harness is
  reported as unavailable, distinct from a broken runner; normal answer-only
  completion remains supported. Live events and persisted summaries agree with
  the output status. The optional strict freshness gate remains separate.
- **Gated writes retain the version the agent read.** Default claims use
  session/agent-scoped read observations, including raw binary hashes, so an
  intervening external edit is refused instead of adopted as the new base.
  Rereads refresh only that agent's observations; successful text writes
  advance its own base. The bounded ledger fails closed when full.
- **Incomplete provider streams cannot complete a run or execute partial tool
  calls.** Orchestrator collectors and the plugin completion host require a
  final chunk. Premature orchestrator EOF follows bounded request retries;
  Gemini accepts STOP followed by clean EOF while preserving trailing usage
  and cancellation/transport errors.
- **Rust verification requires executed tests.** Cargo validation runs the full
  suite at the resolved manifest root instead of guessing test-name filters
  from changed paths. Empty, ignored-only or unrecognized results cannot pass
  on exit code alone; direct and governed runs share the same evidence check.
- **VFS reads reflect external edits and deletions.** Clean VFS originals
  now read current disk contents, including bounded and binary reads. Pending
  edits, deletions and rejected diff restorations retain precedence; appends
  and transfers use fresh sources without copying binary placeholder text.
- **File writes preserve Unicode content exactly.** Filesystem writes and VFS
  staging/appending no longer replace Unicode punctuation with ASCII. This
  prevents valid JSON and source literals from being corrupted and preserves
  existing text when appending. Text and byte writes both retain their content.
- **Streamed provider events survive fragmented network delivery.** The shared
  SSE parser retains event fields across chunks and treats a split CRLF pair
  as one line ending, preventing lost text/tool-call payloads and premature
  event dispatch. Regression tests cover every split point and byte-by-byte
  delivery with Unicode, multiline data and keepalives.
- **The write gate surfaces approvals instead of hard-denying them.**
  `WriteGate::run_gated` returned `GateError::Denied` for every
  `RequireApproval` verdict (ADR-60's interactive approval surfacing was
  deferred), so a gated write could never be approved and headless
  `concerto run --approvals auto` was inert — the common case under the
  default policy, where `[shell_security] writes = Ask` downgrades an
  intent-granted write to `RequireApproval`. The gate now consults the run's
  approval sink once for an approval-required verdict: approve proceeds
  exactly as `Allow`, while deny, a missing sink, a sink error, or
  cancellation fail closed. Approved writes then execute through the new
  gate-only `ToolExecutor::execute_pre_approved`, which skips policy
  re-evaluation by design so one gated action yields one consult and one
  decision row. Verified live against the OpenCode Zen relay
  (`concerto run --approvals auto` wrote and exited `0`) and by the workspace
  test suite.

- **Harness tool names are wire-safe (underscore form).** The seven H13
  operation names were renamed from dotted to underscore form so strict
  provider APIs accept the tool declarations: `environment.describe` →
  `environment_describe`, `checkpoint.create`/`checkpoint.inspect`/
  `checkpoint.restore` → `checkpoint_create`/`checkpoint_inspect`/
  `checkpoint_restore`, `verify.run` → `verify_run`, `memory.recall` →
  `memory_recall`, `memory.inspect` → `memory_inspect`. Dotted function names
  were rejected upstream with HTTP 400 ("Function name 'memory.inspect' must
  not contain dots"), breaking every single-agent run against strict APIs
  including the OpenCode Zen relay (anonymous tier included). Constant names,
  CLI subcommands, and MCP naming are unchanged; a regression test pins the
  `^[A-Za-z0-9_-]{1,64}$` charset.

- **Anonymous OpenCode Zen requests now present the client identity the relay
  requires.** The free-tier branch rejects credential-less completions whose
  `tools` lack a function named `read` (name-only check) and whose session
  identity does not match the client's own `ses_` format — raw orchestration
  ULIDs and session-less completions are refused (all live-verified
  2026-10-18; `read` alone suffices and extras are tolerated). Anonymous
  `opencode` completions now append a `read` declaration (mapped by
  `resolve_wire_builtin` to the native `filesystem` read) alongside the
  caller's real tool declarations, and mint a fresh client-format `ses_` wire
  session id per completion in place of the raw ULID; keyed requests are
  unchanged.

- **Swagger UI restored at `/v1/docs` without weakening `yanked = "deny"`.**
  Upstream `utoipa-swagger-ui` 9.0.2 pins the yanked `zip ^3.0` build
  dependency and 10.x pins the yanked `^8.6` range. The crate is now vendored
  at `vendor/utoipa-swagger-ui` through `[patch.crates-io]`, with its `zip`
  build dependency bumped to the unyanked `9.0.3+` (`deflate-flate2-zlib-rs`)
  and the one 3.x→9.x build-script API change applied. The offline `vendored`
  Swagger UI assets and the utoipa 5 spec are untouched: with
  `CONCERTO_API_DOCS=1` the interactive UI is served at `/v1/docs` and
  `/v1/openapi.json` is owned by the same merge, as before it was removed.

- **Extension authorization and lifecycle:** runtime plugin discovery requires
  persisted scope/TTL/binary approvals; startup avoids blocking async mutexes.
  File/shell/HTTP host effects use shared policy and shared file diff/undo tracking, with
  bounded guest memory and host output. MCP deadlines include lock/write waits,
  launch environments exclude unrelated credentials, keychain references replace
  plaintext tokens, and stop/drop terminates process groups/trees. Settings
  preserves exact argument arrays and blocks disabled probes (ADR-79).

- **Coordinator no longer fabricates a missing source.** A rename/move/edit of a
  named artifact that does not exist is now surfaced to the user instead of being
  satisfied by creating the file first (`caadb2d`, doctrine in `bc40806`).
- **Agent-loop retry guard.** An identical deterministic tool failure (missing
  file, permission denied, containment rejection) is refused without
  re-executing, and near-duplicate subtask dispatches are refused, instead of
  re-issuing the same impossible call (`2228b4c`).
- **Approval requests park until answered.** The 30 s auto-expiry is inert; a
  pending approval blocks until answered, with cancellation as the only escape
  and fail-closed deny on a closed channel (`0941215`).
- **`move`/`copy` resolve sources through the overlay onto disk.** A file that
  exists on disk but was never staged previously reported "file not found"
  (`1ba7c1d`).
- **The `cli` feature compiles again.** `cargo build -p concerto --features cli`
  had been broken by a signature change, so `concerto --cli` was unavailable and
  `--reduced-motion` was rejected as an unknown subcommand. Both fixed and now
  built and smoke-run in CI (`c7f68a6`).
- **Declared MSRV now matches the locked dependency graph.** The workspace
  `rust-version` is 1.94 instead of 1.88, because the locked sqlx 0.9.0 family
  requires 1.94.0, opentelemetry-langfuse 0.7.0 requires 1.93.1, and
  tree-sitter 0.27.1 requires 1.90. CI remains pinned to Rust 1.96.0; 1.88
  support is no longer claimed.

### Added

- **Auditable tool trail.** File operations record operation, attempted path,
  resolved path and destinations (migration 034) and read-only operations record
  what they returned — `exists=<bool>`, `entries=<count>`, `bytes=<size>`, never
   content (migration 035). Read it with `concerto --cli audit <session-id>`, with
   `--tool`/`--operation`/`--failed`/`--limit`/`--json` filters.
- **Bounded per-session acknowledgement queue** with explicit overflow refusal
  and a wired audit seam (`8e3c350`).
- **Verification evidence at the C-06 acceptance gate.** A run completes on a
  successful mutating tool against a declared deliverable, a successful
  build/test command, or a recorded coordinator declaration — not only on a
  validator dispatch. No evidence still reports Partial (`8e5a20b`).
- **Containerized sandbox on Linux/macOS** with runtime detection and a
  fail-closed gate, plus a required routing marker (ADR-72, `d00582b`,
  `3ae6ea5`, `fdf4800`).
- **Security:** per-client API rate limiting, plugin network egress allowlist,
  audit DB encryption at rest with bounded retention (ADR-73), zero-on-drop
  secret holders, shell CPU budgets, Windows argv-direct launches with hardened
  `cmd.exe` quoting, and a proxy tool-call parsing corpus.
- **Delegation doctrine (ADR-74).** Delegation is the default; self-execution
  requires roster exhaustion; a throttled provider rung is held and bridged
  rather than abandoned; another specialist is tried before escalating across
  providers, with agent coverage driven by config (`can_cover`).
- **CI benchmark gate** with a deterministic compile-and-smoke tier on every PR
  and a scheduled baseline-comparison tier (`10357cd`).

### Changed

- **Durable event queues are bounded and gaps are surfaced.** Each durable
  subscriber now has an 8192-event bounded queue with counted drop-oldest
  overflow instead of an unbounded mpsc channel, so a stalled recorder or
  `--events-json` writer can no longer grow memory without limit over a long
  session. `DurableHealth::dropped_events` and the receiver-level
  `DurableEventReceiver::dropped_events()`/`capacity()` accessors expose the
  cumulative loss; overflow is logged at a rate-limited cadence and lag clears
  when the backlog drains. `EventRecording::finish` fails closed when the
  session recorder observed a gap, the durable event and transcript recorders
  log a rate-limited error, and `--events-json` writes an `events_dropped`
  record. Delivery remains lossless while a consumer keeps up; retained events
  stay in publish order.

- **Dependency graph trimmed.** Removed 37 unused direct dependencies and six
  redundant duplicate declarations across the workspace manifests. The
  lockfile drops two dev-only packages (`opentelemetry-stdout`, `tokio-test`);
  retained dependency versions and feature declarations are unchanged, and no
  `deny.toml` policy or suppression was touched. The 67 remaining duplicate
  families are upstream-gated or platform-specific.

- **Cache-friendly single-agent prompt shape (ADR-48).** With
  `[context] cache_stable_prefix = true`, the single-agent loop builds its
  request through `PromptBuilder::build_agent_request`: one system message
  holds the byte-stable head plus the task-stable retrieved memory, the
  conversation history follows verbatim, and the volatile per-iteration
  working memory rides one trailing user turn, so each request extends the
  cached prefix instead of rewriting its head. With the knob off the
  assembly stays byte-identical to before, and the coordinator dispatch path
  is unchanged and out of scope. Live-verified against the free Zen models
  on 2026-10-19 (DeepSeek 0.74 aggregate token reuse end-to-end; GLM varies
  with the relay replica) — see `docs/cache-benchmarks.md`.
- **Supervised agent-process is real.** Children build an actual provider and
  route approvals over IPC to the same approval sink the in-process paths use
  (`d62ebac`, `7859a0a`).
- **Docs:** `docs/DEFERRED.md` is a single outstanding-work register (114
  lines, 24 rows) with shipped work closed and evidenced. ADR amendments are
  integrated into the decisions they amend rather than appended; ADR-55 went
  from 1094 lines of phase accretions to 381 with the phase history archived
  verbatim. Aspirational plans, session history and resolved-stub audits were
  first moved aside, then removed outright (see the next bullet) once
  `docs/DEFERRED.md` could carry the still-open residue on its own, and
  `docs/README.md` now indexes the directory.

- **Docs: no research or scratch tier.** `docs/archive/`, `docs/research/` and
  `docs/design/` are gone, along with the `docs/STUB-FINDINGS.md` pointer. Nothing
  load-bearing was dropped: `docs/README.md` rule 2 now requires a future-wish
  summary to live in `DEFERRED.md` and load-bearing rationale to be moved into the
  live doc that cites it. The two design docs turned out to be fully landed (V3
  thinking-presentation gaps are all fixed in the tree), and the research findings
  were either adopted as ADRs 46–53 or registered as new outstanding rows —
  `DEFERRED.md` row 46 (provider circuit breaker + in-flight dedup) and row 47
  (catalog flattening + per-role/per-tier fallback controls). `DEFERRED.md` rows 8
  and 24 were rewritten to quote their substance instead of citing a deleted file.
  Superseded ADRs in `docs/adrs/` keep a short pointer stub in place naming their
  successor; no full text is retained, so ADR-55's phase history was consolidated
  into the live ADR-55 file and `docs/README.md` rule 3 was updated to match.
- **Unified agent loop (ADR-55):** every non-empty run enters the
  loop and the model shapes it; outcomes are non-binding flavor hints; the
  text-only branch is deleted; the classifier left the hot path. Under full
  local agency the run envelope is always Acting (`auth.set_read_only(false)`);
  boundaries are enforced by deny-class policy rules and the approval sink, and
  the keyword-based `route()` function was deleted (see the ADR-71 entry
  below).
- **Coordinator supremacy (ADR-71):** the Coordinator is the sole master of a
  run — it decides dispatch, ordering, agent selection, and termination; run
  endings are classified into exactly four terminal classes (coordinator
  decision / intervention / coordinator error / immutable safety terminal).
  Routing as control flow is gone: `route()` and its keyword corpora were
  deleted from `concerto-core`, the run shape (Plan/Execute) is decided and
  recorded by the Coordinator (`decide_run_shape` /
  `record_run_shape_decision`), and intent is no longer consulted as a
  topology or dispatch authority.
- **Agents derived from configuration (ADR-58/59 revised):** hardcoded
  per-role logic was removed — the five specialists and custom agents are
  config data materialized at startup; the roster owns provider/model pins,
  prompts, and permissions.
- **Stage-kind relationships + routing carcass deletion:** stage-kind
  relationship handling replaced the dead review-resume path; the dead
  `review_resume` module was removed along with the routing carcass.
- **Fallback pipes on transport 404:** coordinator dispatch iterates fallback
  pipes when a provider answers 404 and reports the produced files; throttled
  providers recover onto alternate pipes instead of failing the run.
- **Honesty guards against vacuous completion:** the coordinator no longer
  reports a completed objective when nothing was actually produced
  (investigate-then-close; no fake "done").
- **Decisions on bypass paths:** every bypass path records a typed
  Coordinator Decision, including `gate-policy-denied` for policy denials.
- **Throttle-exhaustion recovery:** exhausted providers are recovered onto
  alternate fallback pipes with evidence preserved.
- **Dispatch history + phase marker:** dispatch records carry the phase marker,
  and dispatch history feeds advisory same-role capping.
- **Drop dead trio + global/D6/orphan tiers:** dead-code trio removed; memory
  tiers consolidated (global tier implemented in
  `crates/memory/src/global.rs`, D6/orphan tiers dropped).
- **Same-role cap (advisory):** same-role concurrent dispatch limits are now
  advisory suggestions, never hard stops.
- **Approval pause/resume:** approval prompts can be paused and resumed from
  the coordinator decision loop.
- **Custom-agent provider pins:** custom agents carry explicit provider/model
  pins like the built-in specialists.
- **Undo-ack + rejection rescope:** undo acknowledgement semantics tightened;
  rejection rescoped so a rejected write's follow-up flows through normal
  decision routing.
- **MCP/plugin/skill audits:** `McpServerFailed` and `PluginDisabled` infra
  rows plus `SkillsInjected`/`PluginStateChanged` events make extension and
  skill lifecycle visible in the audit trail and transcript.
- **Gate read bypass:** verified read paths bypass the write gate (read-only
  by construction) while mutations stay gated.
- **Bounds 5/6:** continuation and provider round bounds tightened; no-hard-stop
  invariant preserved (exhaustion is reported, not fatal).
- **thoughtSignature part sibling:** reasoning/thought signatures are handled
  as first-class message parts alongside the main content.
- **Cost-routing deletion:** the harness never selects models — automatic
  cheapest-compatible selection, cost sorting, and downgrade-on-failure are
  removed. Assignment is explicit only (Studio pins, coordinator setting,
  agent-fallback → global-default chain); spend tracking + budget caps and
  loud capability refusal on pinned models are unchanged.
- **Mid-stream retry:** transport-caused stream failures are bounded-retryable
  (`StreamTransport`); framing/parse errors stay fatal.
- **OS/shell identity card (shell plan):** every agent prompt now carries a
  compact environment card (OS + arch, canonical agent shell profile +
  executable, 2–4 dialect gotchas for the detected bash/PowerShell/cmd
  family) across single-agent, specialist, and coordinator prompts — models
  no longer have to guess which dialect executes their commands.
- **Bounded shell repair turns (shell plan Phase C subset):** failed shell
  executions get up to 2 labeled corrective turns (command, exit code,
  stderr/stdout tails, likely-cause category) without consuming continuation
  rounds; policy denials are never repaired; exhaustion stays a recoverable
  result with evidence preserved.
- **Universal text-fallback tool driver (ADR-66):** harness-level
  prompt-based tool calling (schema injection, strict parser,
  repair-by-reprompt, bounded attempts) engages automatically for providers
  without native function calling, so any chat model can drive agent tools;
  native preferred, fallback labeled in transcript + audit.

### Fixed
- **Speculative investigation (#62):** bounded concurrent read-only
  consults over competing hypotheses with per-hypothesis attribution,
  a deterministic comparator, batch budgets, shared cancellation, and
  no auto-promotion of speculation to fact.
- **Shell containment residuals:** xargs quote/backslash/glued-redirect
  obfuscations detected; interpreter program bodies (`awk system()`/`getline`,
  `sed s///e`, standalone `e`) and process-substitution bodies demoted from
  free Observe in both the tier classifier and the containment scanner; plugin
  `plugin:`/`mcp:` name claims force-namespaced. All movement toward approval
  only; known v1 limits documented.
- **Shell containment hardening batch:** xargs-fed argv contained
  (including wrapper-prefixed and any-position triggers), glued redirect
  suffixes resolved per-operator, plugin namespace claims force-prefixed;
  all fail-closed with pinned tests. Three security reviews drove it.
- **Supply-chain green again:** fixed the deny CI job (toolchain pin) and
  patched RUSTSEC-2026-0285 by bumping rustls 0.23.41 → 0.23.45 (TLS 1.3
  handshake hardening; patch-level, no API changes).
- **Runtime modal + roster visibility:** Coordinator 2.0 panels moved from
  the Studio rail to a per-session chat modal (Ctrl+R, Esc closes),
  restoring full editor width; explicit Restore-defaults action for empty
  rosters (no auto-reseed, never coordinator); ghost staffing fails
  validation with the id named.
- **Missing-table migration:** a global config owning a roster but no
  `[orchestration]` table gains only the default blueprint selection
  (idempotent, never overwrites) — the degraded Studio fallback had no
  other exit for this shape.
- **Per-agent config files:** each agent owns `<config>/agents/<id>.toml`
  (model/prompt/permissions), seeded from hardcoded defaults when missing,
  migrated when stale; Studio CRUD writes files directly (add/remove/edit,
  deletions stick); stage editor restored with file-derived staffing;
  observability rail collapsed by default; coordinator never
  seeded/listed/persisted/staffable.
- **Hardcoded coordinator + Studio 2.0 panels:** coordinator leaves the
  Studio roster on all paths (frozen definition, global-default model,
  existing config entries ignored at display); legacy pipeline speaks
  Relationships vocabulary; four read-only observability panels (decision
  journal, world model, failure diagnoses, suitability) fed from
  checkpoints with fail-soft empty states.
- **Studio fallback + default seeding:** the inactive-blueprint view no
  longer directs users to project config; opening the Studio fills a
  default standard blueprint selection when none is declared (idempotent,
  never overwrites, repairs the present-but-empty table shape that breaks
  loading).
- **Artifact ownership (#61):** acquire-on-write, evented release on
  settle/crash, coordinator-mediated transfer only, stale on out-of-gate
  modification — enforced at the write gate, fail-closed; additive
  persistence. (Known limit: in-process specialists bypass gate-level
  ownership today; tracked follow-up.)
- **Delegation quality (#60):** per-(agent, task-class) suitability from
  dispatch history (14-day decay, exclusion floor, bounded reasons),
  advisory-only; spend recorded, never scored; models never selected.
- **Specialist consultation (#59):** typed `Consult` operation distinct
  from dispatch — read-only enforced (writes/shell/git denied even under
  Acting grants, proven adversarially), findings become citable evidence,
  deterministic trigger on aged open questions, effort-bounded.
- **Critical-path scheduling (#58):** ready batches ranked by deterministic
  priority (chain/dependents/sole-blocker/failure-penalty/availability,
  TaskId tie-break) with per-cycle reasons; starvation-guarded; live-graph
  recomputation keeps #57 transforms correct.
- **Dynamic task split/merge (#57):** open tasks split into children
  (edges union-rewritten, lineage kept) and overlapping pending tasks merge
  (lowest-ULID survivor, unions deduped), proven on throwaway copies —
  settled work untouchable, old checkpoints load.
- **Coordinator world model (#56):** deterministic structured projection
  (objective, facts-by-id with freshness rules, artifacts+owners,
  unresolved-question lifecycle, risks) consumed by dispatch decisions and
  persisted additively across resume; bounded and capped.
- **Global-only orchestration enforced:** project-layer `[orchestration]` /
  roster / model-pins are ignored at load (warned, never silent) so seeded
  global selections can no longer collide with project selections and break
  blueprint resolution; Studio offers explicit import-to-global (with
  conflict refusal); existing project files keep loading for all other
  keys; no migration, no deletion.
- **Fault-injection eval suite (#55):** 16 deterministic failure scenarios
  + 3 gate tests proving #52/#53/#54 end to end, test-gated harness
  (zero production changes), ~0.05s suite runtime for CI.
- **Structured failure diagnosis + recovery (#54):** provider/tool/agent/
  task/environment/dependency/contract failures normalize into one typed
  diagnosis driving deterministic recovery (retry-same / alternate /
  reconsider / escalate) through existing paths; single-specialist failure
  no longer hard-stops siblings; permanent failures escalate bounded;
  denials diagnose permanent instead of burning retries.
- **Progress-aware loop + stall detection (#53):** coordinator cycles
  fingerprint observable state (transitions, facts, snapshot, journal,
  artifacts); 3 identical cycles trigger bounded reconsideration then
  escalation — never a hard stop, never a false stall on recoveries;
  hard ceilings untouched.
- **Coordinator decision/execution split (#52):** typed `CoordinatorDecision`
  + validator enforced at dispatch seams (ready-set, evidence existence,
  artifact canonicalization); decision journal persisted additively
  (old checkpoints load); fabricated evidence now rejects the dispatch.
- **Containment segmentation + squat/interpolation hardening:** the
  read-only path exemption is now per list-segment (`& | ;` newline,
  glued included); plugin orchestration/observe-class names always
  namespace (`plugin:<id>:`); `$`/backtick/`~user`/glued-redirect targets
  rejected at resolve; second-segment destructive verbs classify
  Consequential; `mark_stale` direction fixed. Tiers/denylist/grant scopes
  untouched; legit `cat f | grep x` chains stay free.
- **Inert classifier config removed (Item E):** the `[intent]`
  classifier keys are gone from the schema (7→8 version-bump migration;
  legacy files load); the classifier module stays off-hot-path for
  eval/future use.
- **Smoke follow-ups:** validation resolves its working root from run
  evidence (manifest nearest modified files, session-root fallback);
  completion `files` keeps only regular files written by tools;
  orchestration (blueprint + agent roster) persists to the global config
  only — project `.concerto.toml` files are never created by Studio and
  existing ones keep loading unchanged; stale project-file and env-prefix
  fallback merges deleted; pipes/`tee`/`<` modeled in read-only classification
  and containment (`cat f | grep x` stays free, exfiltrating shapes don't).
- **Coordinator delegation grant:** `call_specialist` is covered under Acting
  grants (`intent_authorized_delegation` audit row) — the coordinator can
  delegate unattended; ReadOnly still denies, ungranted still prompts, and
  specialists remain individually gated with caps and zero-work guard intact.
- **Smoke runtime recovery:** the single/multi switch now routes (multi +
  acting → coordinator for every acting outcome); project-bounded shell
  auto-approves under acting grants via a positive 9-verb allowlist with
  segment-aware scanning and interpreter exclusion (tiers/denylist/network/
  plugin gate untouched; `intent_authorized_shell` audit row); repair turns
  never fire on policy denials (verdict-based, not substring); completion
  cards and task signals mirror `completion_status` (no default-true);
  file-change counting reconciled with audited writes; bounded end-reasons
  persisted for diagnosability.
- **Evidence spine (ADR-65):** multi-agent runs are grounded in a single
  append-only whiteboard evidence chain — runtime-written tool facts with agent
  attribution, a deterministic workspace-snapshot readiness barrier, safe read
  dedupe with action digests, DesignDoc verification (hallucinated docs cannot
  bind), evidence-driven dispatch (Decision events reference real evidence ids),
  and cursor-based continuation that never re-dispatches architects/researchers
  without a recorded evidence-backed decision. Whiteboard facts/decisions stay
  in structured SQL; vector memory is strictly derived summaries.
- **Always-on write-conflict detection (ADR-60 D5):** versioned gated writes
  now carry per-target `base_versions` claims — `GateRequest.base_version`
  (single) became a `base_versions` map with `#[serde(default)]` wire
  back-compat and `versioned_targets()` as the single source of truth (move
  claims source+destination, copy claims destination only, copy source
  attributed-but-not-claim-stamped). The supervisor stamps claims at request
  arrival (`stamp_base_versions`), so mismatches surface as retryable tool
  errors (`IpcErrorCode::Conflict` `-32005`) with zero whiteboard rows instead
  of silent last-writer-wins; the legacy single-agent loop now runs through an
  in-process `WriteGate` (`InProcessGateBackend`) with the same semantics,
  falling back to the plain executor with a `warn!` when the session DB pool
  is unavailable. Fresh-create concurrent creates remain last-writer-wins by
  design.
- Configurable multi-agent relationship manager with validated directed rules,
  dependency-ready task scheduling, and per-role provider/model assignments
- Integrated desktop terminal and canonical shell profiles shared by agents,
  validation, and terminal execution
- Host shell discovery plus explicit custom profiles; removed unavailable
  placeholder presets and duplicate discovered-shell UI
- `concerto-shell` typed command runtime foundation with structured results,
  recoverable statuses, context/effect metadata, read-only built-ins, and
  policy-gated external execution adapters
- Categorized evaluation tasks for bug fixes, libraries with tests, CLI tools,
  and small web APIs
- Public test report/checklist and reconciled provider, multi-agent, policy,
  shell, architecture, status, security, and roadmap documentation
- Status-first desktop session UX with quick-start prompts, resumable recent
  sessions, structured multi-agent phase rows, authoritative completion cards,
  compact agent assignments, project Git status, and real view switching
- Plugin capability grant lifecycle (ADR-37): 30-day grant expiry, SHA-256 WASM
  binary hash pinning, and revocation via `concerto plugin list|revoke` and the
  desktop Settings > Plugins section
- `concerto sessions prune` — maintenance-only, opt-in session pruning: requires
  `--older-than <days>` and keeps the newest `--keep <n>` sessions (default 5),
  with `--dry-run` preview and `--all-projects` (default scopes to the current
  project); sessions mapped active are always skipped; the session and its
  dependent rows (messages, events, spend, tasks, checkpoints, transcript) are
  deleted in one transaction, printing exactly what it did; the audit-log
  decision trail is preserved (ADR-40) — its `session_id` link is detached via
  `ON DELETE SET NULL` (migration 021) instead of the rows being deleted

#### Phase 9: Provider Additions & Polish
- OpenCode Zen provider implementation (7th LLM provider) — streaming completions,
  tool-call normalization, credential config via keyring
- Centralized retry/backoff infrastructure — exponential backoff + jitter,
  retry-after handling, cancellation, and an optional elapsed-time fuse
- Agent-loop robustness fixes: cycle detection edge cases, cancellation path hardening,
  budget-aware dispatch refinements
- Desktop screenshot capture feature
- WASM tool plugin Phase 7.1 closure & hardening (capability scoping, shell_exec host function)
- Prompt override UI and advanced settings sections in desktop
- Pre-release remediation: token accounting, memory wiring, CLI subcommands
- **Plugin capability grant lifecycle (ADR-37):** grants expire after 30 days,
  pinned to SHA-256 hash of the approved WASM binary; legacy grants get 24-hour
  migration window. CLI `plugin list` / `plugin revoke` subcommands. Desktop
  Settings Plugins section with revocation UI.
- SHA-256 manifest hash pinning for WASM plugins — binary change invalidates grants
  and forces re-approval on next load.

#### ADR-35 Phase 4: Pipeline Topology & Capability Gating
- `CustomAgentConfig.disabled` flag for runtime topology control: disabled
  built-in specialists and custom agents are absent from the registry and
  from provider/model resolution (deterministic topology: coordinator, then
  built-ins, then enabled custom agents)
- `AgentCapabilities.eval` capability gating the Validator's eval engine,
  with upgrade-safe defaults (existing configs keep validation enabled) and
  a fail-fast "validation disabled" error when off
- Provider/model resolution and tool-calling routing now follow the
  configured runtime topology instead of a hardcoded role list; routing
  accepts a per-role tool-calling set via `with_tool_calling_roles`
- Config entries targeting the Coordinator (constructed in code only) are
  surfaced as load-time warnings instead of silently dropped
- Orchestration Studio: Disabled and Eval Engine toggles per agent, plus a
  validator guardrail warning when eval is off

#### Orchestration Studio UI overhaul
- Pipeline view rebuilt as a real graph canvas: agents as nodes, labeled
  hand-off edges, a collapsed "+ Add hand-off" form, and section_card groupings
- Library gains a collapsed "+ Add agent" form; disabled agents show a
  "Disabled" badge in the list and are dimmed on the pipeline graph; the
  Coordinator shows a "protected" badge in the inspector
- Permissions pane presets are styled and show a "Current preset" caption; the
  toolbar "Load preset…" pick-list is the single reset entry point (the
  duplicate "Reset to standard" control was removed)
- RemoveAgent now guards the Coordinator id at the message level, with a
  regression test; save success/failure feedback moved from inline toolbar
  text to App-level toast notifications

#### Spend surfaces: status-bar chip, Spend Log modal, per-call records (ADR-41)
- Live session spend in the status-bar chip, palette-colored at ≥80% (warning)
  and ≥100% (danger) of the session cap
- Spend Log modal (SubView overlay) listing persisted per-call spend records
- The runtime now publishes the existing `SpendUpdated`/cap events after each
  settled provider call and persists one `SpendRecord` per call (multi-agent
  records carry the root task id)
- Daily-total spend output stubbed (field present, always `None`) until daily
  tracking is enabled

- **muse-spark Zen 500 regression:** `muse-spark-*` is routed to the Responses
  API again via an explicit full-id prefix table (wire dialect follows
  endpoint behavior, not family taxonomy — ADR-66 §5/A2 corrected in place);
  tool-requiring runs on fallback-coverable models proceed via the labeled
  fallback driver instead of being refused, while the plugin hard gate is
  unchanged.
- **Silent tool-call degradation removed (ADR-66):** tool-requiring runs
  either drive tools or fail loud naming provider/model/capability — never
  silent text. Per-model capability resolution (config override > advertised
  flags > family table > provider default) with refusal before spend; the Zen
  Responses path and plugin providers refuse tool-carrying requests instead
  of dropping them (plugins gated to AnswerOnly); `muse-spark-*` no longer
  misroutes to the Muse/Responses dialect; Google weak models gain the
  loose-schema adapter path.
- **Negation veto false-positive (`concerto-core`):** the read-only
  `negation_override` veto now fires only for a **task-level prohibition** — a
  negation-corpus match that stands alone or precedes every explicit action
  keyword. Requirement clauses after an action request ("build X … do NOT read
  it as UTF-8", "must not panic", "don't touch the parser") are constraints on
  the artifact, not prohibitions of the action, and no longer demote explicit
  build/verify requests to read-only (ADR-55 Phase 2d §2a). Reassurance
  markers (`don't panic`, `don't worry`, `don't forget`) never veto. The hard
  read-only wall is unchanged once fired; standalone "stop" lands `AskUser`
  (0.0, still read-only) rather than the veto corpus.
- **Silent empty read-only completions (`concerto-orchestrator`):** when a
  read-only run's provider returns empty text, the completion now synthesizes
  an explanation (read-only + "no files changed" + rephrase hint) instead of a
  bare empty "done" — non-empty model text is never overridden and
  action-capable routes (Execute/Plan) never get the fallback.
- Orchestration Studio no longer rebuilds its graph, loads a tokenizer, or
  writes the full configuration during every UI edit; configuration is saved
  only on explicit request, with visible dirty/success/failure state
- Orchestration Studio now provides bounded, scrollable agent and pipeline
  views; functional relationship add/edit/delete controls; pre-mutation cycle,
  duplicate, and endpoint validation; and synchronized per-agent model choices
- Multi-agent Coordinator now respects task dependencies instead of dispatching
  every specialist at once
- Multi-agent fault containment: specialist provider calls now use configured retry/backoff;
  Coder tool failures are returned to the model for correction instead of immediately
  aborting the run; recoverable subtasks are retried with failure context; exhausted
  recovery is reported as an actionable blocker rather than `INTERNAL_ERROR`
- Multi-agent validation now preserves the selected project context and re-runs validation
  after automatic Coder repairs instead of returning after the first repair attempt
- Filesystem reads now identify missing paths and tell the agent how to create them;
  network-isolated policy profiles permit local shell commands while still blocking
  network-reaching commands
- Token accounting fix for streaming mode (MeteredProvider counts per-chunk delta)
- Memory wiring — working memory snapshot population from real store data
- Desktop gaps from Phase 6 audit: diff viewer hunk Accept/Reject, virtualized diff rows,
  agent graph pan/zoom, markdown rendering (tables, blockquotes), session list wiring
- CLI startup, project root resolution, policy denial handling, subcommand routing
- Shell allowlist escape vulnerability, timing attack in auth, URL parser
- Session-scoped capability grant persistence, text-input focus tracking
- Theme selection persistence across restarts
- EventBus AssistantMessage routing through CLI and desktop
- **Policy engine hardening** (`concerto-core`): precompiled glob regexes cached per
  pattern (no per-evaluation recompilation); structured audit decision recorded at all
  four verdict sites (sandbox, spend, rule, default-deny) for complete audit coverage;
  `evaluate` uses a single `chrono::Utc::now()` timestamp; `validate()` now fails fast on
  uncompilable `CommandPattern`/`SecretPattern` regexes; `ReadOnlyFs` and `NetworkIsolated`
  sandbox heuristics use whole-word matching (no false positives on paths/words like
  `my_http_notes.txt` or `overwrite`); invalid globs are logged instead of silently
  skipped during precompilation
- **Shell tool (`concerto-tools`)**: `ShellConfig` gains an explicit `allow_all` flag;
  `validate_command()` consults the denylist before any allow-all bypass, and
  `ShellConfig::allow_all()` no longer uses `expect()`
- Multi-agent and policy execution now share one spend tracker rather than
  maintaining independent accounting paths
- **Mutex poisoning (production `unwrap()` elimination):** 11 `lock().unwrap()`
  and `.last().unwrap()` calls removed across `coordinator.rs` (4),
  `capability_dialog.rs` (4), `app.rs` (2), `ui.rs` (1), `circuit_background.rs` (1)
  — replaced with `unwrap_or_else` / `unwrap_or` / `if let`.
- **Git path validation:** all git operations now use canonicalized `resolved`
  path after the security boundary check, preventing symlink traversal.
- **Git commit hook quoting:** commit-message punctuation no longer causes
  shell interpretation errors in git hooks (desktop commit dialog).
- **Memory re-index watcher debounce:** 1s debounce on the file watcher with a
  bounded, deduplicated queue and a dropped-hint counter plus rate-limited
  warning on overflow, instead of unbounded queue growth.
- **Size-bounded application log rotation** (`concerto-cli`): rotating app log
  writer with 5 MiB max per file and 2 backups, fail-safe to stderr;
  `concerto logs show` is unchanged.
- **Embedder degradation handling (ADR-39):** when local embeddings fail, no
  zero-vector rows are written on any vector backend (including LanceDB under
  `--features lancedb`); per-project health with exponential backoff (5s→120s);
  semantic search degrades to full-text-only with a user-visible notice (new
  `EmbedderDegraded` event rendered in the CLI) and recovers automatically.
  Also fixes pre-existing LanceDB feature drift (five store methods missing
  `CancellationToken`) and a `spend_summary` COALESCE integer-affinity bug that
  would 500 the `GET /sessions/{id}/spend` API endpoint.
- **Bounded, observed durable event-bus backlog** (`concerto-core`): durable
  subscribers (spend tracking, audit, replay) stay lossless but warn at 4096
  pending events and latch a lag health flag at 65536, surfaced via
  `EventBus::durable_health()`; dead subscribers are pruned on publish and
  subscribe; a one-time warning fires above 32 subscribers.
- **WASM host-function async** (ADR-38, `concerto-plugins`): wasmtime async
  support so host calls no longer block the plugin executor; epoch-deadline
  math corrected so WASM interruption actually fires, and capability-grant
  TTL is enforced per call with a runtime revocation signal
- **Stream and I/O robustness** (`concerto-orchestrator`, `concerto-providers`,
  `concerto-tools`): agent-loop/summarizer streams bounded with first-byte and
  idle timeouts (never retrying after output); lossless UTF-8 streaming decode
  with a WHATWG-compliant SSE parser; git CLI fallback bounded with
  timeout/cancellation and process-group kill on abort

### Security

- Updated transitive async-executor to 1.14.1, fixing the executor-drop
  use-after-free regression and removing the yanked 1.14.0 lockfile entry.
- Raised the Wasmtime 36 LTS minimum to 36.0.20 for RUSTSEC-2026-0424
  (unbounded memory usage when transferring borrowed component resources).
  The plugin host retains its minimal async/Cranelift features, with the
  component model, Winch and pooling allocator disabled; memory64 stays off.
  No advisory exception was added.
- Updated the plugin runtime to Wasmtime 36.0.19 LTS for the Cranelift fixes
  in RUSTSEC-2026-0379/0380, and retired all eight Wasmtime audit exceptions.
  Memory64 remains disabled; tests enforce the 64 MiB allocation/growth limit.
  Updated Tokio, ctutils, rustls-webpki and WebPKI roots to patched releases,
  and replaced the yanked clipboard-win release in the lockfile.
- Shell `allow_all` mode can no longer bypass the denylist, and its construction no
  longer relies on `expect()` (removed a startup panic path)
- Plugin capability grant lifecycle (ADR-37): 30-day TTL prevents indefinite
  approval; SHA-256 hash pinning detects binary tampering; `plugin revoke`
  provides explicit user revocation.

### Changed
- **Dev Windows artifacts:** every `dev` push builds the desktop binary on
  Windows CI and uploads it SHA-named (`concerto-dev-<sha>-*.exe`, 14-day
  retention) — smoke-test binaries are traceable to their commit, no local
  builds required.
- **Dependency bumps (low-risk batch):** `rand` 0.8→0.10 (bench-only
  migration), `tower-http` 0.6→0.7 (no direct usage, recompile), `nix`
  0.26→0.31 (signal APIs unchanged, unix gating intact). All rust-versions
  within MSRV 1.88; zero behavioral delta (3,565/3,565 tests).
- **Dependency bumps (careful batch):** `toml` 0.8→1.1 (zero API fixes
  needed; `toml_edit` stays 0.22, decoupled; new hostile-string save→load
  roundtrip test) and `fastembed` 4→6 (`&mut` embed wrapper; 384 dims
  unchanged — stored vectors valid, no migration; network smoke tests
  committed as ignored). MSRV-safe throughout.
- **Automatic intent gating (ADR-55 Phase 2d, ADR-56 amendment; issue #27):**
  routing is the decision — a high-confidence route (>= 0.7) to one of the
  five action-grantable outcomes (`Execute`/`Plan`/`Verify`/`Review`/
  `Diagnose`) via a deterministic rule hit or the LLM classifier auto-grants
  the same `filesystem`/`git` scopes a confirmed Apply held, with no approval
  dialog, no modal, no click. The plan-approval Apply/Replan dialog is removed
  from the hot path: a confident Execute over a stored plan binding
  auto-Applies the persisted plan hash-verified, loud-failing on drift (never
  silently re-decomposing). Hard read-only invariants are unchanged: the
  negation corpus keeps first-match-wins priority ahead of any model output,
  and a zero-confidence `AskUser` route never grants — with the classifier off
  it still opens the AskUser modal (byte-identical offline chain); with a real
  classification it lands as a read-only answer-only run. Every auto decision
  is audited (`intent_router: auto_granted` with a `{rule, confidence, route}`
  envelope, a `session_events` `RoutingDecided` record, and the `auto_apply`
  plan-decision variant) under one correlation id. Grants stay non-durable,
  Consequential actions stay unconditionally gated (`Deny` is final), and
  spend-cap semantics are unchanged.
- **The Coordinator decides (ADR-35 amendment 2026-09-05):** dispatch authority
  moved from code to the Coordinator. A policy-gated `call_specialist`
  coordinator tool dispatches registered specialists (roster context injected
  into the Coordinator prompt; every dispatch appends an evidence-backed
  whiteboard `Decision` event whose cited ids are validated at append); each
  call materializes a chained `SubTask` node, so the graph records what the
  Coordinator did. The compiled evidence scheduler is removed, the planner is
  demoted to an optional `draft_plan` advisor (never materialized as roles),
  and blueprint staffing equality/stage sequencing are no longer enforced.
  Safety layers are unchanged: write gates, policy engine, VirtualFs, zero-work
  guard, step caps/doom guard (the decision loop counts toward the run cap),
  and the checkpoint/resume ledger.
- Removed subjective capability-tier routing. Explicit provider/model pins are
  authoritative; unassigned routing uses objective tool support and budget data
- Memory documentation and runtime contract now identify SQLite FTS5/vector
  hybrid retrieval, local fastembed embeddings, and line/sliding-window chunks
- Multi-agent exhausted recovery reports blocked/partial outcomes and preserves
  useful progress instead of converting ordinary failures to `INTERNAL_ERROR`
- Iced upgraded from 0.13 to 0.14 (MSRV 1.85 → 1.88)
- Cargo workspace formatting applied across all crates
- Mainline integration of remote feature branches (multi-agent wiring, OpenCode Zen provider, live-test routing/control) into `main`
- `architecture.md` reconciled with 22-crate workspace (was 20), updated plugin
  section to reflect provider/memory adapter plugin support.
- Dashboard page removed (ADR-41): recent sessions now live in Chat's empty
  state; the Dashboard's token-tracking charts and CSV export are gone from
  the desktop UI (the CLI remains the file-export path); the Ctrl+Shift+S
  shortcut is removed
- `crate-graph.md` updated to 22-crate diagram with `test-provider-plugin-wasm`
  and `test-adapter-plugin-wasm` nodes.
- Documentation rework: ADRs renamed to uniform `ADR-NN.md` filenames with
  normalized headers and stale content updated (LanceDB feature gate, Iced 0.14,
  async WASM host functions implemented, superseded statuses); `ROADMAP.md`
  rewritten with the ADR index extended through ADR-40; new `docs/TODO.md`
  pending-work ledger; resolved audit/spotcheck reports retired and historical
  implementation notes archived; `STATUS.md`, `architecture.md`, `README.md`,
  `desktop-cli-parity.md`, `STUB-FINDINGS.md`, and `hybrid-ui-plan.md`
  reconciled with the source tree.

### Removed

- **Legacy install fallbacks are gone.** Config and data directory lookups,
  the environment prefix, and keyring service reads no longer fall back to
  any older name: only `~/.config/concerto/`, `~/.local/share/concerto/`,
  `CONCERTO_*`, and the `concerto` keyring service are read, and only
  `.concerto.toml` is a project file. Configs, plugins, or credentials still
  sitting under an older name are no longer picked up automatically and must
  be moved by hand.

## [0.1.0-alpha] - 2026-07-04

### Added

#### Phase 8: Observability & Evaluation
- Prometheus metrics endpoint (`/metrics`) with counter/histogram/descriptions
- EventBus subscriber in observability exporter processing 6 event kinds
- `ObservabilityManager` coordinating Prometheus exporter lifecycle
- 10-task standard benchmark suite (task1–task10) in `concerto-eval`
- `EvalRunner` with AgentFactory pattern (avoids circular dep with orchestrator)
- Regression detection with 5% threshold in `cargo-eval --baseline`
- 3 multi-agent benchmark scenarios (add-feature, refactor-module, bugfix-hidden-cause)
- `cargo-eval` CLI binary with `--suite` and `--baseline` flags

#### Phase 8: API Stabilization
- utoipa OpenAPI annotations on all API routes
- `/v1/` route prefix with legacy redirect (301)
- `GET /openapi.json` serving generated OpenAPI 3.1 spec
- Swagger UI at `/v1/docs` (gated behind `CONCERTO_API_DOCS=1`)
- Bearer token auth middleware with constant-time comparison
- API key enforcement on non-localhost binds

#### Phase 8: Types & Events
- `ObservabilityError`, `SandboxError`, `EvalError` error types
- Phase 8 `EventKind` variants: observability, eval, API, sandbox, auto-update
- `CostInfo`, `EvalTask`, `BenchmarkResult`, `BenchmarkReport`, `SuiteResult` types
- `SandboxProfile` enum (None, ReadOnlyFs, NetworkIsolated, Containerized)
- `BenchmarkMetric` enum with regression tracking metrics

#### Phase 8: Config & Packaging
- `ObservabilityConfig` with `prometheus_port`, `service_name` fields
- `UpdatesConfig` for startup update check configuration
- Schema migration support for v3 config format
- Release workflow building `.tar.gz` for ubuntu + macos (strip debug symbols)
- Non-blocking startup update check in CLI

#### Phase 7: WASM Plugin System
- WASM plugin types, manifest format, capability system
- Plugin manager with lifecycle management (load, instantiate, drop)
- Capability approval dialog in desktop UI
- Guest SDK (`concerto-plugin-sdk`) for writing WASM plugins
- `shell_exec` host function with `CapabilityScope` enforcement
- Integration tests for plugin loading and execution
- Example plugin (`test-plugin-wasm`) demonstrating tool plugin pattern

#### Phase 6: Rich Desktop UI (Iced 0.14)
- Full-featured markdown chat with GFM table and blockquote rendering
- Syntax-highlighted diff viewer with per-hunk Accept/Reject
- Agent DAG visualization with pan/zoom
- Tool activity log (real-time event subscription)
- Memory explorer with entity and fact browsing
- Settings UI with theme selection, provider config, multi-agent toggle
- Dashboard with token tracking, spend CSV export, charts
- Session list wired to real SessionStore data
- Screenshot capture feature

#### Phase 5: Multi-Agent Orchestration
- `CoordinatorAgent` with 5 specialist agents (Architect, Researcher, Coder, Reviewer, Validator)
- TaskPlanner with hierarchical task graph decomposition
- Write gates preventing specialist cross-talk in shared memory
- Cycle detection with configurable max iteration budget
- Budget-aware routing engine with per-role provider assignment
- Review/validation loops with configurable max cycles
- Multi-agent config schema with spend cap multiplier
- `AgentContext` with working memory, retrieved chunks, budget tracking

#### Phase 4: Layered Memory
- Local retrieval pipeline with line/sliding-window chunking, `fastembed`
  embeddings, SQLite vector storage, and FTS5 hybrid search via reciprocal-rank
  fusion. (Earlier roadmap text named tree-sitter/LanceDB; those were not the
  active implementation.)
- Hybrid search combining FTS + vector similarity (RRF, k=60)
- Entity extraction with LLM summarization
- Fact extraction with language-specific patterns
- Re-index watcher for file system changes
- Staleness detection for embeddings
- Working memory snapshotting for agent context
- Cross-project isolation (vector leakage prevention)
- Migration support with schema version tracking

#### Phase 3: MVP Agent Loop
- Single-agent `AgentLoop` orchestrator
- Basic session persistence (SQLite `SqliteSessionStore`)
- Context budgeting with `TokenBudget` tracking
- `EvalEngine` with test runner auto-detection (Cargo, npm, pytest, make)
- First-run setup wizard with provider configuration
- Iced desktop UI (basic chat interface)
- ratatui CLI with keyboard-driven workflow
- Session undo via git stash snapshots

#### Phase 2: Tools & Policy
- `SimplePolicyEngine` with composable rule conditions
- `VirtualFs` overlay for safe file operations
- Shell tool with command allowlisting
- Git tool (clone, status, diff, commit, log)
- Policy presets (default, permissive, strict)
- Time-window-based auto-approval rules
- Spend tracking with per-session USD/token caps
- SpendGuard enforcing budget limits
- Rate limiting per provider
- Audit log (append-only, SQLite-backed)
- Session replay from event stream
- Plugin API types and capability set definitions

#### Phase 1: Core Engine
- `LlmProvider` trait with streaming support
- Provider implementations: OpenAI, Anthropic, Google Gemini, OpenRouter, Ollama
- `ProviderFactory` for multi-provider routing and selection
- Session persistence with CRUD operations
- Token counting with `tiktoken-rs`
- Cost tracking per call/session
- Model routing profiles with cost, latency, and objective compatibility metadata
- Connection testing for all providers

#### Phase 0: Foundations
- Cargo workspace with 18 crates
- `EventBus` with typed event dispatch (broadcast channel)
- `CoreError` taxonomy with domain-specific error types
- `CancellationToken` threaded through all async operations
- Policy engine trait and foundations
- ADR index (22+ Architectural Decision Records)
- CI pipeline (fmt, clippy, test, deny, audit)
- GitHub mirror release workflow and CI scaffolding

### Fixed
- EventBus lag handling with warning logging
- `SimplePolicyEngine::evaluate()` now correctly wires SpendTracker + RpmLimiter
- `TimeWindowCondition` honors configured timezone via `chrono-tz` (was hardcoded to UTC)
- Agent loop state machine transitions for error recovery
- Memory stale embedding detection and re-index queuing
- Browser/SSO login hanging in desktop (timeout with cancellation)
- Desktop session-switching clears stale agent state
- WASM plugin sandbox resource limits (fuel, memory, call depth)
- Vendor Swagger UI assets to eliminate build-time network dependency
- SSE stream uses BroadcastStream for proper event delivery

### Changed
- `ObservabilityExporter` subscribes to `EventBus` instead of polling
- `EvalRunner` uses `AgentFactory` closure pattern (no circular dep on orchestrator)
- Config schema v3 with `ObservabilityConfig`, `UpdatesConfig`, `ModelSettings`
- MSRV raised to 1.88 for `iced` 0.14 and `wasmtime` compatibility
- `PolicyEngine::evaluate()` signature includes `EstimatedCostUsd` for spend cap checking
- Memory embedder uses local `fastembed` inference; provider-native embedding
  endpoints are not integrated

### Removed
- Stub/dead code across multiple crates identified in pre-release audit
- Comment-only placeholder widget modules in desktop

### Known Issues
- OpenTelemetry OTLP, Langfuse HTTP, and Prometheus metrics exporters are all implemented
  and version-aligned; enable via `ObservabilityConfig`
- Plugin system: only tool plugins are supported; Provider and MemoryAdapter
  plugin descriptors reserved for later phases
- WASM sandbox not yet tested against path traversal, shell injection, or URL bypass attacks
- Memory uses local `fastembed`; provider-native embedding endpoints are not
  integrated
- LSP client/tool abstractions exist but are not registered by default runtimes
- No `.deb`/`.rpm` packaging — only `.tar.gz` binary distribution

## [0.0.0] - 2026-06-01

### Added
- Initial project scaffolding and workspace setup
