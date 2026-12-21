# CLI settings and Studio commands

Run `concerto config help` for syntax. Standard builds automatically select
CLI mode for commands; `concerto --cli` opens the terminal interface.

## Shared configuration

```sh
concerto config keys retry
concerto config show --global
concerto config show --json
concerto config show --example
concerto config get retry.max_attempts
concerto config path --project-scope
concerto config set retry.max_attempts 4 --dry-run
concerto config set retry.max_attempts 4
concerto --project /path/to/project config set memory.enabled false --project-scope
concerto config unset memory.enabled --project-scope
concerto config set model_settings.global_default_model '"model-name"'
concerto config set project_context.enabled true
concerto config set skills.auto_load false
concerto config set mcp.enabled true
concerto config set plugins.enabled true
concerto config set session_spend_cap_usd 10.0
concerto config set policy.rules --file rules-value.toml
concerto config set shell_settings.profiles --file profiles-value.toml
concerto config set model_settings.providers.0.timeout_seconds 120
concerto config set multi_agent.coordinator_prompt --file prompt-value.toml
```

Values are TOML: booleans/numbers are bare, strings are quoted, arrays and
inline tables use TOML syntax. Shell quoting protects that TOML from the
invoking shell. PowerShell/cmd quoting differs; `--file` avoids nested quoting
and reads **one TOML value**, without a key or table header. For example,
`prompt-value.toml` can contain a triple-quoted multiline string.

`config keys` reflects serialized names; use these rather than guessing from
desktop labels. Numeric indexes address existing records. Replace whole
arrays to add/remove/reorder records, or use the lifecycle commands below.
`unset` removes saved values to restore defaults/inheritance. Reads default
to effective values; writes default to global; `--project-scope` writes only
the selected project's `.concerto.toml`. Inspection/dry runs redact env values.

## Project settings and trust

A checkout can supply a `.concerto.toml`. That file could route your source
and conversation to another provider or configure a process to run. Review
it in a local editor before using the project, including API destinations,
credential references, paths, command arguments and spending limits.

```sh
concerto --project ./checkout workspace trust status --json
# Read ./checkout/.concerto.toml and check the reported revision again.
concerto --project ./checkout workspace trust approve REVISION
concerto --project ./checkout workspace trust revoke
```

Replace `REVISION` with the reviewed BLAKE3 digest from `status`. Only
approve settings you understand. Status returns the canonical directory,
revision, approval and the names of guarded sections. It omits setting
values. With no project file the revision is null. A file with an empty
`guarded_keys` list needs no approval. The file must be a regular UTF-8
document of at most 2 MiB. Links and special files are refused.

- Most project settings require approval. These include providers, agents,
  policies, plugins, MCP servers, skills, instruction loading, telemetry,
  relationships and higher limits. A change to any byte, including a
  comment, changes the revision. Review a changed file before retrying.
- Ordinary display and conversation context preferences, disabling memory,
  setting a positive spend cap within your limit and lowering concurrency
  can apply automatically. The project cannot grant itself trust or set
  your shell profile or shell security. Orchestration, custom agents and
  model pins remain global.
- Grants live in your user configuration. A grant is specific to one
  directory and revision. Restoring those exact bytes there restores a
  matching grant until you revoke or replace it. Revoke also works after
  the project file is removed or damaged. Changing settings during a turn
  can block follow-ups. Stop active work separately when revoking.
- You can use `config show --global` and `workspace trust status` before
  approval. Editing guarded project settings with `--project-scope` does
  not approve them. In a script, stop if a revision is unapproved. Never
  pipe an unchecked revision directly into the approval command.

Approval covers the configuration document. Referenced programs, remote
providers and file contents can change independently. Keep normal tool
approvals, credential boundaries and operating-system protections in place.

## Project instructions

`concerto config set project_context.enabled true` includes the user
configuration directory's `AGENTS.md` and the project root's `AGENTS.md`
in prompts. This is off by default. Review both files before enabling it.
Project instructions take precedence on conflicts. This setting is
independent of approval for `.concerto.toml`.

To override the global file, set `project_context.global_path` to an
absolute path or use `~/` for your home directory. Other relative paths
are rejected. The default follows the platform configuration directory.

Use regular UTF-8 files. Concerto skips missing and empty files. A symlink,
special file, invalid text or a byte budget too small for headings can
cause a read error. Work mode warns and continues with available rules.
`--read-only` and `--plan` stop before sending a prompt on such errors.

`project_context.max_bytes` limits the combined section in bytes, including
paths, headings and truncation markers. The default is 32,768 and the
maximum is 1,048,576. When a file is shorter, the other can use its spare
space. Truncating the project file disables the optional coordinator
reminder to update it.

## Agents and advisory blueprints

```sh
concerto agents list
concerto agents show coder
concerto agents set coder capabilities.shell false
concerto agents set coder disabled true
concerto agents set coder can_cover '["implement", "review"]'
concerto agents set coder prompt_sections.system_instructions '"Prefer small patches."'
concerto agents clone coder second-coder
concerto agents import agent.toml
concerto agents remove second-coder --yes
concerto blueprint list
concerto blueprint show > blueprint.toml
concerto blueprint select tdd
concerto blueprint import blueprint.toml
```

Import accepts the same flat per-agent TOML file as Desktop, including its
per-file `schema_version`. Edit long prompts in that file and import it back.
Cloning preserves settings/model selection and gives a new identity without
adding topology references. Removal cleans global assignment/relationship/
blueprint references; invalid remaining blueprints are rejected. The
Coordinator is runtime-owned; its supplementary prompt is
`multi_agent.coordinator_prompt`. Blueprints remain advisory.

## Providers and keys

```sh
concerto providers list
concerto providers list --json
concerto providers add work openai https://api.openai.com/v1
concerto credentials set providers/work/api_key --prompt
concerto credentials status providers/work/api_key
concerto providers refresh work
concerto config set model_settings.providers.0.model '"model-name"'
concerto providers remove work --yes
concerto credentials delete providers/work/api_key --yes
```

Provider types: openai, anthropic, google, openrouter, nim, ollama, opencode.
For an existing route, read its `keyring_key` rather than assuming an account.
`--stdin` supports secret-manager piping. Keys cannot be supplied as arguments.
Remove agent/fallback assignments before removing a provider; deleting its
configuration does not delete its keychain credential.

## Desktop settings

The desktop Settings dialog edits the global user profile. Chat can use
other providers from an approved project. A provider ID alone cannot
identify an endpoint across these two scopes. If the project overrides
a destination, use a project that follows your global settings to refresh
that provider's global model list.

A session spending cap must be finite and greater than zero. Leave it
blank for no cap. Invalid input or a write failure keeps the settings
draft open. Correct the value and save again, or discard all changes,
including hidden sections. Theme and font changes apply immediately.

## Session spending

Use `concerto config set session_spend_cap_usd 5.0` to set a five-dollar
estimate for a session. Omit the setting for unlimited spending. For
multi-agent work the default `[multi_agent]` value of
`spend_cap_multiplier = 3.0` makes that limit $15. Set the multiplier to
`1.0` to keep the same cap across modes. Questions and plans use the
single-agent cap. Switching modes keeps the session's accumulated cost.

A session at or above its effective limit stops before another request.
Concerto estimates the cost of the full prompt, including history and
tool schemas, before single-agent requests and coordinator decisions.
It can lower the requested output limit to fit the remaining amount.
If even one output token would be too expensive, try less context or a
cheaper model. A blocked headless run exits with code 4 and returns
`status = "blocked"`. The report covers usage in this invocation.
A refusal before any provider call has empty provider metrics.

Treat this as a local estimate. Provider tokenization, pricing and
reported usage can differ, and the response in progress can exceed the
cap. An interrupted call may have no reported usage. Resuming depends on
saved usage and separate processes do not reserve a shared balance.
Specialists have their own reservation checks. Set any hard billing
limit at the provider.

## Structured TUI settings

F1/Ctrl+P → **Manage providers, agents and policy** (or command-mode `o`)
opens the structured settings browser, including MCP and all config sections.
Enter opens an object or array; `e` edits the selected value. Strings use a
plain multiline editor; other values use JSON. Arrow keys, Home/End,
Backspace/Delete, Enter and bracketed paste edit the draft. Ctrl+S validates
and saves; Esc asks before discarding it. Validation errors keep the draft.

`g` switches global/project scope; project mode shows effective values and
saves project overrides. Agent fields remain global and save to canonical
agent files. Roster membership changes use `agents import/clone/remove`.
Environment values remain hidden and are changed through CLI commands.
Refresh with `r` after an external edit: stale drafts are rejected instead of
overwriting newer settings. Config changes apply to the next run, and project,
environment or startup overrides may take precedence over a global save.
Use JSON `null` to remove a config override and restore inheritance.

## Memory commands

```sh
concerto memory list --json
concerto memory search "authentication" --type function --limit 50 --json
concerto memory show CHUNK_ID --json
concerto memory delete CHUNK_ID --yes
concerto memory reindex
concerto memory graph
concerto memory explain CHUNK_ID
```

The TUI command menu (F1/Ctrl+P) includes **Memory explorer**; command mode
also opens it with `e`. `/` edits a search, Enter applies it, Tab/Shift+Tab
cycles entry types, and Enter on a row opens its full content and metadata.
Use paging or Home/End in details. `d` asks for confirmation bound to the
selected chunk ID; only `y` deletes, while `n`/Esc cancels. `r` refreshes and
`R` re-indexes with the configured project exclusions. Esc returns to the list
and then chat, preserving the chat draft.

Search uses the same memory retrieval service as Desktop. Inspection and
deletion are explicitly project-scoped, including when a global memory entry
has the same ID. Re-indexing can restore file-backed chunks previously deleted
from retrieval. Memory must be enabled; standalone commands initialize the
normal memory subsystem, may start indexing, and obey its instance lock. The
TUI reuses a running project's initialized store. Closing cancels pending
work and discards late results. JSON returns full content with escaped control
characters; `--limit` is bounded to 1–1000 and defaults to 200.

## Extension and shell commands

```sh
concerto extensions skills list
concerto extensions skills show pack-id
concerto extensions skills create skill.toml /path/to/skill-packs
concerto extensions skills edit pack-id updated-skill.toml
concerto extensions skills disable pack-id
concerto extensions skills enable pack-id
concerto extensions skills remove pack-id --yes
concerto extensions mcp add server.toml
concerto extensions mcp set server-id args '["argument with spaces"]'
concerto extensions mcp set server-id timeout_secs 60
concerto extensions mcp probe server-id
concerto extensions mcp disable server-id
concerto extensions mcp remove server-id --yes
concerto plugin installed
concerto plugin install plugin.wasm
concerto plugin install plugin.wasm --replace
concerto plugin list
concerto plugin revoke plugin-id
concerto plugin remove plugin-id --yes
concerto shell list
concerto shell test PROFILE_ID
concerto shell select PROFILE_ID
concerto shell managed install /path/to/bash
concerto shell managed verify
concerto shell managed export runtime-manifest.json
concerto shell managed import runtime-manifest.json
concerto shell managed remove --yes
```

MCP input files are flat records with `id`, `command`, optional `args`,
`enabled`, `env`, `timeout_secs`. Credential-like `env` keys must be
`keyring:<account>` references — plaintext credential values are rejected when
the record is saved (see [mcp.md](mcp.md)). Skill create/edit accepts the
shared full SkillManifest: id/name/version/description, optional instructions,
instructions_path, tools/resources. SKILL.md-only edits remain file-based;
removing a skill keeps recoverable manifest backups.

Install/enable operations do not turn on master subsystem switches. Plugin
install does not grant capabilities. MCP probes explicitly start the configured
program, list tools, then stop it without changing saved switches.
Choose a shell profile ID from `shell list`; detected IDs depend on the host.
CLI runs build a fresh plugin manager. Restart Desktop after changing installed
plugin files through these commands; its runtime manager is retained across runs.

## Headless runs

```sh
concerto run "fix the failing test" --json --timeout 600
cat prompt.txt | concerto run - --project /path/to/project
concerto run -m --approvals auto "refactor the parser"
concerto run "fix the failing test" --json \
  --run-id nightly-42 --events-json run.ndjson --report-path run.json
```

`run` executes one agent task without a terminal and exits with a status code
an external orchestrator can branch on
(`crates/cli/src/dispatch/run.rs`). `PROMPT` is one shell-quoted argument
(several words are joined), `-`, or omitted — the last two read piped stdin;
a terminal with no prompt exits 1. Options are `-p/--project DIR`,
`--new` or `--resume ID|active`, `--provider ID`, `--model MODEL`, `--file PATH`,
`--read-only` or `--plan`, `-m/--multi-agent`, `-f/--fast` (skip memory retrieval), `--json`,
`--approvals deny|auto`, `--timeout SECS`, `--run-id LABEL`,
`--events-json PATH`, and `--report-path FILE`; they must follow `run`.

`--json` prints exactly one compact object on stdout with the keys `mode`
(`single`/`multi`), `status`, `session_id`, `run_id`, `provider_error_class`,
`provider_metrics`, `recording`, `verification`, `final_message`, `files_modified`, `tool_call_count`, `tokens_in`,
`tokens_out`, `cost_usd`; diagnostics go to stderr. `run_id` echoes the
`--run-id` label (`null` when not supplied). `provider_error_class` is a
machine-readable class code for provider-family terminal failures (e.g.
`PROVIDER_RETRIES_EXHAUSTED` when provider retries are exhausted) and is `null`
for other terminal errors (e.g. missing provider configuration,
max-iterations); the human-readable detail stays in `final_message`.
Argument parsing itself — an unknown flag, a bad `--timeout`, or a
missing `--project` directory — is the one failure not guaranteed to produce
that object: the message goes to stderr and the exit code is 1. Text mode
prints the final message on stdout and `status: … (exit N)` plus the
session/files summary on stderr.

Exit codes are `0` done, `1` error, `2` needs_user, `3` awaiting_approval,
`4` blocked, `5` iteration_cap and `6` timeout. Ctrl+C exits `130` and
Unix SIGTERM exits `143` during execution. See
[interrupted runs](#interrupted-runs) for cancellation and cleanup.

### Reading test results and recovering a run

`verification` contains the checks observed for this invocation. A null value
means no snapshot was available, for example after a startup failure. An
empty array means the snapshot contained no checks. Neither establishes a
pass. Each check includes its verifier, command label, relative path when
available, typed outcome, consistency flag, exit code, duration in
milliseconds and whether the project test output was incomplete. Metadata
can be null. Raw test logs stay out of this array.

Inspect the whole result before accepting a change. Even exit code zero
from a test process can accompany a failed check if capture was incomplete.
Outcomes include `passed`, `failed`, `skipped`, `unavailable`, `error` and
`cancelled`. A missing typed outcome or `inconsistent: true` needs review.
The array reports observed results. It does not certify freshness after
subsequent workspace changes.

```sh
concerto run --new --json --report-path task.json "Fix the parser and run the tests"
jq '{status, session_id, files_modified, verification, tool_calls}' task.json
concerto run --resume "$(jq -er .session_id task.json)" --json \
  "Read the current files, repair the failing check and rerun the tests"
```

Use the follow-up after inspecting the first result. `tool_call_count`
includes failed attempts. Review each tool's `success` and `failure` in
the report. For `workspace.conflict`, read the current contents and
reconcile external edits before retrying a write. A blocked run can
already have changed files.

An explicit provider output limit, refusal, pause, invalid call or other
incomplete response ends that turn with a provider error. Affected codes
include `PROVIDER_OUTPUT_LIMIT`, `PROVIDER_RESPONSE_FILTERED`,
`PROVIDER_TURN_PAUSED`, `PROVIDER_INVALID_TOOL_CALL`,
`PROVIDER_MALFORMED_RESPONSE`, `PROVIDER_RESPONSE_FAILED` and
`PROVIDER_INCOMPLETE_RESPONSE`. The harness accounts for reported usage
and discards pending tools from that response. It does not automatically
retry these verdicts. A provider transport interruption has its own retry
rules. Before resuming, check what earlier turns already changed.

### Run exports

The three observability flags are opt-in, file-based side channels — stdout
stays reserved for the single result object. A value starting with `-` is
rejected for all three (mid-form missing-value guard); `--events-json -` is
rejected with a dedicated message.

Use separate files in trusted, writable directories. A shared destination,
including a path through a directory alias, fails with exit 1 before either
export or task starts. Concerto replaces each output with a fresh file
(mode `0600` on Unix), even when a previous file had wider permissions.
It refuses final symlinks, read-only files and special files. A hard link
elsewhere still points to the old contents. Use a new path for each run
if another process follows progress by file descriptor.

- **`--run-id LABEL`** — caller-supplied correlation id: trimmed, non-empty,
  at most 128 characters, no control characters. Echoed as `run_id` in the
  stdout JSON, the report, and every events line; `null` when not supplied.
- **`--events-json PATH`** — live NDJSON progress while the run executes,
  opened before dispatch. Each line is a flushed JSON object
  `{"seq","ts","run_id","event":…}` with strictly monotonic `seq`; run events
  are externally tagged (`{"<variant>":…}`), a `heartbeat` line arrives every
  10 s during quiet periods, and the run always ends with a terminal
  `run_finished` line carrying `status`, `exit_code`, and `session_id`. A hard
  kill may truncate the trace mid-file (flushed lines survive; the last line
  then is not `run_finished`). Multi-agent tool activity is visible here even
  though the report's `tool_calls` is `[]` for multi-agent runs. An unopenable
  path is a normal error outcome (exit 1) reported through the usual JSON
  contract.
- **`--report-path FILE`** — publishes the stdout object plus an ordered
  `tool_calls` array at the end of a run. This includes single-agent
  attempts observed before an error, timeout or cancellation. Multi-agent
  runs report `[]`. The CLI writes the complete report before replacing the
  old one. A failure, including a redirected report directory, warns on
  stderr and leaves the previous report and task exit code intact. Check
  `run_id` before consuming a reused report path.

The stdout JSON and report carry `recording.status` independently of the task's
`status`: `complete`, `incomplete`, or `unknown`, covering the session event log
and display transcript. Each recorder outcome includes
its dropped-event and failed-write counts, recorder failure, and whether its
integrity status was saved. A successful task keeps its execution status and
exit code even when recording is incomplete; its human summary includes a
warning. Require both `status == "done"` and `recording.status == "complete"`
when automation needs completed work with both recordings intact. Separate
provider-history, spend and policy-audit writes are outside this status.
Error and timeout responses include the recorder results when cleanup
completed. Missing results are `unknown`. Inspect the session's
`RecordingFinished` events for saved recorder reports. The optional event
export is a separate subscriber and cannot certify session recording integrity.

The default `--approvals deny` refuses actions that need approval. The
shell security settings can require approval for an ordinary file write.
When approval blocks completion, the run reports `awaiting_approval`
(exit 3). A timeout, signal or runtime error can still stop the run.
`--approvals auto` consents to approval requests in trusted environments.
It warns on stderr and leaves explicit policy denials in force.

Runs read the layered configuration and write to the same sessions/audit
database as the TUI, so they can be inspected afterwards with
`concerto sessions show SESSION_ID`, `concerto sessions events SESSION_ID`,
`concerto audit SESSION_ID --json`, and
`concerto sessions runtime SESSION_ID --json`.

## Interrupted runs

`--timeout SECS` starts after CLI setup. Expiry reports `timeout` (exit 6).
While the agent is running, Ctrl+C or Unix SIGTERM reports `cancelled` (exit
130 or 143). The CLI requests cancellation and gives the runner up to ten
seconds to settle usage, flush history and close the recorders. The stop
reason wins even if the runner finishes during cleanup. Startup, blocking
system calls and final output can add wall time. After settling the run, the
CLI allows up to one second for the session database to close and one second
for runtime workers to finish. A database close timeout warns on stderr
without changing the result.

Use the returned `session_id` to inspect the correct conversation with
`concerto sessions show ID --json`. The ID stays null if startup did not
return a session. Single-agent output includes completed provider usage
and observed tool attempts, including refused actions. A refused write
does not add a modified file. The coordinator can supply settled metrics
on an error. An interrupted action may have an unknown result, especially
if cleanup ran out of time. Check files and history before retrying.
Cancellation leaves completed edits in place.

## Attaching project files

```sh
concerto run --read-only --file README.md --file 'Cargo.toml#L1-L18' --json "Compare the descriptions"
concerto run --file 'src/parser.rs#L97' "Fix the handling of escaped quotes"
```

Repeat `--file` up to eight times. Paths are relative to the selected
project root. Quote paths with spaces. Use `./` before a leading dash.
The optional `#L` suffix selects a line or an inclusive range of up to
400 lines, starting at line 1. A range must fit completely. A range
can come from a UTF-8 file up to 8 MiB. All selections together must fit
in 64 KiB of text and 96 KiB after encoding the context as JSON.

Each selection is a governed filesystem read. A denial, missing file,
binary input or incomplete selection stops the request before inference.
Use separate paths for event and report output. The attachment reads
appear in the policy audit and are separate from the model's
`tool_call_count`.

The current turn sends the text to the selected model as untrusted data.
In multi-agent mode the coordinator receives it and can share information
with specialists. The original prompt remains separate. When files are
requested, stdout JSON and the report include an `attachments` array
with `path`, `bytes`, the full file's BLAKE3 `content_hash` and
`start_line` and `end_line` (both null for whole files). The array is
empty if resolution fails.

The attachment itself stays out of saved chat history. A reply, an edit
or a later tool result can still contain the same text. Review the files
and provider before sending, especially if they contain private data.
To send a file again on resume, supply `--file` again.

## Inspection and planning

In terminal and desktop chat, begin a message with `/ask` (or
`/read-only`) or `/plan`.

```text
/ask Where are request timeouts enforced?
/plan Add a timeout option and cover it with tests.
```

These commands use only the selected provider. Any follow-up queued
while the turn runs remains in the same mode. Wait for the turn to
finish or stop it before switching modes. After it finishes, an ordinary
message starts a work turn, which can use tools and resume pending work.
Use the command again to keep inspecting. Opening the terminal restores
an existing session without initializing Git or starting a new session.

For a script, use the equivalent flags.

```sh
concerto run --new --read-only "Where are request timeouts enforced?"
concerto run --plan --json "Plan a change to the default timeout and its tests"
```

Use `--read-only` for an explanation and `--plan` for an advisory proposal
with affected paths, risks and verification steps. Each requires a single
agent. Choose one flag and omit `--multi-agent` and `--approvals auto`.
JSON and reports retain `mode=single` and add `inspection` with value
`read_only` or `plan`. A direct answer can finish in one request without
tools. An empty answer returns `blocked`.

The only available tool is `filesystem`, restricted to `search`, `read`,
`list` and `exists` under the project's normal policy. Inspection skips Git
initialization, environment command probes, project tests, extensions,
memory indexing, delegation and checkpoint execution. A resumed session
contributes its conversation history. An outstanding execution checkpoint
is left alone. A plan grants no permission to apply changes.

Normal configuration and enabled project instructions still apply. The
selected built-in provider can receive prompts, history and file contents.
Check the project's configuration and the provider before sharing sensitive
content. Sessions, audit and usage records are written as usual. Explicit
`--events-json`, `--report-path` and shell redirections can write files to
paths you specify.

For an actual edit, start a separate work turn without either flag. The
headless single-agent work loop requires evidence of a change. After two consecutive
text replies without such evidence it stops. Its single corrective prompt
stays out of the stored user history.

## One-turn provider and model selection

```sh
concerto providers list --json
concerto run --provider work --model gpt-4o --json "Fix the failing parser test"
concerto run --model gpt-4o --multi-agent "Explain the parser changes"
```

Replace `work` and `gpt-4o` with values from the local listing. Each entry in
`providers` includes an ID, provider type, primary model and a `models` array.
The list includes configured, cached and built-in model names. It makes no
network requests and excludes API keys, keyring names and endpoint URLs.
`default` contains the resolved provider ID and model, or is null with a
`default_error` explaining why no configured route resolved. The listing
does not test credentials or remote model availability.

| Options | Destination for this turn |
| --- | --- |
| Both | Require the named provider to offer the requested model. |
| `--provider ID` | Use its primary model. If unset, require that it offers the global default. |
| `--model MODEL` | Select the first configured provider offering the model. |
| Neither | Resolve the global default or, if unset, the first provider's primary model. |

Unknown selections stop before the prompt is sent. Configure a custom
model as a primary or extra model, or refresh discovery. A selection
applies to the current turn, including when resuming an older conversation.
It leaves configuration and the session's original model label unchanged.
For a key-only environment setup, omit both flags. Plugins use their manifest
model. The coordinator requires a provider in `model_settings`.

In multi-agent runs these options choose the coordinator and the default
for unassigned specialists. Separate specialist assignments and the
configured fallback ladder can use other endpoints. The result and report
include `provider_metrics`, the runtime's usage records with provider,
model, agent ID, tokens, cost and latency. A single-agent loop reports
one aggregate across its requests. The array length is not a request
count. The array is empty when the runtime returns no records. A null
agent ID denotes the root.

## Session selection

| Command | Conversation | Changes active session |
| --- | --- | --- |
| `concerto run PROMPT` | Continue this project's active session, creating one if necessary | Only on creation |
| `concerto run --new PROMPT` | Start fresh and persist a new ID | No |
| `concerto run --resume ID PROMPT` | Require that exact ID in this project | No |
| `concerto run --resume active PROMPT` | Require an existing active session | No |
| `concerto sessions resume ID` | Select the session's project and open the TUI | Yes |

Choose at most one selector. Put `--` before a prompt that starts with a
dash. A headless run with `--project DIR` leaves the saved project selection
alone. For interactive resume, an explicit project must match the stored
project. A selection error or failed history read stops the run before tool
startup or a provider call. An invalid ID format is an argument error.

Each headless turn uses its own approval settings. Sessions still share
project files, project configuration and project memory. Use a separate
worktree for filesystem isolation. A follow-up adds a new user turn to the
selected conversation. Existing checkpoint and approval rules still apply.

`concerto sessions list --json [--limit N]` returns the project, its
`active_session_id` (null when unset), and a `sessions` array ordered by
creation time. The limit defaults to 20 and accepts 1 through 200. Each
row includes the session ID, UTC creation time, original provider and model,
message count, token totals and cost. The active session may be older than
the displayed rows.

`concerto sessions show ID --json` exports the ID and ordered `messages`
with `role` and `content`. It omits reasoning, replay metadata and structured
tool payloads. Treat the text as private since prompts and responses may
contain source code or credentials. An unknown ID returns a nonzero exit code.

### Search and fork a conversation

```sh
concerto sessions search "parser" --limit 5 --json
concerto sessions show SESSION_ID
concerto sessions fork SESSION_ID --through 4 --json > branch.json
concerto run --resume "$(jq -er .session_id branch.json)" --plan "Review the next steps"
```

Search matches literal user and assistant text in the current project.
Matching ignores ASCII case. Queries accept 1–160 characters and must
contain nonblank text. Use `--` before a query starting with a dash.
The default limit is 20 matches, with a maximum of 200. JSON returns
`matches` and `has_more`. Each hit includes a session ID, role, excerpt
(up to 240 characters) and one-based message number. The number counts
all roles, matching `sessions show`. Reasoning and structured tool fields
are excluded from the search. Treat excerpts as private.

A fork copies the selected project's root conversation through the given
message, inclusive. Omit `--through` to copy the entire conversation.
The copy is transactional and preserves provider history, including private
replay fields. `sessions show NEW_ID --json` records the source and fork
point under `forked_from`. The source and active selection stay unchanged.

The new session starts with its own spending totals and runtime state.
It inherits no pending approvals or write permissions from previous file
reads. Read files again before editing. An interrupted historical call may
have an unknown outcome. Check the workspace before requesting another
action. Both sessions share the same files. Forking a conversation creates
no filesystem snapshot and rolls back no edits.

## Runtime inspection

```sh
concerto sessions list
concerto sessions runtime SESSION_ID
concerto sessions runtime SESSION_ID --json
concerto sessions runtime SESSION_ID --view decisions --limit 20
concerto sessions runtime SESSION_ID --view world --json
concerto sessions runtime SESSION_ID --view diagnoses
concerto sessions runtime SESSION_ID --view suitability
concerto sessions runtime SESSION_ID --view topology --json
concerto sessions runtime SESSION_ID --view evidence
concerto sessions runtime SESSION_ID --event EVENT_ID --json
```

Open the TUI inspector with **F1, then i** (or **Esc, then i**) for the active
session. Switch views with Tab/Shift+Tab, Left/Right, or keys 1–7: overview,
topology, decisions, evidence links, world model, diagnoses, suitability.
Switching views reuses the loaded checkpoint; `r` reloads it and keeps the
selected view. Use Up/Down or `j/k` to scroll, Page Up/Down to move one visible
page, Home/End to reach the start/end, and Esc to return to chat. Scrolling is
clamped to the report, including after terminal resize.

In the evidence view, `[` and `]` select a referenced event and Enter opens its
full stored record. The picker deduplicates and sorts decision citations,
fact/grounding/contradiction IDs, and artifact/question references. The selected
ID stays visible above the detail. Esc returns to the reference view; `r` reloads
an open event. Closing, changing selection/view/session, or refreshing cancels
the previous lookup so late results cannot replace the new selection.

Both frontends use the shared checkpoint projection and suitability ranking.
This shows **persisted checkpoint data**, not live Coordinator state; completed
or cleared checkpoints may have no inspection data. It does not pause, resume,
dispatch, or modify a run. Command mode can inspect alongside a running frontend:
its database connection is read-only and performs no initialization, migrations,
retention, recovery, or encryption setup. Pending encryption setup must be
completed by normal application startup; existing keys are required.

`--view` accepts `all` (default), `topology`, `decisions`, `evidence`, `world`,
`diagnoses`, or `suitability`. `--limit` is 1–1000 (default 50), applied to each
history and evidence-bearing decision list newest first, and to agents per
suitability class best first. The topology and world-model collections remain
complete so limits cannot sever graph edges or hide fact provenance.

Topology includes task IDs, parents, agent roles, descriptions, saved statuses,
declared dependencies, deliverables, and directed edges from prerequisite or
context provider to consumer. A saved `Running` status does not prove the task
is currently running. Evidence links include fact summaries with their original
status, grounding and contradiction references, artifact/question references,
and decision citations. These are checkpoint references; full whiteboard event
bodies are not loaded or independently verified by this view.

Use `--event EVENT_ID` (without `--view` or `--limit`) to resolve a full record
on demand. It reads the durable whiteboard event log through the same read-only
connection, scoped to `SESSION_ID`. JSON returns `source: "whiteboard_event"`,
`found`, and `event`, including payload, kind, agent, sequence numbers, causation,
hashes and timestamp. Missing IDs, references that identify decisions instead
of log events, and IDs belonging to another session return `found: false` with
`event: null` (successful lookup, no matching record). Storage failures and
unknown sessions still exit nonzero. Details can be read without a checkpoint;
a stored event can be newer than the checkpoint and is not a fresh verification.

JSON schema version 1 gains additive `topology` and `evidence` data sections and
task/edge/evidence-decision totals. Existing sections remain unchanged. JSON
includes `schema_version`, `session_id`, `source`, `empty`,
`limit`, unfiltered `totals`, and the requested `data` sections. Unknown sessions,
unavailable storage, and invalid checkpoints exit nonzero; an existing session
without a checkpoint returns an empty report. Inspection needs no provider or
setup wizard. Evidence references remain intact in the output.

## Appearance

### Terminal navigation and editing

The TUI separates the conversation, message composer, keyboard hints and run
status into their own rows. The composer grows for multiline drafts and keeps
the cursor visible when text is longer than the terminal width.

| Action | Keys |
|---|---|
| Open the command menu from chat | `F1` or `Ctrl+P`; `?` in browse mode |
| Choose a menu item | Up/Down, then Enter; Esc closes without changing the draft |
| Switch between typing and browsing | Esc |
| Send the current message | Enter, when no run is active |
| Insert a newline | `Ctrl+J` (Alt/Shift+Enter also works when reported by the terminal) |
| Edit within a draft | Left/Right, Home/End, Backspace/Delete |
| Read earlier/later conversation | PageUp/PageDown; Up/Down or j/k in browse mode |
| Jump to the oldest/latest output | Home/End in browse mode |
| Cancel a run / quit when idle | `Ctrl+C` |

Bracketed paste inserts text into the draft without sending it. Approval,
intent and plan prompts retain priority over pasting and navigation shortcuts.
While a run is active, the composer keeps the next draft until it can be sent.
Opening settings or cancelling project selection preserves the draft.

Chat follows the latest output until you scroll back; new output leaves your
reading position in place. Returning to the bottom resumes following. Sessions,
agent models, tool history and the command menu scroll their selected row into
view. Tool history supports Up/Down, Home/End and `c` to clear the displayed log.

### Theme and motion preferences

```sh
concerto config set display.theme '"Slate"'
concerto config set display.reduced_motion true
concerto config set display.animated_terminal_title false
concerto config set display.muted_agents '["reviewer"]'
concerto preferences show
concerto preferences set ui_theme Slate
concerto preferences set ui_font_size 16
```

`display.theme` controls CLI colors. `preferences ui_theme/ui_font_size`
controls Desktop's existing startup store (font size 12–20). Close a running
Concerto instance before editing a locked preferences store.

Changes follow existing next-run/startup semantics. Project/env/startup flags
may override saved values. See [the capability plan](desktop-cli-parity.md)
for the interaction checklist and runtime boundaries.


## Reading a line range

The agent can ask the `filesystem` tool for a whole file up to 1 MiB or for
one page of a UTF-8 text file up to 8 MiB. To request lines 20 through 35
inclusively, use the following arguments.

```json
{"operation":"read","path":"src/main.rs","start_line":20,"end_line":35}
```

Line numbers start at one. A page holds up to 400 complete lines and
64 KiB. If the byte limit would split a line, the page ends earlier.
A single line too large to fit causes an error. Use `next_start_line`
to continue when present. The result reports the actual range, total
line count and whether this was a partial read. Its `content_hash`
covers the full file, including lines outside this range. Changes between
pages require starting over if a consistent snapshot matters.

## Exact text edits

For a small change to an existing file, the agent can use the `filesystem`
tool with a unique literal match. An empty `new_string` deletes the match.

```json
{
  "operation": "write",
  "path": "src/main.rs",
  "old_string": "let enabled = false;",
  "new_string": "let enabled = true;"
}
```

The tool first requests a policy-governed read. If the match is missing,
empty, repeated or identical to its replacement, the operation fails.
Include adjacent text to disambiguate a match. Whitespace and line endings
must match exactly. Leave out `content` and `content_b64` for this operation.

For an exact replacement, Concerto pins the revision it read, evaluates the
complete proposed file under write policy and checks the revision again
before replacing the file. A model can also pass a prior read's
`content_hash` as `expected_content_hash` on a text write. Review changes
and read again after a conflict. Inputs and results are limited to 1 MiB of
UTF-8 text without NUL bytes.

Publication replaces the directory entry. On Unix the new file retains
ordinary permission bits. Other hard links continue to refer to the previous
file. Coordinate external writers because another process can still race
the last check. Concerto does not automatically revert a completed write.

## Workspace files and context

These commands require no provider. Put startup options such as `--project DIR`
before `workspace`; its operands, including `--`, belong to the command.

```text
concerto --project DIR workspace list [SUBDIRECTORY] --json
concerto workspace read src/main.rs --json
concerto workspace read src/main.rs --raw > edited.rs
concerto workspace read src/main.rs --lines 40-62 --json
concerto workspace search "TODO" src/main.rs src/lib.rs --json
concerto workspace search "AgentLoop" crates --recursive --json
concerto workspace search "Cargo.toml" . --recursive --paths --json
concerto workspace search 'fn +run_[a-z_]+' crates --recursive --regex --glob '*.rs' --max-results 10
concerto workspace search 'FIXME' src/lib.rs --ignore-case --json
concerto workspace context src/main.rs src/lib.rs --json
concerto workspace write new.rs --stdin --create --yes < edited.rs
concerto workspace write src/main.rs --stdin --expect REVISION --yes < edited.rs
concerto workspace delete obsolete.rs --expect REVISION --yes
concerto workspace diagnostics src/main.rs --json
concerto workspace hover src/main.rs 10 4 --json
concerto workspace definition src/main.rs 10 4 --json
concerto workspace completion src/main.rs 10 4 --json
concerto workspace references src/main.rs 10 4 --json
```

For external editing, retain the `revision` returned by `read --json`, export
with `read --raw`, then open the exported buffer in your preferred editor. Its
find/replace, undo/redo, indentation and navigation work normally. Review the
edited buffer and import it with `write --stdin --expect REVISION --yes`. A
changed original is rejected; reload and reconcile before retrying. `--raw`
requires redirected stdout; JSON safely escapes terminal controls. Keep the
buffer until the write succeeds. Concerto does not launch an ambient `$EDITOR`
command, and no shell-string parsing is involved in the import.

All workspace file operations go through the shared policy/executor and audit
path. Explicit mutation commands supply operator approval, while policy denials
remain binding. Saves preserve exact text bytes. A create-only save refuses
an existing file even if it appeared while approval was pending. Edits and
deletions check the revision again just before changing the file on disk.
Reload after a conflict. Coordinate other writers during the final operating
system call. A completed mutation has no automatic undo. Agent-staged
changes still use the existing TUI Review changes screen.

Editable reads require UTF-8 text up to 1 MiB. For a larger document,
`--lines FIRST-LAST` selects up to 400 whole lines (64 KiB) from a source
up to 8 MiB. Positions start at 1 and include both endpoints. Follow
`next_start_line` to continue. Use a complete read to obtain an editable
revision. Raw export requires a complete document.

Context accepts 1–32 explicit paths and at most 4 MiB total. Search
accepts 1–32 explicit files or one directory with `--recursive`. Use `--`
before filenames or queries that start with a dash. Each matching line
returns its first match with one-based line and character positions.

Search defaults to case-sensitive literals. Use `--regex` for a Rust regular
expression or `--ignore-case` for Unicode case-insensitive matching. The two
options work together. The query stays literal when only `--ignore-case` is
set. Patterns match one line at a time. Recursive queries and patterns using
either option are limited to 256 bytes. Overly complex regular expressions
fail before scanning.

For directories, use `--paths` to match project-relative file paths. Only
ignore files are opened in path mode. Add `--glob '*.rs'` to consider Rust
files at any depth or `--glob 'src/**/*.rs'` to narrow by project-relative
path. Quote the glob to keep the shell from expanding it. One case-sensitive
inclusion glob of up to 256 bytes is supported. It cannot restore ignored
paths. Use `--max-results N` to select 1–1,000 matching lines for explicit
files (default 1,000) or 1–100 directory hits (default 40).

Agents use `filesystem` with `operation="search"`, a directory `path` and a
single-line `query`. The optional fields are `search_in="paths"`, `regex=true`,
`ignore_case=true`, `glob` and `max_results`. Both interfaces use the same
directory search. Every list and read receives a separate policy check.
A denial, approval timeout or cancellation stops the request.

- Search follows project and nested `.gitignore` patterns, including
  ancestors of the requested directory. It excludes dotfiles, hidden
  directories, `target`, `node_modules` and `__pycache__`. Symbolic links
  are skipped. Ignore patterns guide discovery. They do not prevent a
  separate, authorized request to read a known path.
- Recursive results cap the combined hits at 32 KiB.
  Long matching lines include a marked excerpt.
- Traversal visits up to 128 directories and 6,000 entries to depth 24.
  A listing above 500 entries stops the search because an incomplete list
  can hide ignore rules. File contents have limits of 1,000 attempts,
  512 KiB each and 32 MiB total. A skipped read can consume its allowance.
- Check `complete`, `skipped` and `truncated`. A partial or empty result
  with `complete=false` leaves some paths unexamined. Narrow the directory
  or read a known file directly.

Language queries currently support Rust, matching the shared backend's
`rust-analyzer` integration. Install that executable on PATH. Navigation accepts
zero-based line and UTF-16 character offsets. Each command opens its document in
a fresh client and reaps that owned process on completion, failure or cancellation
(including its process group on Unix).
A diagnostic response with `state: pending` means no publication arrived within
15 seconds; it is not a clean result. The complete query is bounded to 60 seconds,
followed by bounded process cleanup. Other languages and missing tooling produce
explicit errors. Returned edits/completions are inspection data; no LSP code action
is executed or automatically applied.

In the TUI, choose **Workspace files and context** from F1/Ctrl+P, or press `b`
in command mode. Enter opens a directory/file, `/` filters filenames, left/backspace
goes up, and `r` refreshes. File previews support arrows, Home/End and PageUp/PageDown.
Press `a` to insert the previewed snapshot (including its path and revision) into
your existing chat draft; it is not sent until you submit. Preview/context files
are capped at 64 KiB and combined drafts at 128 KiB. Escape returns or cancels a
pending load. Use the CLI export/import workflow for editing the selected file.
