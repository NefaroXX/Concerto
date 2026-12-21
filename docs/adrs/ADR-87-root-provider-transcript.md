# ADR-87: Persist root provider turns independently of rendered summaries

- Date: 2026-11-16
- Status: Accepted — full local battery and all 12 exact-head CI checks passed on 2dbf25a
- Related: ADR-36, ADR-48, ADR-85, ADR-86; H39 in the harness reliability log

## Problem

Run settlement wrote a summary to `messages`, while the original assistant
calls, reasoning, native replay state and tool results remained in memory.
A later provider failure could therefore erase completed work from the next
request. Serialization tests alone did not cover this production boundary.

## Decision

The single-agent loop and in-process coordinator dispatch loop append completed
assistant turns before tool execution and append each completed tool result.
Text-driver repair replies and continuation instructions have the same durable
ordering. Initial submissions and delivered inbox messages retain their existing
owners. Incomplete provider attempts never become completed conversation turns.

Each assistant turn owns its provider-reported input and output usage. Run-level
metrics account for every completed request, including repair requests before a
later error. They reset between external runs and accumulate across continuation
rounds. Settlement does not insert another assistant row with aggregate usage.

Runtime facts also survive: verification may run after the last provider
reply, and a blocked or failed run needs a durable termination reason. Labeled
system observations record task identity, actual completion status, changed
paths, compact verification outcomes/evidence references and termination detail.
They carry no token usage and cannot impersonate original assistant turns.
Full verifier output remains in the evidence stores. These observations are
included when context is reassembled from the durable transcript.

The separate typed `transcript` recorder owns rendered status replies, errors and final
summaries. A status reply must not insert a second assistant message between its
original tool call and result. Existing stored summaries remain readable; this
change cannot reconstruct provider turns that earlier runs never saved.

Persistence is best effort and explicitly degraded on failure. Completed work
uses a separate cleanup cancellation domain with a ten-second deadline; caller
cancellation releases it too. Ambiguous writes are not automatically retried.
This does not provide exactly-once execution or an atomic transaction spanning
a tool side effect and its database result.

## Interrupted exchanges

Context assembly preserves the stored source transcript. For each assistant
call batch, it groups recorded tool responses before corrective/user messages.
Missing responses receive request-only `outcome_unknown` annotations: the call
may have executed, and workspace/audit evidence must be inspected before retry.
These annotations do not claim success, execute tools, grant approval, or enter
the durable source as fabricated execution evidence. Native assistant replay
state and recorded results remain intact. Matching is scoped to each assistant
turn rather than globally to a possibly reused call ID.

## Specialist-scoped history and live spend (H39b amendment, 2026-11-22)

In-process specialists use the same durable-turn rule on an agent-scoped
stream. `agent_messages` is keyed by `(session_id, role)` and never mixed into
root `messages`; `AgentRunner` restores the most recent 512 rows, repairs
unanswered tool calls request-only for the prompt, and appends only the turns
produced by the current run. The restored seed is never re-appended. History
I/O is best effort: load or append failure degrades the prompt/durability but
does not fail or settle the run.

Both in-process and supervised prompt restore use `SessionStore::load_agent_seed`.
SQLite reads the newest 512 rows plus one row to detect truncation in a single
indexed query. It decodes only the retained window, in chronological order.
When the window cuts through a tool batch, leading results lose their caller
and are dropped. A complete stream of exactly 512 messages stays intact.
Request-only repair still runs after loading and the prompt bound applies again
after repair. Full-history reads continue to decode every row and report errors.
This bounds the row count per restore. Message sizes and persisted row counts
remain independent of this limit.

Provider usage is accumulated on the run-owned `AgentHistory` handle after
every completed request. On failure the history still carries the tokens and
provider-priced cost for requests that completed before the error, so live
spend settlement retains them and a subsequent dispatch is refused when the
cap is exhausted. The failed in-process attempt is also persisted as one
attributed `spend_records` row (agent id, tokens, cost) when a session store is
attached; the success path leaves spend persistence to run settlement, so one
attempt is never counted twice. This closes the earlier gap where a later
provider error erased usage already consumed.

A specialist assistant turn may request several tools. The assistant batch is
recorded before execution and each completed tool result is appended as it
finishes. If a tool pauses for approval, the ordinary early return preserves
the batch and prior results; the paused call remains unresolved on disk and is
repaired as request-only `outcome_unknown` on the next load. Regression
coverage drives a real two-call batch where the first write succeeds and the
second call pauses, then asserts the file, the recorded batch/result, and the
repaired second outcome.

## 2026-12-21 amendment — terminal failures and conversation forks

A provider can report usage for a turn that ended at an output limit,
refusal, pause or invalid tool batch. Settle the reported usage once against
the invocation and session even though the turn contributes no executable
calls or completed assistant row. Preserve the typed failure on the run.
Only a complete response can release its pending calls. A failed verdict
cannot be reversed by a later successful stop marker. No automatic retry
follows an explicit incomplete verdict.

A user may branch the root transcript by copying an inclusive message
prefix. Migration 045 stores the source session ID and prefix length.
The store resolves the source in the current project and copies the prefix
under one write transaction. Positions count all roles in sequence order,
including gaps in stored sequence numbers. Each copy gets a new row ID,
retaining the original provider fields and per-message usage. Copied usage
describes the source turn and incurs no new charge. The new session starts
with independent billing totals. Removing the parent leaves its descendants
and their historical origin intact.

Branching never switches the active session, copies an applicable approval,
restores a workspace snapshot or continues a previous orchestrator. A
prefix ending between a call and its result follows the interrupted
exchange rules above. The resumed request may describe an unknown outcome.
It must not import a result from beyond the selected prefix or authorize
a write based on a source-session read. The real CLI regressions cover
both a killed process and an externally changed file.

Headless JSON exposes a compact snapshot of observed checks. A missing
snapshot is unknown. A present empty list contains no verification evidence.
Keep raw test output out of the snapshot, retain typed outcomes, and never
infer a typed pass from an old display flag or a process exit code alone.

## Verification and limits

Regression coverage exercises real disk-store reopen, context assembly and a
fresh captured provider request after success and later failure; cancellation;
repair success, later failure and exhaustion; follow-up delivery; continuation
and separate-run usage; recorded status replies; interrupted exchanges; and
bounded cleanup. Full battery results belong in the work log.

The root milestone covers single-agent and coordinator dispatch history.
In-process specialist history is now agent-scoped and restored per the
amendment above. Supervised child history remains parent-owned temp-file
history with parent-side harvest (ADR-60 S5), never the root provider stream;
its remaining crash-window and compaction limits are recorded in the H39b work
log. H40's headless clipped-history selection remains separately tracked.
