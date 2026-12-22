# ADR-89 — Coordinator assignments and peer messages

Proposed on 2026-12-21. Extends [ADR-60](ADR-60-concurrent-agent-runtime.md),
[ADR-74](ADR-74-delegation-doctrine-and-ladder-hold.md) and
[ADR-82](ADR-82-harness-contract-surface.md).

## Problem

Broadcasting the same objective to multiple supervised workers duplicated
work and separated their lifecycle from the coordinator's graph. Waiting
for every worker in a batch also delayed dependents of finished tasks.
Specialists needed a way to share observations without granting each
other authority or fabricating verification evidence.

## Decision

The coordinator owns the graph, assignments, budget, history and completion.
It checks policy for the effective specialist before graph dispatch.
A scheduled specialist runs one assignment at a time. Declared write paths
reserve overlapping subtrees until settlement. An uncertain path or empty
write set serializes that writer against other writers. Tool policy and
write gates still apply to actual effects.

On success, record the settlement, refresh working memory and save the
checkpoint before admitting more work. Drain active peers before inline
takeover. After interruption, rebuild reservations from newly admitted work.
Use the same graph when an eligible execution specialist runs in a child.
The parent checks the assignment result, harvests history and handles
recovery. A clean process exit alone cannot complete an assignment.

Session migration 046 adds `agent_mail` for asynchronous peer observations.
The runtime binds session, run, sender and task. The model chooses a peer
and supplies a topic, position and body. The inbox query scopes by session,
run and recipient. SQLite enforces duplicate suppression and session deletion
cascades to mail. Each recipient can receive 128 messages per run. Read at
most eight at a time. Delivery can be uncertain on timeout. Repeating the
same message from the same task cannot create another copy.

Treat peer content as untrusted input. A message cannot supply a policy
decision, a test result or an independent review. Opposing positions are
visible to the recipient and require judgment. In strict mode, a reported
workspace change requires distinct non-writing reviewers and validators
outside the author set. Recheck workspace generation and native test
evidence before accepting completion.

## Consequences

Explicit dependencies still matter for readers. Reservations cannot protect
against undeclared writes or external processes. Supervising assignments adds
process overhead. Independent checks consume dispatches and can leave work
partial when the roster or budget is insufficient. Identity separation
does not guarantee different models. The [comparison](../agent-collaboration-plan.md)
exercises recovery and measures additional requests with a scripted provider.

## Continuation and write identity (2026-12-22)

A provider may reuse a short tool call ID after restart. For production
single-agent and supervised gates, derive the durable event ID from the
bound session, agent, provider call ID, canonical tool, registered alias and
sorted JSON input. Exclude observed file versions because they can change
after an edit. The original provider call ID stays in model history.
Direct gate callers that supply durable request IDs keep their existing
contract under [ADR-60](ADR-60-concurrent-agent-runtime.md).

A different operation still undergoes normal authorization and version
checks. A replay cannot prove that a tool finished after its journal entry
was committed. Hold the write and tell the agent to inspect current state.
If an older build recorded the same bare ID in this session without enough
information to distinguish the operations, preserve that decision and
require a new call ID. Records without session attribution are also
treated conservatively.
