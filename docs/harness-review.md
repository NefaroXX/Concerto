# Coding harness workflow review

Started on 2026-12-21 at `d492944`. The
[work log](harness-reliability-work-log.md) records changes and verification.
Use each row as an acceptance test. A command in help or a passing unit test
alone cannot establish that a workflow works end to end.

## Reference workflows

The [Codex CLI guide](https://developers.openai.com/codex/cli/features/)
covers returning to work, adding context, reviewing changes and running tasks
in scripts. [Claude Code workflows](https://code.claude.com/docs/en/common-workflows)
include planning and reviewing work before making changes. The
[project instructions guide](https://developers.openai.com/codex/guides/agents-md/)
describes scoped instructions. These are useful comparison points for real
tasks. They supply no evidence about relative quality or speed.

## Acceptance checks

| Workflow | What a user must be able to verify | Evidence so far |
| --- | --- | --- |
| Start and continue | Start independently, select a prior conversation by ID, recover typed history exactly once, reject the wrong project and leave unrelated sessions alone. | H40, H43, H44 and H45 |
| Choose a model | Select a configured provider and model for one run, see what actually ran, reject an invalid selection before sending any prompt. | H47, H57. Two loopback listeners verify routing and accounting. An offline checkout probe covers project overrides, revision review, stale approvals and revocation. |
| Use automation | Pipe input, bound runtime, stop a run, consume progress and get an unambiguous terminal result including spend and affected files. | H01, H05, H12, H50, H51, R4–R6. Real CLI probes cover accepted and denied edits, interrupts, private exports and colliding paths. |
| Supply context | Attach chosen source ranges, apply trusted local instructions in scope, understand omissions and stay within a bounded context. | H08, H09, H40, H56, H58. Loopback requests verify instruction byte limits and refusal of linked files. Headless tests cover explicit attachments, read policy and removal on resume. Check nested scopes and interactive selection. |
| Inspect and plan | Explore a codebase and review a change with an enforceable read-only boundary. Make any later writes separately reviewable. | H48, H59. Headless and interactive tests cover direct answers, plans, write refusals, follow-ups, checkpoint preservation and startup without repository creation. |
| Edit and verify | Search, read and precisely modify existing files, handle ambiguity, preserve unrelated edits and run meaningful verification. | H02–H07, H15–H17, H46, H49, H52–H55, H67, H69–H70. Git, Makefile and exact-edit probes cover preservation, approval, ambiguity, concurrent draft changes, replay and verification. Tests cover scoped reads on a 35,817-line file, recursive search, policy and incomplete results. |
| Recover and inspect | Find past work, inspect and independently continue a checkpoint, see durable failure information and avoid replaying an unknown effect. | ADR-87, R5, H65–H68. Project search, transactional prefix copies, typed tool outcomes and explicit interruption probes cover continuation. Check hard termination during an in-flight external effect separately. |
| Work across interfaces | Get consistent behavior from desktop, terminal and automation for selection, instructions, permissions, cancellation and evidence. | ADR-84, H57–H58, H60. Desktop tests cover settings isolation, discarded drafts, failed writes and provider discovery across projects. |
| Control spending | Resume paid work under the same accumulated balance and see what this run consumed. | H63. Mock usage and loopback request counts cover output limits, corrections, resumes across modes and coordinator decisions. Interrupted calls and independent processes still require provider-side controls. |
| Extend and delegate | Use tools, plugins, skills, MCP and specialist agents under the same project, budget and cancellation boundaries. | H42–H43. Check failures during startup, handoff and cleanup. |
| Measure success | Reproduce outcomes on isolated fixtures, account for failures and skipped tests, distinguish offline checks from live model quality. | H10–H11, H16. Check representative user tasks and the evaluation runner. |

The H64 policy review found that two different patterns could share a
cache key, changing whether a protected read was denied. Separate indexes
and explicit rejection of invalid patterns now cover both rule orders.
The tests also exercise unresolved links, permission decisions, time
windows, rate limits, reservations and cancellation. Keep mutation coverage
beside functional tests when changing these rules.

Prioritize incorrect side effects and context loss, then missing controls,
then time and cost. Use isolated projects, real SQLite stores and loopback
providers for reproducible tests. Preserve the policy engine and opt-in trust
settings. Record live provider coverage separately, including model, spend
and failures. Keep unresolved cases explicit when recording each result.
