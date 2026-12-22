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

## Delivered scope

| Capability | Implementation and evidence |
|---|---|
| Scheduling and file ownership | H71 covers settlement, checkpointing, concurrency and reservations. H75 exposes automatic scheduling to the coordinator. |
| Supervised work | H74 uses the parent graph and one scoped assignment per eligible execution worker. |
| Independent checks | H72 requires distinct non-writing peers, fresh native test evidence and a stable workspace in strict mode. |
| Shared context | H71 refreshes working memory and handoffs at settlement. H73 provides addressed inboxes with bounded history. |
| Disagreement and reassignment | H73 flags explicit opposing positions. H75 rejects exact duplicate declarations and optionally selects available peers with equivalent permissions. |
| Evaluation | H76 compares four real execution paths on clean and stale edits with a scripted provider. |

See the [operator guide](agent-collaboration.md#dependency-aware-scheduling)
for activation and limits. This release does not infer semantic contradictions,
enforce OS-level file isolation or measure live-model performance.

## Reproduce the comparison on Linux

```bash
cargo build --locked -p concerto-cli --bin concerto-cli -p concerto-orchestrator --bin orchestrator-agent-process
python3 scripts/collaboration-benchmark.py "${CARGO_TARGET_DIR:-target}/debug/concerto-cli"
```

Each run starts with an isolated Rust project under `target/collaboration`.
A local scripted endpoint supplies the same correction for every mode. The
stale case first tries an edit with the wrong original text, then rereads
the file and retries. The script checks rejection, exact source contents,
native verification, recording integrity and token accounting. A separate
offline Cargo invocation checks the result. In team runs the
coordinator inspects the tests before delegating. The comparison checks
that only the edited source appears in the file list and verifies message
delivery, reviewer access to the changed source and the dispatch path.
Failure of any case makes the command exit unsuccessfully.

Six additional cases start a new CLI process to continue a blocked run.
Each team mode must recover from a failed test at the upper integer limit
and from two consecutive rejected reviews. The overflow case reuses a
provider call ID with different edit arguments. The review case performs a
read-only inspection between rejections. The CLI receives the session ID
and `Continue` without a multi-agent flag. The scripted coordinator can
only obtain the held task ID from its prompt.

The comparison checks that the held writer remains the same, the corrected
source passes independent Cargo tests and the completed run clears the
checkpoint. It compares token totals from the loopback endpoint with the
CLI report and both SQLite accounting tables. It also checks that retained
checkpoint usage is cumulative across repeated pauses. A separate solo case
sends a full command line as an executable name. It retries only when the
tool result supplies the correct argument format and checks the actual
Cargo output. It then requests project tests through `verify_run` and
checks the evidence returned directly to the caller. The final automatic
sweep can pass even when that explicit request timed out. The 15 cases
use 24 CLI processes.


The provider fixture rejects scripted calls to missing tools on every
request, including resumed sessions. It checks the default reviewer's tool
list and read-only filesystem schema. Reports include total HTTP request
body bytes and the size of the tool definitions as compact UTF-8 JSON.
Token and cost fields use synthetic usage for accounting tests.

## Published Rust project

After building the workspace on Linux, run the same comparison with two
additional repairs on a published crate.

```bash
python3 scripts/collaboration-benchmark.py --include-heck "${CARGO_TARGET_DIR:-target}/debug/concerto-cli"
```

The fixture checks the SHA-256 digest of the cached `heck` 0.5.0 archive,
copies it under `target/collaboration`, and confirms the upstream Unicode
test passes. A seeded ASCII-only word boundary check must then fail that
same test. Solo and team runs use the same scripted repair. Each must restore
the original source and pass native verification. A fresh build runs the
upstream tests, documentation examples and an additional mixed-script test
with a clean manifest and target directory. No credentials are required.

### Live comparison

Use `python3 scripts/heck_fixture.py prepare` once per trial. It prints a
fresh workspace and a prompt. Run Concerto there with the chosen provider
and the printed prompt. For paired trials keep the model, budget, policy
and prompt identical and change only team mode. Record the actual usage,
duration, tool failures, changed files and verification evidence.

Inspect the candidate before running
`python3 scripts/heck_fixture.py grade <workspace>`. Grading executes Rust
code on the host. It tests the candidate's `src/lib.rs` in a fresh copy,
rejects edits to the other published files and accepts alternative solutions
that pass the tests. Inspect any added files separately. A seeded regression
measures repair of a known fault. It cannot establish general coding ability.
