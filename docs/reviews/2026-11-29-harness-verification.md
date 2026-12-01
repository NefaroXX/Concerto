# Harness follow-up verification — 2026-11-29

**Integration update:** the user delegated review/merge decisions to the lead
developer. PR #381 merged into `dev` as `bf1c23c` on November 29; its tree is
identical to the candidate verified below. Post-merge workflow links are recorded in the integration work-log entry.

Verified candidate: **`f45008e6b77f06006fcbf769bdf113413fe33417`**,
[PR #381](https://github.com/NefaroXX/Concerto/pull/381), targeting `dev`.
This closes the pending verification of the round-two corrections. It is not
a new exhaustive codebase audit or a comparative harness benchmark.

## Round-two requirements

| Finding | Implementation and evidence | Status |
| --- | --- | --- |
| R4: failed text-tool repairs lose paid usage | Completed requests enter the attempt accumulator before later repair can fail. Tests cover native failure, repair-provider failure, six malformed paid replies, successful repair without duplicate pricing, attributed SQLite spend after reopen and subsequent budget refusal. Accounting sources are unchanged since certified `88020d0`. | Fixed and verified |
| R6: cloned fallback contexts charge earlier attempts again | Runner entry establishes independent usage/produced-message state regardless of store/load outcome. Sequential, concurrent-clone and failed-history-load tests assert attempt-local charges and retained seed/caller state. Accounting sources are unchanged since certified `88020d0`. | Fixed and verified |
| R5: runtime recorder gaps are log-only | Both runtime recorders return health and write `RecordingFinished` outside the bounded event queue. Runtime/CLI output exposes recording health independently of task success. Tests cover each queue overflowing while a separate observer keeps up, failed writes/report persistence, stalled writes, task panic, cancelled drain, and outcome persistence after SQLite reopen. The real CLI fixture matches both returned outcomes to exactly one durable report each. | Fixed and verified |

The round-two report already closed R1–R3. Its explicitly documented coverage
limits remain; this report does not silently upgrade them into full process
restart tests.

## Evidence inspected on resume

- Git fetch, PR details and both worktrees confirm the unchanged candidate;
  no intervening implementation commit was found. `dev` remains `b58b6a6`.
- All **12 checks completed successfully** on the exact candidate. Both
  [main CI](https://github.com/NefaroXX/Concerto/actions/runs/45443176392) and
  [native Linux/macOS/Windows](https://github.com/NefaroXX/Concerto/actions/runs/45443176381)
  report that SHA and terminal success. The five jobs pending at handoff are
  now successful.
- The retained full local battery passed **18 stages**, including **6,250
  tests, zero failures, 17 ignored**, across 87 unit/integration/doc groups.
  The [portable manifest](../verification/2026-11-24-recording-local.json)
  records the commands and environment. All 24 source fingerprints were
  rechecked and match. The unchanged full battery was not unnecessarily
  repeated on resume.
- Fresh `cargo deny check`, `cargo audit` and
  `python3 scripts/check-cargo-audit.py` all passed on November 29. These are
  new live advisory/registry checks, not reused November 24 results. No
  exception, warning suppression or incomplete-registry bypass was added.

## Scope and remaining decisions

Recording integrity covers delivery/persistence of the event log and display
transcript. It does not certify provider-history, spend or policy-audit writes,
nor the semantic correctness of every rendered entry. Error/timeout responses
without a runtime output remain explicitly unknown. Overflow fixtures use a
fast independent subscriber, not the optional CLI export file writer; the
real CLI fixture independently covers healthy end-to-end persistence.

Previously accepted supervised crash windows, same-role history sharing,
stored-history growth and dependency exceptions remain documented. No new
confirmed blocker is claimed by this verification report. A source lead about
same-name tool correlation has not yet established a reachable concurrent
producer case; it is not being promoted to a defect on synthetic interleaving
alone.

PR #381 merged after the user delegated approvals and continuation to the lead
developer. The merge preserved the candidate tree exactly. The superseded
owner-approval wait is removed from current guidance; no force-push occurred.
