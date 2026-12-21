# Agent collaboration delivery plan

Baseline `b597de8`. The goal is a verified workspace change that survives
interruption. More simultaneous model calls are useful only when they improve
that outcome. Keep the existing policy gate, provider history, budget, and
checkpoint as the sources of truth.

| Order | Work | Evidence needed before release |
|---|---|---|
| 1 | Schedule ready graph nodes on settlement. Reserve owners and declared write paths until settlement. | A dependent releases a waiting sibling. Overlapping writers wait, unrelated work progresses, wide graphs respect caps, and interrupted work remains resumable. |
| 2 | Use coordinator assignments for supervised workers. | No broadcast of the root job. Process failure, cancellation, history and spend reach the same parent lifecycle. |
| 3 | Require independent review and fresh verification for critical changes. | Reject self-approval, stale checks, missing coverage and unresolved objections. Preserve an actionable continuation. |
| 4 | Route bounded, attributed messages and refresh specialist context. | Test intended recipients, session isolation, restart, stale information and duplicate delivery. Keep messages separate from tool evidence. |
| 5 | Detect repeated work and disagreements. Adapt assignments to available coverage. | Exercise duplicate assignments, conflicting reports and missing specialists without broadening permissions. |
| 6 | Compare equivalent solo and team tasks. | Run the same local objective and test oracle. Record quality, recovery, work and cost separately from timing. Distinguish scripted fixtures from live-model measurements. |

Run focused fault tests at each step. Before merge run workspace tests,
warnings-denied lint, builds, benchmark smoke, supply-chain checks and the
repository CI matrix. Record observed results in the
[reliability work log](harness-reliability-work-log.md).
