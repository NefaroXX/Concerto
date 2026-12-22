# Harness reliability work log

Audit baseline: `8c11c4a` (2026-10-29). Scope: the twelve initial findings from
the source audit and local probes, plus follow-up findings recorded below.
Changes land in verified, reviewable milestones.
This log distinguishes completed fixes from findings still requiring work;
passing repository tests alone does not close a finding.

## Findings and progress

| ID | Priority | Finding | Status |
| --- | --- | --- | --- |
| H01 | P1 | SSE events lost across network chunk boundaries | Fixed and verified; merged via PR #381 |
| H02 | P1 | Ordinary file writes rewrite valid Unicode content | Fixed and verified; merged via PR #381 |
| H03 | P1 | VFS reads shadow external disk changes | Fixed and verified; merged via PR #381 |
| H04 | P1 | Scoped Rust verification can pass with zero tests | Fixed and verified; merged via PR #381 |
| H05 | P1 | Premature provider EOF accepted as successful completion | Fixed and verified; merged via PR #381 |
| H06 | P1 | Default write versions are captured after the agent's read | Fixed and verified; merged via PR #381 |
| H07 | P1 | Verification errors can accompany Completed status | Fixed and verified; merged via PR #381 |
| H08 | P2 | Compaction counts historical usage as current context size | Fixed and verified; merged via PR #381 |
| H09 | P2 | Compaction truncates constraints and unresolved work | Fixed; full local battery and all 12 exact-head CI checks passed |
| H10 | P2 | Agent-driven benchmark fixture policy denies tools | Fixed and verified; merged via PR #381 |
| H11 | P2 | Empty benchmark outcomes force a zero pass score | Fixed and verified; merged via PR #381 |
| H12 | P2 | Durable event subscriber queues have no memory bound | Bounded at 8192 with counted drop-oldest overflow; benchmark recording fails closed and CLI exports report their own drops. Normal runtime integrity is implemented and verified through R5 below |
| H13 | P1 | Structured-response parsing rewrites Unicode before attempting JSON parsing | Fixed and verified; merged via PR #381 |
| H14 | P2 | Checkpoint startup can degrade into ToolNotFound; CLI test failed intermittently | Fixed and verified: missing checkpoint tooling now returns a specific `CheckpointUnavailable` refusal, the audit-pool open retries 3 times (25/50 ms), and degraded builds log why; the original open failure was not reproduced |
| H15 | P1 | Orchestrator read cache trusts matching size/mtime without checking current bytes | Fixed and verified; merged via PR #381 |
| H16 | P2 | Coverage runners misread reports, lose cancellation and trust incomplete test evidence | Fixed and verified on 66309f8; merged via PR #381 |
| H17 | P1 | Resumed history lacks restored read-version claims when a new gate is constructed | Fixed and verified; merged via PR #381 |
| H18 | P1 | Locked Wasmtime 36.0.19 fails fresh security gates on RUSTSEC-2026-0424 | Fixed and verified; merged via PR #381 |
| H19 | P2 | Action-required minimum tool-call check ignores earlier continuation rounds | Fixed and verified; merged via PR #381 |
| H20 | P1 | Yanked async-executor 1.14.0 remains locked after an upstream memory-safety regression | Fixed and verified; merged via PR #381 |
| H21 | P2 | Multi-agent runtime stage reports Complete for partial outputs | Fixed and verified; merged via PR #381 |
| H22 | P1 | Cache path normalization can select a different file from the filesystem tool | Fixed and verified with H15; merged via PR #381 |
| H23 | P2 | CLI MCP probe integration test timed out during the H19 workspace run | Fixed and verified: `initialize` gets a bounded startup allowance, later stages keep the configured budget, probe errors name the stage, and timed-out children are reaped; delayed-success and hung-initialize regressions added |
| H24 | P2 | Final provider context guard omits replayable reasoning from its size estimate | Fixed and verified; merged via PR #381 |
| H25 | P2 | Benchmark required-pattern checks count unreadable files as matching | Fixed and verified; merged via PR #381 |
| H26 | P2 | Nine non-standard benchmark task manifests contain invalid-length IDs | Fixed and verified; merged via PR #381 |
| H27 | P1 | Native orchestrator builds fail on macOS (Linux syscall) and Windows (test helper cfgs) | Fixed and verified; merged via PR #381 |
| H28 | P2 | Unused dependencies and inconsistent versions inflate the dependency graph | Fixed and scoped: 37 unused direct dependencies and 6 redundant duplicate declarations removed (2 lock packages dropped); 68 duplicate families in the current and retained November 24/29 deny logs, all upstream-gated or platform-specific; earlier ledger count corrected on December 20 |
| H29 | P2 | Declared Rust 1.88 minimum contradicts required locked dependencies | Fixed and verified: MSRV 1.94 declared; full workspace `check --all-targets` on Rust 1.94.0 passed with warnings denied |
| H30 | P1 | Locked wasmtimer retains unmaintained pin-utils and fails the supply-chain gate | Fixed and verified; merged via PR #381 |
| H31 | P1 | Bundled SQLite/SQLCipher fails the WAL memory-disclosure security gate | Fixed and verified; merged via PR #381 |
| H32 | P1 | Locked rustix fails the extended-attribute buffer soundness security gate | Fixed and verified; merged via PR #381 |
| H33 | P2 | Nested Cargo fixtures can execute each other’s binaries with a shared target directory | Fixed and verified on 43a3e79; merged via PR #381 |
| H34 | P2 | Bounded subprocess capture can conceal inconsistent test evidence without marking output incomplete | Fixed and verified; incomplete capture cannot certify an eval pass |
| H35 | P1 | Locked quinn-udp fails fresh raw-lockfile security scan | Fixed and verified on 66309f8; merged via PR #381 |
| H36 | P2 | cargo-audit can report incomplete registry checks with exit zero | Fixed and verified on 66309f8; merged via PR #381 |
| H37 | P1 | Native provider wire adapters discard mandatory system/assistant text | Fixed; full local battery and all 12 exact-head CI checks passed |
| H38 | P2 | Gemini canonical history loses native part order/text signatures and misclassifies thought text | Fixed; full local battery and all 12 exact-head CI checks passed on 14390eb |
| H39 | P1 | Run settlement persists summaries instead of complete provider history | Implemented and verified through review follow-ups R1–R4/R6 on `88020d0`; full local battery and all 12 exact-head checks passed. Documented child-crash windows, shared same-role streams and stored-history growth remain scoped limits |
| H40 | P2 | Headless multi-agent history clips messages and older obligations before dispatch | Fixed, published and exact-head verified (`91bf006`); loopback CLI request fixture plus the approved-plan routing control |
| H41 | P1 | Settings CLI fixtures use XDG isolation on macOS, where application paths resolve to the real profile | Fixed and verified on Linux, published with H40 (`91bf006`); macOS hazard source-confirmed, portable coverage not claimed |
| H42 | P1 | December security scan rejects vulnerable Wasmtime/serde_json and two yanked dependencies | Merged via PR #383. All 18 local stages, 12 PR jobs and 14 post-merge jobs passed |
| H43 | P1 | An invalid archived turn can discard all recent specialist context | Merged via [PR #384](https://github.com/NefaroXX/Concerto/pull/384) as `64dc6da`. All 18 local stages, 12 PR jobs and 14 post-merge jobs passed |
| H44 | P1 | The shared runtime accepts a session from another project and can proceed when durable context fails to load | Fixed, focused tests passed |
| H45 | P1 | Automation cannot isolate a fresh conversation or pin a follow-up to a known session | Implemented, focused tests passed |
| H46 | P0 | Starting an agent round silently stashes tracked edits throughout the worktree, including outside a nested project | Fixed, focused tests passed |
| H47 | P1 | An unknown default model can send a prompt to the first configured provider | Reproduced with a loopback endpoint |
| H48 | P1 | A single-agent informational task can retry prose 25 times and still demand a file change | Reproduced with a loopback endpoint |
| H49 | P0 | The native shell drops capture completeness, preventing verification of successful edits | Reproduced through the CLI and audit log |

As of 2026-12-21, H01–H41 and R4/R5/R6 are
integrated through PR #381 (`bf1c23c`), with review evidence integrated by
PR #382 (`bf99155`). Both merge commits passed their required checks. H28's
remaining duplicate families and the other documented residuals remain scoped.
H42 merged as `529c4c7`. Codex continues the work directly from H43 onward.
Historical entries retain their dated status.

| Round-two follow-up | Current status |
| --- | --- |
| R4 — paid repair requests lose usage on failure | Fixed in `6a11791`; full local battery and all 12 remote checks passed on `88020d0` |
| R5 — normal runtime recorder gaps have no durable/caller-visible integrity | Fixed; 95 focused tests, 6,250 full-suite tests and all 12 remote checks passed on `f45008e`, including real CLI/SQLite outcome matching |
| R6 — cloned fallback contexts charge prior attempts again | Fixed in `6a11791`; sequential/concurrent/load-failure regressions and full certification on `88020d0` |


## 2026-10-29 — H01: preserve streaming events across chunks

Branch: `fix/harness-streaming-integrity`.

- **Failure:** `push_bytes` kept its pending event in a local variable. A chunk
  ending after a complete field line discarded that field before the blank
  dispatch line arrived. A CRLF pair split between chunks also introduced a
  false blank line, which could dispatch an incomplete event.
- **Change:** keep pending event fields and CRLF continuation state on the
  parser. Consume each byte once and reuse the current line buffer. Decode UTF-8
  only after a complete line arrives; keepalive comments remain immediate
  activity signals without resetting the pending event.
- **Regression coverage:** exact expected events at every two-chunk split and
  every uniform chunk size (including byte-by-byte delivery), for LF, CR and
  CRLF. Fixtures include named events, IDs, multiline data, Unicode, comments
  and multiple events. Separate tests assert no dispatch before the blank line
  and no false blank line from a split CRLF, including intervening empty chunks.
- **Protocol reference:** [WHATWG SSE parsing and interpretation](https://html.spec.whatwg.org/multipage/server-sent-events.html#parsing-an-event-stream).
- **Verification:** all four new regression tests fail against the baseline
  parser; all 14 parser tests pass against the change. See the completion entry
  below for workspace checks.
- **Remaining:** H05 is a separate provider-completion contract fix; preserving
  parsed events does not establish that a response reached its terminal marker.

## 2026-10-30 — H01: workspace verification

- `cargo test --workspace --locked`: 5,995 passed, zero failed, 16 ignored
  across 84 test groups (including integration and doc tests).
- `cargo clippy --workspace --all-targets --locked -- -D warnings`: passed.
- `cargo fmt --all -- --check`, `git diff --check`, and
  `bash scripts/check-hardcoded-colors.sh`: passed.
- `python3 -m unittest discover -s scripts/tests`: six passed.
- `cargo deny check`: advisories, bans, licenses and sources passed with the
  existing repository policy; no dependency or exception changes.
- `cargo audit`: fetched the advisory database and scanned the raw lockfile,
  but registry requests for yanked-package status timed out on both attempts.
  Do not interpret its exit status as complete yanked-package verification.
- `cargo audit --no-fetch --no-yanked`: passed using the freshly fetched
  database (1,386 advisories, 1,096 dependencies). This confirms the advisory
  scan only; it does not replace the incomplete registry check above.
- The codebase knowledge graph was refreshed after the parser change.
- `cargo build --workspace --locked`: passed.

## Baseline verification

- `cargo fmt --all -- --check`: passed.
- Library tests across core, eval, MCP, orchestrator, providers, sessions and
  tools: 3,608 passed, two ignored.
- Additional audit probes reproduced H01–H04 and H08–H11. H05–H07 and H12 were
  source-traced findings; implementation work must add focused regressions.
- Tests use the configured disk-backed `/var/tmp` scratch directory. Putting
  all scratch files inside this repository invalidates the eval test that
  requires a directory without a Cargo manifest in its ancestors.

## 2026-10-30 — H02: preserve file-write content

- **Failure:** the filesystem tool and VFS globally replace Unicode
  punctuation in supplied content. Curly quotes inside valid JSON or Rust
  strings become unescaped ASCII delimiters; other replacements silently
  change data. Appending can also rewrite the existing prefix.
- **Change:** remove punctuation rewriting from filesystem text writes and VFS
  writes/appends. Both text and byte channels now preserve supplied content;
  the text path moves its owned string into the overlay after writing the same
  bytes to disk. Document the verbatim contract in the API/schema and clarify
  that the shared normalizer is a lossy repair utility.
- **Regression coverage:** three replacement tests assert exact bytes for valid
  JSON and source literals on disk and in the overlay; original/replacement
  content through staging and commit; and append to both original and modified
  entries without changing the prefix. Fixtures include all punctuation the
  old write path replaced, non-breaking spaces, and Japanese text.
- **Verification:** all three regressions failed against the previous
  implementation. `cargo test -p concerto-tools --locked` passed all 340 tests;
  formatting and diff checks passed. Workspace Clippy (all targets, warnings
  denied) and `cargo build --workspace --locked` passed. The workspace retry
  (`cargo test --workspace --locked --no-fail-fast`) passed: 5,995 tests, zero
  failed, 16 ignored across 84 groups, including integration and doc tests.
  The first fixed-code run exposed a test setup mistake (materialization
  retains the staged entry); the overwrite test now explicitly loads the
  committed original into a fresh VFS before checking modification semantics.
- **Index:** refreshed the semantic index with `ccc index`. The graph refresh
  completed, but its fast-mode exclusions include `crates/tools`; graph results
  alone should not be treated as proof that this crate's index is current.
- **Follow-up H13:** `parse_json_value` and `parse_json_substring` in
  `crates/orchestrator/src/prompts.rs` normalize the whole response before
  parsing, including characters inside valid JSON strings. This requires a
  separate parser fix and regression coverage; H02 covers filesystem/VFS
  preservation of the content supplied to those APIs.
- **Workspace failure / H14:** the first H02 workspace run failed in
  `cli_checkpoint_create_then_inspect_share_the_service_payloads`: create
  succeeded, then inspect returned `tool not found: checkpoint_inspect`.
  Nineteen subsequent CLI tests failed on the poisoned environment lock.
  The checkpoint test passed immediately when run alone with the same binary.
  Source trace: `runtime_runner::build_audit_sink` returns a missing pool after
  initialization errors, and `build_standalone_harness_with_memory` then skips
  registering checkpoint tools. The original database-init error was not
  captured in the test output; the intermittent trigger remains unconfirmed.
  This path does not write file contents through the APIs changed in H02.
  The full CLI rerun passed all 314 tests, and the workspace retry passed as
  recorded above, without code changes between runs. H14 remains open.

H01–H06 review: [draft PR #379](https://github.com/NefaroXX/Concerto/pull/379).

## 2026-10-30 — H03: refresh clean reads without losing staged intent

Implementation baseline: `0e2e778`.

- **Failure:** unbounded, byte and bounded reads treat cached `Original`
  entries as authoritative after external edits or deletion. The filesystem
  tool also falls back to disk for staged deletions because `exists` is false.
- **Design:** clean originals must read current disk state; staged text, bytes
  and deletions keep precedence. A full hunk rejection is a pending write of
  restored content, so it must not become a refreshable disk cache before it
  is materialized. Preserve the existing no-diff result for that restoration.
- **Change:** text, byte and bounded reads bypass clean cached originals;
  filesystem reads refresh those observations. Existence checks distinguish
  staged deletion from a cached disk observation. Appends and transfers use
  current sources, with UTF-8 validation before appending to a disk file.
  Full rejection retains a `Modified` entry whose current content equals its
  original, preserving the pending restoration without reporting a diff.
  ADR-62 §4 documents this distinction using existing serialized variants.
  Materialization continues to retain staged review state; explicit unstaging
  returns disk authority, as for other pending edits.
- **Regression coverage:** ten tests cover external edits/deletion, bounded
  size enforcement, exact binary reads/copies, current append/move preimages,
  rejection of a binary replacement during append, all staged entry kinds,
  snapshot restoration, and full hunk rejection before materialization.
- **Verification:** seven of the initial eight regression tests failed
  against the baseline; the existing staged-precedence behavior passed.
  An intermediate focused run passed all 350 tools tests, including the two
  additional boundary tests. Final review added assertions that a no-op hunk
  rejection leaves clean observations refreshable, invalid hunk selections
  retain their out-of-bounds error, and bounded tool reads refresh an existing
  observation to the exact returned text. The final-source workspace run
  (`cargo test --workspace --locked --no-fail-fast -j 2`) passed: 6,005 tests,
  zero failed, 16 ignored across 84 groups, including integration and doc tests.
  `cargo build --workspace --locked -j 2`, formatting and diff checks passed.
  `cargo clippy --workspace --all-targets --locked -j 2 -- -D warnings`
  passed against the final source. No dependencies or policy rules changed.
- **Earlier workspace run:** both `supervisor_slice_crash` tests failed at
  `whiteboard_pool` setup with `PoolTimedOut`, before exercising their test
  behavior. The remaining targets completed. Both tests passed in an isolated
  rerun with the same test binary; the intermittent setup trigger remains
  unconfirmed. The final-source workspace run passed both tests. No timeouts
  were increased and no tests were disabled to accommodate this failure.
- **Intermediate revalidation:** another run, overlapping the rebuild after
  final review, failed in two supervisor tests: replay timed out waiting for
  whiteboard events (`supervisor_conflict`), and a healthy-silent-agent test
  observed one restart instead of zero (`supervisor_loop`). Desktop and eval
  doc tests also failed because their referenced tools rlib was absent during
  overlapping compilation. These results are not a valid final verification
  pass. The final-source workspace test run, after the build completed,
  passed all four targets. The supervisor failures remain observations with
  unconfirmed triggers; neither is treated as fixed by H03. Future verification
  must serialize Cargo test/build/Clippy operations against one target directory
  and freeze source before the final run.
- **Index:** refreshed the semantic index with `ccc index` after the final
  source changes. The graph server was unavailable (transport closed).
- **Follow-up H15:** `read_cache/serve.rs::maybe_serve_read` checks current disk
  size and millisecond mtime, then hashes only the cached content. A same-size
  external edit retaining/restoring the timestamp can therefore serve stale
  bytes without invoking the filesystem tool. This separate orchestrator cache
  defect is source-traced and still needs a focused regression/fix; H03 fixes
  reads that reach the VFS/tool, not every end-to-end cache path.
- **Remaining:** H06 still governs optimistic write-version capture; these
  fresh reads do not make subsequent writes atomic against external changes.
  Read-only VFS accessors do not rebind recorded originals to write preimages;
  write/preimage consistency needs separate coverage with H06.

H04 continues below. H15 also needs attention before claiming end-to-end
read freshness.

## 2026-10-30 — H04: require meaningful Rust test evidence

Implementation baseline: `1724124`.

- **Failure:** `scoped_args` guesses Rust test-name filters from source paths.
  Crate roots become `lib`/`main`, renamed modules do not follow file names,
  and multiple module names become one space-containing filter. Even a filter
  that matches unit tests can omit unrelated integration tests. `run_with_args`
  accepts exit code zero without checking whether any tests executed.
- **Design:** use the full Cargo suite at the resolved manifest root until a
  reliable dependency-to-test mapping exists. Preserve the actual exit code,
  but require a successful libtest summary with at least one passed test before
  setting `EvalResult.passed`. Empty, ignored-only, missing, or malformed
  evidence cannot establish a pass. Parse available output before reducing it
  to a bounded, Unicode-safe display tail, for both governed and direct runs.
- **Reference:** [Cargo test filtering](https://doc.rust-lang.org/cargo/commands/cargo-test.html)
  filters test names, not source dependencies (checked through Context7).
- **Regression coverage:** real Cargo fixtures for crate-root/multi-file/renamed
  module filters, integration failures, empty/ignored/passing/doc-only suites,
  and ancestor-manifest fallback; governed executor cases for mixed summaries,
  missing/malformed output, nonzero exits, and Unicode output beyond the tail.
- **Verification:** all three new integration tests failed against the baseline:
  a guessed root filter hid failing tests, a real empty suite returned a pass,
  and governed zero-test output returned a pass. The first fixed-code eval run
  passed 83 unit tests and all three integration tests. Final review tightened
  summary parsing so truncated/malformed trailing fields cannot count as proof;
  the stricter-parser regression run passed all three tests. A formatting
  check requested one line wrap, which was applied. Final workspace results
  are recorded in the completion entry below.
- **Compatibility:** Cargo's actual exit code and existing serialized result
  shape remain unchanged. `passed = false` can now accompany exit code zero,
  with an explanation in the output tail. Custom Rust harnesses without libtest
  summaries need a future explicit adapter; their successful exit alone is
  insufficient. Non-Cargo runner pass/fail rules are unchanged. The graph
  server remains unavailable (transport closed); source discovery used local
  files. The semantic index was refreshed with `ccc index`.
- **Follow-up H16:** `run_with_coverage` directly runs llvm-cov/tarpaulin and
  builds results from exit status, with a byte-offset output slice that can
  split UTF-8. Those optional coverage-only paths need their own execution
  tests; H04 covers ordinary full/scoped/fallback Cargo test runs (including
  the test result reused by `run_scoped_with_coverage`).

## 2026-10-31 — H04: verification complete

- `cargo test --workspace --locked --no-fail-fast -j 2`: 6,006 passed, zero
  failed, 16 ignored across 85 groups, including integration and doc tests.
- `cargo clippy --workspace --all-targets --locked -j 2 -- -D warnings` and
  `cargo build --workspace --locked -j 2`: passed. These checks ran sequentially
  after the workspace test run, with no intervening source changes.
- `cargo fmt --all -- --check` and `git diff --check`: passed.
- All three H04 regressions failed before the fix and passed after it. The net
  workspace count increases by one: three new integration tests, and three old
  Cargo-filter unit tests consolidated into one fallback matrix.
- No dependency, policy, cancellation or serialization contracts changed.
  H16 remains open for optional coverage-only runners. The existing supply-chain
  results and registry-timeout caveat from H01 remain applicable; those checks
  were not repeated for this dependency-free change.

H05 continues below.

## 2026-10-31 — H05: require provider completion evidence

Implementation baseline: `236c496`.

- **Failure:** both orchestrator stream collectors accept EOF without seeing a
  canonical final chunk. Buffered text/tool calls can therefore escape a
  truncated attempt as a successful response. The plugin completion host call
  also accepts EOF without checking completion.
- **Design:** require a final chunk before returning assembled output; classify
  premature EOF as the existing retryable `StreamTransport` error. Keep
  consuming the stream to preserve existing error, timeout and metering
  semantics. Retries assemble into fresh buffers; tools execute only after
  successful assembly. Preserve terminal-only usage and legitimate empty
  completions with an explicit final chunk.
- **Compatibility:** Gemini STOP is valid completion evidence even without an
  OpenAI-style DONE marker. Its adapter must emit a final chunk on clean EOF
  after STOP, preserve trailing usage, and never turn cancellation/transport
  failure into successful completion. OpenAI already accepts finish_reason at
  EOF; an EOF with neither finish_reason nor DONE is rejected by the collector.
- **Sources:** [OpenAI streaming events](https://developers.openai.com/api/reference/resources/chat/subresources/completions/streaming-events),
  [Gemini finishReason](https://ai.google.dev/api/generate-content#FinishReason).
  The graph server has no index for this project; discovery used local sources
  and the refreshed semantic index.
- **Reproduction:** all three orchestrator regressions failed on the baseline:
  EOF was accepted as a completion, a truncated write reached the filesystem,
  and repeated empty streams were classified Completed. The plugin host
  regression also failed: partial provider text escaped as a successful WASM
  response.
- **Change:** both orchestrator collectors now require a final chunk before
  returning assembled output. The plugin host returns its existing ABI error
  on premature EOF. Gemini's decoder distinguishes clean EOF after STOP from
  missing completion evidence, emits terminal usage once, and preserves
  cancellation/transport failures. Its decoder is factored from HTTP setup so
  these boundaries are tested without network or credentials. Existing complete
  test-provider fixtures now emit final chunks; deliberate truncation scripts
  remain incomplete.
- **Regression coverage:** focused regressions cover collector EOF,
  cancellation, late errors, valid empty completions, bounded retry/exhaustion,
  no tool side effects on incomplete attempts, the WASM host boundary, and
  Gemini STOP/EOF, trailing usage, duplicate DONE, missing/partial markers and
  midstream cancellation/transport failure.
- **Intermediate checks:** all ten focused regressions passed. The first
  affected-library run found one more intended-complete scripted provider in
  the runtime stage tests that omitted a terminal marker; its fixture now
  includes one. The new WASM regression initially asserted the error at stream
  consumption, but this plugin reports it during stream creation; the assertion
  now checks that boundary and the specific incomplete-stream error. A test-only
  tuple equality assertion was also replaced with field checks because
  `ToolCall` does not implement `PartialEq`. None of these corrections relaxes
  the production completion requirement.
- **Affected suites:** orchestrator, providers and plugins library tests passed
  (2,562 passed, two ignored); all 55 plugin integration tests passed. These
  runs use local scripted streams and WAT fixtures, without live provider
  requests or credentials.

## 2026-10-31 — H05: verification complete

- `cargo test --workspace --locked --no-fail-fast -j 2`: 6,016 passed, zero
  failed, 16 ignored across 85 groups, including integration and doc tests.
- `cargo clippy --workspace --all-targets --locked -j 2 -- -D warnings` and
  `cargo build --workspace --locked -j 2`: passed. Cargo checks ran sequentially
  with no intervening source changes.
- `cargo fmt --all -- --check` and `git diff --check`: passed.
- Ten new regressions cover the shared collectors, actual agent-loop retries
  and filesystem side effects, Gemini wire decoding, and the WASM completion
  host. Existing complete-response fixtures now provide explicit final chunks.
- The semantic index was refreshed with `ccc index`. The graph server remains
  reachable but has no Concerto project index.
- No dependencies, serialized result shapes, policy gates or retry limits
  changed. The plugin host returns its existing ABI error rather than adding
  guest retries. No live provider requests were made. The H01 supply-chain
  results and registry-timeout caveat remain applicable; those checks were not
  repeated for this dependency-free change.

H06 continues below.

## 2026-11-01 — H06: bind default versions to observed reads

Implementation baseline: `e8df4a6`.

- **Failure:** both gated backends stamp missing claims at write arrival.
  An external edit between read and write therefore becomes the accepted base.
- **Design:** retain versions derived from successful filesystem
  read output, scoped by session and agent, and prefer those observations to
  arrival-time stamping. Explicit claims retain their existing precedence.
  Keep observations bounded without silently evicting stale-write protection.
- **Scope:** the in-process gate and supervisor share this seam. Neither gated
  backend enables the advisory cache-serve hook; plain-executor fallback and
  H15 read-cache freshness remain separate limitations. This change does not
  make compare-and-write atomic against external processes.
- **Discovery:** the graph server is reachable but still has no Concerto index;
  semantic search and local source inspection traced the shared path.

- **Reproduction:** both initial regressions failed against `e8df4a6`: the
  stamped hash matched the external edit rather than the returned read, and a
  stale writer was accepted after another agent reread the changed file.
- **Implementation:** the shared gate retains bounded, session/agent-scoped
  hashes of returned filesystem content. Claims prefer those observations;
  successful text writes advance only the writer's own known base. Absent-path
  observations protect subsequent creates. Unknown post-write bytes require a
  reread rather than a potentially racy post-write disk hash.

- **Binary compatibility:** filesystem reads now return an additive
  `content_hash` field from the same raw read as their display content. Staged
  byte entries hash their raw bytes under the VFS lock; binary placeholders
  are never used as the base version. Bounded reads retain their existing
  allocation limit and UTF-8 behavior.
- **Initial verification:** the first 11 regressions passed. The expanded
  binary-read test initially lacked a qualified `camino::Utf8PathBuf` name;
  that test-only compile error was corrected before rerunning the suites.

- **Follow-up H17:** `runtime_runner.rs` constructs a new `WriteGate` for a
  resumed single-agent run while restoring conversation/checkpoint context.
  The read ledger is deliberately run-local and is not reconstructed from that
  history. Resumed writers need fresh tool reads or explicit claims until
  durable observation restoration is implemented and tested.

- **Affected-suite verification:** all 13 regressions passed (12 orchestrator,
  one tools). Full affected library suites passed: 1,854 orchestrator tests
  with one ignored, and 351 tools tests. Coverage includes both real backend
  paths, failed reads, independent sessions/agents, explicit claims, each
  mutated target, read recovery, own-write advancement, absence/create/delete,
  binary and staged reads, capacity exhaustion, and symlink retargeting.

- **Review correction:** the first workspace test run passed 6,029 tests with
  zero failures and 16 ignored, and Clippy passed. Review then found that
  hunk staging can change the submitted content without showing the merged
  bytes to the agent. Advancing the ledger to that unseen merged version would
  allow a subsequent stale write to erase the external edit. A dedicated
  regression will pin this sequence; staged merges must require a fresh read.
  These initial broad results do not verify that final correction.

- **Merge reproduction and correction:** the new real-gate sequence failed
  against the initial implementation: a disjoint merge preserved the external
  edit, but a second default-claimed write based on the agent's original view
  was accepted. The ledger now marks hunk-staged content as requiring a reread,
  rather than advancing to bytes the agent has not observed. The regression
  also verifies that reading the merged content restores successful editing.

- **Corrected affected suites:** all 14 regressions passed, followed by 1,855
  orchestrator library tests (one ignored) and 351 tools library tests.
  Workspace tests, Clippy and build are being repeated because the staged-merge
  correction changed production behavior after the first broad pass.

- **Path-identity correction:** review found that raw `PathBuf` comparison does
  not fold Windows case/verbatim aliases, especially for an observed absence
  without an existing file to canonicalize. Ledger keys now use the filesystem
  module's existing host-specific comparison rules. A native-host wrapper test
  and a Windows-only absence-alias test accompany the existing pure Windows
  normalization tests. The in-flight workspace repeat was interrupted before
  source edits; final verification restarts on this corrected source.

- **Environment interruption:** the goal transition removed the active tool
  session, and process inspection confirmed no Cargo process remained. The
  final-v2 log stopped during integration tests without a completed suite.
  Verification was restarted from the existing disk-backed artifacts; that
  interrupted run is not counted as a pass.


## 2026-11-01 — H06: source verification complete

- `cargo test --workspace --locked --no-fail-fast -j 2`: 6,031 passed, zero
  failed, 16 ignored across 85 groups, including integration and doc tests.
- `cargo clippy --workspace --all-targets --locked -j 2 -- -D warnings` and
  `cargo build --workspace --locked -j 2`: passed sequentially on final source.
- `cargo fmt --all -- --check`, `git diff --check`, the UI palette check, and
  all six Python script tests passed. The semantic index was refreshed.
- All 15 Linux regressions passed. Native Windows execution of the added
  absence-alias case remains unverified; existing pure Windows normalization
  tests passed as part of the tools suite.
- Both original stale-read regressions failed before implementation. The
  staged-merge regression also failed before its correction, then passed along
  with reread recovery. Interrupted broad runs were not counted as passes.
- **New blocker H18:** fresh `cargo deny check` and `cargo audit` both failed on
  [RUSTSEC-2026-0424](https://rustsec.org/advisories/RUSTSEC-2026-0424), published
  after the earlier supply-chain pass. Wasmtime 36.0.19 is affected; the same
  LTS line is patched in 36.0.20. No suppression was added. H06 is committed
  separately; publishing waits for the dependency repair and verification.
- H17 remains open: gate-lifetime observations are not restored with resumed
  history. Plain-executor fallback and non-atomic external file races also
  remain outside H06's guarantees, as recorded in ADR-60.

Next: patch H18, then continue H07's truthful verification/completion handling.

## 2026-11-01 — H18: patch the Wasmtime LTS security dependency

- **Reproduction:** fresh `cargo deny check` and `cargo audit` both rejected
  Wasmtime 36.0.19 for
  [RUSTSEC-2026-0424](https://rustsec.org/advisories/RUSTSEC-2026-0424).
  The upstream advisory describes unchecked memory growth when transferring
  borrowed component resources. Concerto does not enable the component model;
  this is a dependency-gate repair, not a demonstrated Concerto exploit.
- **Change:** raised the manifest minimum to `~36.0.20` and regenerated the
  lockfile with `cargo update -p wasmtime --precise 36.0.20`. Only 29 matching
  Wasmtime/Cranelift/Pulley packages changed; their dependency edges did not.
  Kept the existing feature selection, memory64 restriction, and intentional
  unrelated advisory exceptions. No new suppression was added.
- **Initial verification:** both fresh supply-chain gates now pass. Feature
  inspection confirms async/Cranelift with no component-model, Winch or pooling
  allocator. Plugin and workspace verification is running serially against
  the patched dependency before publication.

- **Plugin suite:** 195 tests passed (128 unit, 55 WASM integration, 12
  policy integration); one doc test is intentionally ignored. Existing
  resource-limit, capability and host-call tests cover the retained sandbox.
- **H07 investigation:** the shared test adapter turns all harness failures
  into `eval_result: None`, and finalization consults only `EvalResult.passed`.
  Typed sweep/eval failures are therefore ignored by completion. Missing
  harness configuration currently uses the same setup-error variant as real
  configuration faults; the repair must distinguish absence from failure and
  cover both live completion events and persisted task status. No H07 source
  changes are included in the dependency milestone.
- **H07 continuation edge:** `merge_run_progress` retains earlier verification
  records but copies the latest round's completion status after finalization
  has already published its event. A latest-round-only fix could therefore
  miss unresolved earlier failures. Regression coverage must include a failed
  check carried across an iteration-cap continuation and a successful recheck
  that supersedes it, without contradictory live/persisted completion events.
- **H07 contract constraints:** `VerificationSummary::effective_outcome` is
  explicitly display-only; completion must use typed outcomes and the existing
  evidence rules rather than promoting legacy `passed` flags. Preserve the
  ordinary answer-only completion case, distinguish an unsupported harness
  from a real setup/I/O failure, and ensure cancellation during evaluation
  cannot publish successful completion. The optional strict freshness gate
  and basic truthful status need separate regression coverage.


## 2026-11-03 — H18: final workspace checks and CI parity

- The previous goal turn made concrete progress: patched dependencies,
  passing security gates and plugin tests, then a complete workspace suite.
  Current-state inspection confirms the full run finished: 6,031 passed,
  zero failed, 16 ignored across 85 groups; Clippy with warnings denied and
  the workspace build also finished successfully. No Cargo process remained.
- Fresh `cargo deny check` and `cargo audit` passed again on November 3.
- Remaining CI checks include single-frontend builds, launcher/cache replay
  smoke tests, WASM guest builds and benchmark smoke runs. The launcher/cache
  smoke passed. The first desktop-only build was deliberately interrupted
  with SIGINT after confirming its process group, to reclaim 25 GB of
  incremental caches before exhausting disk space. Only repository
  `target/debug/incremental` was removed after all compiler processes stopped;
  sources, logs and compiled outputs were retained. The interrupted build is
  not counted as a pass, and the extra checks resume from compiled artifacts.

- **Additional CI coverage:** desktop-only and CLI-only builds passed, as did
  default-launcher commands, cache-replay smoke, CLI startup/routing smoke and
  all four `wasm32-wasip2` guest builds. The nine benchmark smoke targets are
  compiling in the release profile; no timing/performance claim is made.
- **Checkpoint:** H18 is committed locally as `9793148`; H06 is `80047b8`.
  Publication waits for the remaining benchmark gate.

## 2026-11-03 — H07: isolated regression and implementation draft

- The prior goal turn made concrete progress: committed H18 and prepared H07
  regressions in disk-backed worktree `Concerto-worktrees/h07`, branch
  `fix/harness-verification-status`. No concurrent Cargo operation shares the
  active target directory. H18's source tree remains unchanged for its checks.
- The initial regression patch is saved for baseline reproduction before
  applying production changes. It checks harness denial/missing runner/timeout,
  verification cancellation, live and persisted completion events, unresolved
  failures across continuation rounds, recovery after rechecking, missing
  harness classification and required versus optional verification.
- The isolated implementation draft distinguishes unavailable harnesses from
  execution failures, reconciles same-run checks before terminal events, and
  refuses completion for failures or unmet required verification. Rechecks
  must match the verifier/scope; a skipped/unavailable attempt cannot erase an
  unresolved failure. Diagnostic messages and persisted summaries explain a
  downgrade. The optional strict freshness gate remains separate.
- These H07 changes are formatted but **not yet compiled or tested**. After
  H18's benchmark gate finishes, reproduce the initial failures on the baseline
  and then verify the implementation. No H07 fix is claimed yet.

- **Follow-up H19:** `run` carries audited file mutations across rounds, but
  `decide_exit` compares `min_tool_calls` only with the latest round's tool
  count. An action-required continuation that already wrote files can therefore
  fail `ExecutionRequiredButNoTools` when its final round only answers. This
  source-traced case still needs reproduction and its own fix; H07's
  continuation regression uses coordinator-decides mode to isolate the
  independent verification-state defect.

## 2026-11-03 — H18: verification complete

- All nine discovered benchmark targets compiled in the release profile and
  passed their `--test` smoke runs. The sequential extra-CI script exited 0;
  process inspection confirmed no Cargo operation remained. These are
  correctness/compilation smoke tests, not measured performance comparisons.
- Final checks also passed: formatting, diff hygiene, UI palette restrictions
  and all six Python script tests. Together with 6,031 workspace tests,
  warnings-denied Clippy, default/single-frontend builds, runtime smoke tests,
  WASM guest builds and fresh deny/audit scans, local CI coverage is complete.
- H06 and H18 are ready to publish to draft PR #379. The native Windows-only
  H06 case remains unexecuted locally; no Windows runtime validation is claimed.
- The preceding goal turn made progress: completed the live benchmark wait and
  drafted the H07 implementation/regressions in isolation. Next, reproduce H07
  on the unfixed baseline, then verify the corrected implementation.

## 2026-11-03 — H07: reproduced and implementation applied

- Published H06/H18 and completed verification notes to PR #379 at
  `e216aeb`. The preceding goal turn made concrete progress: completed all
  remaining CI checks, published the verified milestones, and prepared H07.
- All five initial H07 regressions failed against the unfixed implementation
  (zero passed, five failed). Failures demonstrated false Completed outcomes
  for verification denial/cancellation and an earlier continuation failure,
  plus incorrect Error-versus-Unavailable classification.
- Applied the isolated implementation to the main topic branch after that
  reproduction. Focused verification is now running; the additional tests
  cover cancelled whole runs, invalid project roots, cache/record mapping,
  legacy/inconsistent records, verifier/scope identity and skipped rechecks.
- Basic completion checks consume typed results produced during the current
  run. They do not assert freshness or full coverage; the existing opt-in
  strict gate still checks fingerprints, generation and provenance.

## 2026-11-03 — H07 checks and remote CI follow-ups

- All 19 focused completion tests passed, including the five baseline
  regressions. The broader affected-library run passed the eval suite and
  1,860 orchestrator tests, with four fixture failures and one ignored test.
  Those fixtures asserted Completed despite lacking required verification.
- Driver-only fixtures now explicitly make verification optional while still
  checking written bytes. The execution-summary fixture asserts honest Partial
  status; stage tracking covers both optional and required verification and
  must omit Complete when the required check never passed. Production
  verification requirements were not disabled to accommodate these fixtures.
- Remote checks on `e216aeb` caught a platform-specific H06 test-fixture bug:
  staged bytes used a raw temporary-directory key instead of the resolved key
  used by `FilesystemTool::execute`. Windows verbatim paths and macOS temp-path
  symlinks made these different entries. The fixture now resolves the path
  through the production helper; its Linux regression passes. Native reruns
  are still required; this correction changes no production behavior.
- **H20:** remote cargo-deny rejected async-executor 1.14.0 as yanked. The
  [registry](https://crates.io/api/v1/crates/async-executor) confirms the yank
  on November 2; upstream's [changelog](https://github.com/smol-rs/async-executor/blob/master/CHANGELOG.md)
  identifies a use-after-free during executor drop, fixed in 1.14.1. Earlier
  local registry scans missed this yank; their pass is not proof of current
  registry state. Update only this transitive patch, then rerun both gates.

## 2026-11-03 — H07: completion-stage boundary and final checks

- The second affected-suite run passed 1,863 orchestrator tests but exposed
  an actual runtime bug: a Partial output still emitted the Complete stage.
  The single-agent runtime now advances to Complete only for Completed output;
  the regression checks both optional and required verification contracts.
  The workspace suite, Clippy and build are running on this correction.
- Fresh `cargo deny check` and `cargo audit` both exited 0 after updating only
  async-executor's locked version/checksum to 1.14.1. No advisory exceptions
  or dependency edges changed. This patch addresses H20's upstream regression.
- **H21:** the coordinator and supervised runtime tails also unconditionally
  emit Complete for partial outcomes (`runtime_runner.rs`). They need their
  own multi-agent regression coverage; the single-agent H07 fix does not close
  this independently observed presentation defect.
- Published-head CI is now fully settled: tests, build, Clippy, formatting,
  benchmarks, WASM, palette and cargo-audit passed; native Windows/macOS and
  cargo-deny failed for the H06 fixture and H20 issues recorded above. The next
  push must rerun those failing gates before claiming remote verification.
- **H19 tracing detail:** the ActionRequired prose-response branch in
  `process_provider_response` also tests only the current round's mutation
  count. Its retry instruction can demand a redundant write before the
  later minimum-tool-count check fails. Regression coverage must exercise
  both boundaries, not just change `decide_exit`.

## 2026-11-03 — H07/H20: workspace verification passed

- The preceding goal turn made concrete progress: fixed the single-agent
  completion-stage boundary, passed the focused and affected suites, and
  recorded H21 plus H19's second affected boundary. The existing verification
  process has now exited 0; no restart was needed.
- Final workspace tests: 6,041 passed, zero failed, 16 ignored across 85 groups,
  including integration and doc tests. Workspace Clippy (all targets, warnings
  denied) and the default workspace build also passed.
- Formatting, diff hygiene, palette enforcement, six Python script tests and
  the semantic index refresh passed. The supplemental CI script is now checking
  launcher/cache behavior, both frontend builds, four WASM guests and all nine
  benchmark smoke targets. These pending checks are not counted as passes.
- Prepared (not yet executed) H19 regression drafts outside the source tree:
  a one-iteration round cap followed by a prose finish after one/two real
  writes, and a minimum of two calls accumulated over separate rounds. The
  latter also checks whether an intermediate round cap incorrectly enforces
  a minimum intended for the finished task. Apply after H07 publication and
  reproduce against the baseline before implementing the continuation fix.

## 2026-11-04 — H07/H20: local CI coverage complete

- The preceding goal turn made progress: confirmed 6,041 passing workspace
  tests, warnings-denied Clippy and the workspace build; completed the launcher
  smoke and desktop-only build, and prepared H19 regression drafts.
- Current-state inspection confirms the supplemental script has finished:
  desktop-only and CLI-only builds, launcher/cache-replay and CLI startup
  smoke tests, all four WASM guests, and all nine release benchmark smoke
  targets passed. The benchmark log contains all nine executed targets and
  their successful cases, with no reported failure; no Cargo process remains.
  No performance measurement or comparison is claimed.
- Final formatting and diff checks passed. H07 now prevents failed/unmet
  verification from producing a successful single-agent result or Complete
  stage. H20 removes the yanked, vulnerable async-executor version. The H06
  test uses the production canonical path key on each platform.
- These are separate reviewable changes. Publication and native Windows/macOS
  plus cargo-deny reruns follow; local Linux passes do not prove native results.
- Remaining findings retain their scope, including H19's continuation counts
  and H21's multi-agent stage reporting. Overall harness superiority is not
  established by these fixes or by passing repository tests.

## 2026-11-04 — H19: continuation progress reproduced and corrected

- Published H06's native fixture correction (`353622b`), H20's dependency patch
  (`aa942b8`) and H07 (`f7af55c`) to draft PR #379. The source tree was clean
  before applying the H19 regression draft. Remote cargo-deny and macOS native
  checks now pass; Windows and remaining CI jobs are still running.
- The draft initially needed a borrow correction before it could compile;
  that compile failure is not behavioral reproduction. The corrected baseline
  ran 22 action-required tests: 20 passed, and both new regressions failed with
  `ExecutionRequiredButNoTools` despite real successful file writes.
- The loop now supplies the accumulated output to each continuation round.
  Prose completion and the minimum-call check both see prior execution, while
  returned counts remain round-local to avoid double counting. Intermediate
  caps with progress may continue toward the task's minimum; a run with no
  tool calls still fails, and a premature final answer below the minimum fails.
- All 22 focused action-required tests pass after the correction. Additional
  coverage now checks a premature final answer, isolation between separate
  runs on one loop, and retained/repaired verification failures in actual
  action-required continuations. Broader validation follows.
- **Remote follow-up:** all three native-shell jobs (Windows, macOS, Ubuntu),
  cargo-deny, cargo-audit, Clippy, formatting, palette and WASM passed on
  `f7af55c`. The H06 canonical fixture and H20 yank failures are resolved on
  the formerly failing gates. Full remote tests/build/benchmark jobs remain
  in progress. The Windows-only orchestrator ledger test is not part of the
  native-shell workflow, so these passes do not claim coverage of that case.
- The expanded H19 orchestrator suite passes: 1,868 tests, zero failures,
  one ignored. Full workspace tests, Clippy and build are now running.
- **H15 preparation:** drafted a deterministic regression that rewrites a
  cached file with different bytes of the same length, then restores its mtime
  using `FileTimes`. It is outside the source tree and not yet executed.
  The 64 KiB cache bound allows bounded byte validation; a future fix must
  compare current disk bytes, honor cancellation and retain the policy gate.
- **H22:** `canonical_project_path` rewrites backslashes to slashes on every
  platform before the cache re-stats a path. `FilesystemTool` resolves native
  paths, where Unix backslashes are literal filename characters. A cache row
  for `dir/file.txt` can therefore answer a request for the different file
  `dir\file.txt`; hashing only the normalized path's current bytes would not
  fix this discrepancy. A Unix regression draft is prepared alongside H15;
  neither draft has yet been executed. Cache validation must use the same
  resolved, contained path as actual tool execution.
- **Published milestone verified remotely:** every check on `f7af55c` is
  green, including full tests, default build, benchmark smoke, Clippy, fmt,
  WASM, palette, both supply-chain gates and all three native-shell platforms.
  H07/H20 are verified and awaiting merge; H19 remains uncommitted under its
  own workspace validation.
- **H13 preparation:** located both public JSON parser entrypoints in
  `prompts.rs`; both normalize the entire response before any parse attempt.
  Prepared strict/fenced/prose and typed-candidate regressions covering Unicode
  keys, quoted punctuation, nonbreaking hyphens, escaped text and emoji. These
  drafts are not yet applied or executed. Existing malformed-input repair
  behavior also needs review so a parser fix does not silently alter values.
- H13's prepared cases also cover mixed smart-quote delimiters with ordinary
  JSON strings, smart-quoted strings containing nonbreaking hyphens, and
  nonbreaking whitespace inside versus outside values. Repair should be
  restricted to structural delimiters/whitespace, preserving string contents;
  simply moving the existing lossy normalizer later would leave that hazard.

## 2026-11-04 — H19: workspace MCP probe failure under investigation

- The workspace run reported an MCP probe timeout in
  `explicit_mcp_probe_connects_and_stops_without_persisting_enable_switches`
  (`settings_commands.rs`); that target passed 10 tests and failed one.
  `--no-fail-fast` is still running the remaining targets. H19 is not yet
  claimed fully verified, and its Clippy/build tail will not run after failure.
- **H23:** this Python stdio fixture configures a three-second probe timeout.
  The request path installs its pending response before writing, so inspection
  has not established a response-registration race. No runtime or timeout
  change is justified yet. Reproduce the focused case and its integration
  target after the active Cargo run ends, preserving this first failure.

## 2026-11-04 — H23: focused reruns pass without changes

- The preceding goal turn made concrete progress: finished the first H19
  workspace run, recorded its one failure, inspected the probe path and
  launched targeted reproduction. That run passed 6,044 tests, failed one,
  and ignored 16 across 85 groups; its Clippy/build tail did not execute.
- Current-state inspection confirms the focused probe passed unchanged in
  0.07 seconds, and its complete 11-test integration target passed in 0.40
  seconds. The process has exited and no Cargo operation remains.
- The earlier timeout remains an intermittent observation with unproven cause;
  no timeout, runtime or fixture change was made to hide it. H23 remains open.
  Rerun the complete workspace suite, then the remaining H19 CI checks.
- H13's implementation draft is now isolated in disk-backed worktree
  `Concerto-worktrees/h13` (`fix/harness-json-integrity`, based on `f7af55c`).
  It tries original candidates first and limits fallback repair to smart quote
  delimiters and nonbreaking whitespace outside strings; string punctuation
  is preserved. The initial test-only patch is saved separately for baseline
  reproduction. This draft is formatted but has not been compiled or tested;
  the primary H19 source remains unchanged during its verification.
- The unchanged full-workspace rerun passed: 6,045 tests, zero failures,
  16 ignored across 85 groups. This includes the previously failing MCP probe;
  H23 remains open because a pass does not establish its original cause.
- Fresh cargo-deny and cargo-audit both passed on November 4 (1,403 advisories
  in the fetched audit database). The sequential Clippy/build/supplemental
  pipeline is still running; incomplete checks are not counted as passes.
- H15/H22 now have an isolated draft in `Concerto-worktrees/h15`
  (`fix/harness-cache-integrity`, based on `f7af55c`). It compares requested
  and cached paths through the filesystem tool's contained resolver, validates
  cached hashes, and compares a bounded read of current bytes. Cancellation
  is checked around resolution/read work; later external edits remain possible.
- All three production cache callers check advisory Allow before the draft's
  new disk-byte validation. Non-Allow or a cache miss still reaches normal
  policy-checked execution. Draft tests cover restored mtimes, literal Unix
  backslashes, symlink-parent resolution, symlink escape, cache-size boundaries
  and cancellation. The initial test-only patch is saved for reproduction.
- These H15/H22 changes are formatted but not compiled or tested. Apply their
  diff after H19 publication; do not copy their whole `agent_loop.rs` over the
  primary tree, because this older worktree does not contain the H19 fix.

## 2026-11-04 — H19: verification complete and ready to publish

- The sequential final-check pipeline exited 0. The full workspace rerun
  passed 6,045 tests with zero failures and 16 ignored; Clippy with warnings
  denied, default workspace build, both frontend builds, launcher/cache and
  CLI smoke tests, all four WASM guests and all nine benchmark smoke targets
  passed. The benchmark run is a correctness smoke, not a performance claim.
- Formatting/diff checks, palette enforcement, all six Python script tests,
  semantic index refresh, and both fresh supply-chain scans passed. Process
  inspection confirms no Cargo operation remains.
- H19 is ready to publish as one logical fix with its regressions and changelog.
  The earlier MCP timeout is preserved under H23; its cause remains unproven.
  H13/H15/H22 isolated drafts are not included in this verified milestone.

## 2026-11-04 — H13/H15/H22: baseline failures reproduced, fixes applied

- Published H19 as `e07991c` and updated draft PR #379. The primary tree was
  clean before applying the saved test-only patches. H19's remote native,
  Clippy, formatting, WASM and supply-chain checks are green; full remote
  tests/build/benchmarks are still running.
- H13 baseline: 44 parser tests passed and all three new regressions failed.
  Valid JSON silently changed Unicode keys/values, and typed/repair cases lost
  punctuation. H15/H22 baseline: 12 cache tests passed, four regressions failed
  (same-size/restored-mtime edit, literal backslash, symlink parent and symlink
  escape). These are behavioral failures, not compile failures.
- Applied the isolated production diffs after reproduction, retaining H19's
  accumulated counters. The primary tree is now authoritative; the older
  worktrees must not overwrite subsequent primary fixes. The orchestrator
  suite is running on the combined changes.
- ADR-65 now explicitly supersedes its originally accepted metadata-only risk.
  Cache hits pay for bounded disk-byte validation and retain original fact
  attribution; no disk-I/O saving or atomic write guarantee is claimed.
- All 1,876 orchestrator tests pass after applying H13/H15/H22 (one ignored),
  including every reproduced regression and existing policy/cancellation/cache
  coverage. The full workspace, Clippy, build and supplemental CI pipeline
  follows. No native runtime result is inferred from this Linux suite.
- All twelve remote checks on H19's published head `e07991c` have now passed,
  including Tests and Benchmarks. This does not imply execution of the separate
  Windows-only orchestrator absence-alias regression.
- **H16 tracing:** coverage discovery uses `status().is_ok()` rather than the
  process success bit, so an unavailable Cargo subcommand is classified as
  installed. On this host `cargo llvm-cov --version` exits 101 with “no such
  command”; current discovery would nevertheless select it. Standalone
  `run_coverage` also ignores its cancellation token and blocks on child exit.
  No coverage implementation changes are included in H13/H15/H22.

## 2026-11-04 — H13: verification complete

- The sequential H13/H15/H22 validation pipeline exited 0. Full workspace
  tests passed: 6,053 passed, zero failed, 16 ignored across 85 groups. All
  1,876 orchestrator tests passed (one ignored), including all seven original
  behavioral failures and the cache boundary/cancellation regression.
- Workspace Clippy (all targets, warnings denied), default build, both frontend
  builds, launcher/cache/CLI smoke tests, all four WASM guests and all nine
  benchmark smoke targets passed. Benchmarks establish correctness only.
- Formatting, diff hygiene, palette checks, six Python tests and semantic index
  refresh passed. Fresh cargo-deny and cargo-audit scans passed under the
  existing exception policy. No source edits occurred during the final pipeline.
- H13 is published separately: original valid JSON is tried first, and fallback
  repair preserves string data. The cache fix was tested alongside it and is
  recorded in the following milestone. H23's earlier timeout remains open;
  the successful current suite does not establish its cause.

## 2026-11-04 — H15/H22: verification complete

- Published H13 as `e33045d`. H15/H22 now land together because fresh bytes
  only establish correctness when they belong to the file actually requested.
- Regressions prove rejection of same-length edits with restored mtime,
  Unix literal-backslash aliases, symlink-parent lexical collapse and a path
  replaced with an escaping symlink. Empty, Unicode and exact-64-KiB reads
  remain cacheable; pre-cancelled reads miss. All tests passed in the unchanged
  combined tree and workspace validation recorded above.
- All three production cache callers obtain advisory Allow before validation
  reads disk. Native resolver identity/containment, same-handle metadata and
  bounded current-byte comparison supplement the existing clean-row/hash rules.
  Any uncertainty falls through to ordinary policy-gated execution.
- ADR-65 and the cache API documentation explicitly supersede metadata-only
  freshness. No filesystem lock, atomic-write guarantee or disk-I/O saving is
  claimed. Native Unix regressions ran on Linux; Windows-specific orchestrator
  coverage remains an explicit verification limitation.

## 2026-11-04 — H08: size the current context independently of usage

- Published H13 and H15/H22 as `e33045d` and `2793320` and updated draft PR
  #379. Their full local verification is complete; the new remote jobs are
  running. The primary worktree was clean before starting H08.
- Three new regressions failed against the previous estimator (nine existing
  context-engine tests passed): large historical usage inflated tiny windows,
  zero usage hid large tool payloads, and a persisted tiny conversation was
  unnecessarily checkpointed. The baseline log is retained.
- The estimator now measures current content/tool payloads and replayable
  reasoning, independent of usage counters. Structured tool results replace
  legacy display text for sizing. Saturating arithmetic bounds accumulation;
  the public payload/usage shape and accounting writes are unchanged.
- The persistence regression compares stored rows before and after compaction:
  the existing SQLite adapter restores stored zero usage as unknown, so the
  test does not assume zero-vs-unknown round-trip preservation. Added payload
  coverage checks reasoning and legacy-display duplication. Focused context
  tests are running; no completed verification is claimed yet.
- **H24:** `providers/context_guard.rs::estimate_message_tokens` also omits
  `reasoning_content`, despite OpenAI-compatible adapters replaying it. H08
  corrects the durable compaction estimate, not that final request guard. A
  provider-boundary regression and fix remain required.
- H08's focused context run passed all 29 tests. The provider guard follow-up
  now has two execution-boundary regressions: reject oversized replay reasoning
  before calling the provider, and preserve fitting reasoning even with very
  large historical usage counters. Its baseline is running separately.
- H17 follow-up tracing confirms reads intentionally return `gate_seq = 0`
  without a gate WAL row (`gate.rs::run_read_only`), and `WriteGate::new`
  constructs an empty `ReadVersions` map. A resumed single-agent runtime
  constructs a fresh gate, so replaying that WAL cannot recover read claims.
  Any restoration fix must preserve the actual returned-byte observation,
  not replace it with a post-resume disk hash.

## 2026-11-04 — H24: account for replay reasoning at the provider boundary

- The provider baseline passed seven tests and failed the new oversized-
  reasoning rejection test: the inner provider received a request whose
  reasoning alone exceeded the input budget. The fitting-reasoning case
  already passed and remains a preservation check.
- The final guard now includes reasoning bytes in its existing estimate.
  It retains the current reduction order and returns ContextOverflow before
  dispatch when the request still cannot fit. No reasoning truncation or
  historical-usage-based sizing was introduced.
- Both changes are being verified together through the provider and
  orchestrator suites, then the workspace and supplemental CI checks.
- The affected suites passed: 1,880 orchestrator tests and 594 provider tests,
  with one ignored in each. Formatting/diff checks, palette enforcement, all
  six Python tests, semantic indexing and fresh cargo-deny/cargo-audit scans
  passed. Full workspace validation is running on the unchanged source.
- Prepared two H17 regressions in the separate disk-backed `h17` worktree:
  re-create a gate against the same database/session after an observed read or
  absence, then reject an intervening external edit/create. These are formatted
  drafts only, not compiled or run. They are not part of H08/H24 validation.
- All twelve remote CI checks on published `2793320` now pass, including
  workspace tests/build/benchmarks, native Windows/macOS/Linux jobs and both
  supply-chain gates. H08/H24 remain uncommitted pending the live full local
  pipeline; no remote result is attributed to those newer changes.

## 2026-11-04 — H08: final verification complete

- The sequential H08/H24 pipeline exited 0. Full workspace tests passed:
  6,059 passed, zero failed, 16 ignored across 85 groups. Affected suites passed
  1,880 orchestrator and 594 provider tests (one ignored in each).
- Workspace Clippy (all targets, warnings denied), default workspace build,
  both frontend builds, launcher/cache/CLI smoke checks, all four WASM guests
  and all nine release benchmark smoke targets passed. No performance claim
  is inferred from smoke benchmarks.
- Formatting/diff checks, palette enforcement, six Python script tests, semantic
  index refresh and both fresh supply-chain scans passed. No primary source
  changes occurred during the final pipeline. No Cargo process remains.
- H08 is published separately with the sizing regressions and ADR-48 amendment;
  H24 was tested alongside it and follows as a separate provider fix.
- H17 remains an isolated draft: durable claims keyed by project/session/agent,
  bounded per-session storage, cleanup, explicit legacy reread requirements,
  cancellation-aware lookup and persistence failures that do not fall back to
  disk hashes. Six regression drafts now cover restart, absence, own-write
  advancement/isolation, legacy recovery, unavailable storage and capacity.
  The migration/bounded-upsert SQL passed an in-memory SQLite probe; the Rust
  draft has only been formatted, not compiled or tested. No H17 guarantee is
  claimed from H08/H24 validation.

## 2026-11-04 — H24: final verification complete

- Published H08 as `ba06570`. H24 adds reasoning bytes to the provider guard's
  existing estimate; oversized replay reasoning is rejected before dispatch
  when reduction cannot fit it, while fitting reasoning remains unchanged.
- The new rejection regression failed before the fix; all eight focused guard
  tests pass in the complete 594-test provider suite. The unchanged combined
  H08/H24 tree passed every local check recorded above (6,059 workspace tests).
- This remains a heuristic estimate, not an exact model tokenizer. Neither
  this fix nor H08 claims to preserve every constraint through compaction;
  H09 remains open. Remote checks follow publication of this new head.

## 2026-11-04 — H17: reproduce lost resume claims and apply durable provenance

- Published H08/H24 as `ba06570` and `3dc5f0a` and updated draft PR #379.
  Their full local verification is complete; remote checks follow publication.
- Both H17 baseline regressions failed: a fresh gate over the same database
  stamped the new disk hash instead of the returned-byte hash or observed
  absence from the earlier gate. The test-only baseline log is retained.
- Applied the isolated H17 diff after reproducing the failures, preserving
  H08/H24. The primary tree is now authoritative. Migration 041 stores native
  project/session/agent/path claims with a persistent 4,096-entry limit and
  legacy-session markers; session cleanup removes them. Old sessions with
  unknown provenance require fresh reads instead of guessing current bytes.
- Reads publish success only after provenance commits. Storage failure and
  cancelled lookup cannot revert to arrival-time stamping. Tracked writes
  advance durable claims from known submitted bytes; update failures leave
  conservative prior claims and explicitly report that the write executed.
  Policy/approval and write-ahead decision ordering are unchanged.
- Eight orchestrator regressions now cover restart after read/absence,
  own-write advancement and isolation, legacy recovery, unavailable storage,
  persistent capacity, native project-root aliases and cancellation while
  waiting for a connection. A session-cleanup regression covers the new rows.
  The gate suite is compiling; no Rust verification result is claimed yet.
- ADR-60 documents the new durability boundary, legacy recovery and remaining
  limitations. The in-memory SQLite migration/upsert probe passed, including
  rejection of a new entry at capacity and refresh of an existing entry.
- All 71 gate/in-process-gate tests passed, including the eight new H17
  regressions. The session-cleanup test and broader suites follow.
- Extended the existing native-platform workflow to run the orchestrator gate
  and read-version tests plus session-provenance cleanup on Windows, macOS and
  Linux. This will cover H06's previously unexecuted Windows-only absence-alias
  regression; it is not reported as executed until the new workflow runs.
- The complete affected suites passed: 1,888 orchestrator tests (one ignored)
  and 206 session tests, including cleanup. Clippy found one `question_mark`
  lint in the extracted pure read parser; replaced its `let...else` with `?`
  without changing behavior. The final workspace/Clippy/build/supplemental
  pipeline now runs on that correction. The isolated draft must not overwrite
  primary changes made after application.
- H17's index refresh, formatting/diff checks, palette enforcement, six Python
  tests and both fresh supply-chain scans passed. All twelve remote checks on
  H08/H24's published head `3dc5f0a` also passed; these do not cover H17 yet.
- **H25:** the benchmark scorer leaves `all_match = true` when reading a file
  with required patterns fails (`eval/runner.rs`). A binary or unreadable file
  can therefore satisfy checks whose patterns were never inspected.
- **H26:** nine task manifests across bug-fix/library/CLI/web-API benchmark
  categories have 27-character IDs, incompatible with the 26-character ULID
  field. Inspection confirmed each length; a corpus-loading regression is
  still needed. Standard-suite tests do not exercise these category manifests.
  These benchmark follow-ups are outside the current H17 verification tree.

- H17's full workspace test run passed: 6,068 passed, zero failed, 16 ignored
  across 85 groups. Workspace Clippy with all targets and warnings denied also
  passed. The sequential build/frontend/WASM/benchmark checks are still live;
  no terminal result is claimed for that pipeline yet.
- The H17 default workspace build and launcher/cache-replay smoke checks also
  passed. Frontend-only builds and supplemental CI checks remain in progress.
- Benchmark follow-ups are drafted only in the disk-backed `h10-h11` worktree.
  Five regressions cover the fixture policy/audit, optional empty constraints,
  actual suite completion/test aggregation, unreadable required content and
  loading all six committed categories. The baseline preserves the old
  behavior; a separate draft adds the explicit fixture allow rule, correct
  scoring and nine valid unique IDs. Neither draft is yet compiled or tested.

## 2026-11-04 — H17: final local verification complete

- The sequential final pipeline exited 0. Full workspace tests passed: 6,068
  passed, zero failed, 16 ignored across 85 groups. All-target workspace Clippy
  with warnings denied, the workspace build, both frontend builds, launcher/
  cache/CLI smoke checks, all four WASM guests and all nine release benchmark
  smoke targets passed. No performance improvement is inferred from smoke runs.
- Formatting/diff checks, palette enforcement, six Python tests, semantic-index
  refresh and fresh `cargo deny check`/`cargo audit` passed. The tested primary
  Rust source remained unchanged throughout the final pipeline.
- Publishing the durable ledger, migration 041, nine regressions, ADR amendment
  and expanded native workflow together. Windows/macOS execution of the new
  gate coverage remains unverified until remote CI runs this revision.
- The previous goal turn made concrete progress: H17 verification completed,
  and five benchmark regressions plus an isolated implementation were drafted.
  The broader audit remains active; the remaining open findings are unchanged.

## 2026-11-04 — H10/H11/H25/H26: benchmark validity regressions

- Published H17 as `69c2ac3` and updated draft PR #379 to describe all sixteen
  fixed findings and their limits. Expanded native gate coverage is pending.
- Applied only the benchmark regression/extraction patch to the primary tree.
  Policy construction and score calculation still preserve the defective
  behavior so the new assertions can reproduce each finding. The final fix
  remains isolated until baseline test results have been inspected.
- The four eval regressions failed behaviorally on the baseline: invalid ID
  length, empty-constraint score 0, unreadable-required-content score 1, and
  aggregate score 0 instead of one passing task out of three. The policy
  regression is still compiling; its result is not yet claimed.
- Remote H17 native CI failed before running tests because the unquoted
  `gate::` filter is invalid YAML at the final colon. PyYAML reproduced the
  exact line/column error. Quoted the command; all workflow YAML now parses.
  This workflow-only correction does not change the verified Rust source or
  imply that Windows/macOS gate tests have passed.
- The policy baseline also failed behaviorally (`Deny` instead of `Allow`
  for a filesystem write). Both baseline commands exited 101 with the five
  intended assertion failures, not compilation errors. Logs are retained.
- Applied the separate implementation patch after the baseline: explicit
  audited permissive fixture policy, neutral empty file constraints, failed
  unreadable pattern checks, and nine deterministic valid unique task IDs.
  Five focused regressions are now running on the primary tree.
- Published the native-workflow quoting correction as `9f1eaf9`; its expanded
  Windows/macOS/Linux gate test results remain pending.
- All five focused regressions now pass: four scoring/corpus tests and one
  policy/audit test. The corpus test loads all 22 tasks across six categories;
  the suite regression proves exactly one pass among a valid completed task,
  an incomplete task and a task with failing tests. The policy test confirms
  both filesystem and shell Allow decisions remain in the audit log.
- Starting full workspace tests, all-target Clippy, workspace/frontend builds
  and the supplemental CI smoke checks on this unchanged primary source.
- Benchmark-fix index refresh, palette enforcement, six Python script tests
  and fresh `cargo deny check`/`cargo audit` passed. The full Rust pipeline is
  still running; there is no workspace result for the benchmark fixes yet.
- H17's corrected native workflow is running on Windows/Linux, with macOS
  queued. Remote fmt, Clippy, WASM, palette and deny checks have passed on
  `9f1eaf9`; these checks do not cover the uncommitted benchmark fixes.
- H21 follow-up remains isolated in the `h21` worktree. Both multi-agent
  tails unconditionally publish Complete even for Partial (and the coordinator
  may return AwaitingUser). A shared status-to-stage boundary and three
  observable event/state regression drafts cover unfinished and completed
  results. No H21 Rust compile/test result is claimed yet.
- The benchmark-fix workspace suite passed: 6,073 passed, zero failed,
  16 ignored across 85 groups. Clippy/build/supplemental checks are still live.
- All nine main remote CI checks on H17's corrected head `9f1eaf9` passed.
  The expanded native Linux job also passed both the gate/resume suite and
  session-provenance cleanup. Windows/macOS gate steps remain in progress.
- All-target workspace Clippy passed with warnings denied for the benchmark
  fixes. Workspace/frontend builds and supplemental checks continue.
- H16 follow-up evidence: Context7's llvm-cov documentation confirms explicit
  JSON report-file output; the current code mixes report JSON and test logs.
  Tarpaulin's [released 0.37.5 report implementation](https://github.com/xd009642/tarpaulin/blob/0.37.5/src/report/json.rs)
  writes `tarpaulin-report.json` with `coverage`, `covered` and `coverable`.
  Concerto instead reads stdout and expects `coverage_percent`, defaulting a
  missing field to zero. The existing parser tests use that invented shape.
  This adds concrete report-format evidence to H16; no coverage code has been
  changed or claimed fixed in the benchmark milestone.
- Expanded macOS CI exposed H27: `supervisor.rs:867` calls Linux-only
  `libc::prctl(PR_SET_PDEATHSIG, ...)` under `cfg(unix)`, causing E0425 before
  gate tests could run. The same code exists in published pre-H17 `3dc5f0a`;
  older native jobs never compiled this crate. The failed job log is retained.
- Drafted a targeted platform guard in the isolated H21 worktree (exported
  separately as the H27 patch): keep Unix process-group setup, restrict the
  Linux parent-death syscall to Linux, and document the actual platform
  guarantee. This is not applied to the primary source during its live
  benchmark verification. Native macOS execution remains unverified.

## 2026-11-04 — H10/H11/H25/H26: final local verification complete

- All 6,073 workspace tests passed, with zero failures and 16 ignored across
  85 groups. All-target Clippy with warnings denied, workspace/default and
  both frontend builds, launcher/cache/CLI smoke checks, all four WASM guests,
  formatting/diff checks, palette enforcement, six Python tests, semantic
  indexing and both fresh supply-chain scans passed.
- The original pipeline handle was unavailable after its complete final bench
  log. Process inspection confirmed no Cargo/rustc/linker remained. Earlier
  stages had finished successfully (the sequential pipeline reached its last
  command). Re-ran only that cached final benchmark command to capture an
  authoritative terminal result: exit 0 for all nine targets, also persisted
  to a status artifact. No incomplete run is reported as successful.
- Expanded Windows CI found the other H27 branch: Unix-only rollback tests
  leave seven helper items unused when the orchestrator test crate builds
  with warnings denied. The failed log is retained. The isolated correction
  makes two already-portable rollback tests run on all platforms and limits
  the Unix sleep fixture helper to Unix. Native CI will run the rollback
  suite explicitly; no lint is weakened.
- Publishing the four benchmark fixes as one evaluation-validity milestone.
  H27 portability corrections and the H21 completion-stage draft are still
  separate, unapplied work; broader harness findings remain open.

## 2026-11-04 — CI repair takes priority

- The benchmark commit `9adafff` was pushed while native CI failures were
  unresolved. That was a workflow error: passing Linux checks was not enough
  to treat the branch as ready. Unrelated audit work is stopped until every
  required check on the final revision passes. The broader audit goal remains
  paused at the user's request.
- Applied the native build corrections: Linux-only parent-death syscall guard,
  Unix-only sleep fixture helper, and two portable rollback regressions enabled
  on Windows. Added explicit native rollback test execution. No warning or
  test failure is suppressed, and warnings-as-errors remains enabled.
- Verification must include the exact pushed commit on Linux, macOS and
  Windows. Local success alone will not close this repair.

- Correction to the failure attribution: the user's handoff baseline was
  green. Calling failures exposed after changing CI coverage “pre-existing
  failures” was incorrect. The changed branch and verification configuration
  are this work's responsibility; source age does not excuse a red check.
  Completion requires restoring every required check to green.

## 2026-11-05 — CI warning cleanup

- Updated checkout to v6 in the two required PR workflows to remove the
  Node 20 deprecation warning shown in their job logs. Checked the official
  [checkout migration notes](https://github.com/actions/checkout/blob/v6/README.md)
  against the observed hosted runner version 2.338.2; it exceeds both stated
  runner minimums. Workflow YAML parses successfully.
- The applied repair passed all 1,888 orchestrator library tests (one ignored)
  and workspace all-target Clippy with warnings denied. Both exit codes are
  recorded as 0 in the validation artifact. YAML parsing and formatting/diff
  checks passed. Publishing this repair to run the complete required matrix;
  it is not considered complete until every check on that commit passes.

## 2026-11-05 — CI repair verified on the published revision

- All twelve required GitHub checks passed on `8682c373f7a76d2aa0fcdc80eba3fe8789307a9e`:
  [main CI](https://github.com/NefaroXX/Concerto/actions/runs/41938380129) and
  [native CI](https://github.com/NefaroXX/Concerto/actions/runs/41938380066).
  These results attest that exact source revision, not an earlier green run.
- Inspected native job logs: Linux/macOS each ran 74 gate tests, one session
  cleanup test and eight rollback tests; Windows ran 73, one and six. Both
  resume regressions and both portable rollback tests actually executed and
  passed. Windows/macOS logs contain no warning annotations.
- The full local battery also completed on the same revision: 6,073 workspace
  tests passed, zero failed, 16 ignored across 85 groups; Clippy, formatting,
  workspace/frontend/WASM builds, launcher/cache/CLI smoke checks, nine release
  benchmark smoke targets, palette and six Python tests all exited 0. Both
  security scans exited 0. The final status artifacts record the revision and
  each command's exit code, so an expired process handle does not lose proof.
- Warning review: cargo-deny emitted 74 duplicate-version warnings under the
  repository's explicit `multiple-versions = "warn"` policy. These remain
  visible; no suppression or policy relaxation was added. GitHub's remaining
  inspected annotations were informational Ubuntu runner-image rollout
  notices. This milestone is not described as warning-free.
- The user resumed the broader audit after this repair. New fixes must retain
  this discipline: reproduce, verify locally, publish, then resolve every
  required check before proceeding to another milestone.

## 2026-11-05 — H21: multi-agent completion stage regressions

- Reconfirmed all twelve required checks pass on published revision `8682c37`
  before resuming changes. Both multi-agent runtime tails still emit Complete
  unconditionally, contradicting their Partial/AwaitingUser output status.
- Extracted their existing terminal-stage behavior into `StageTracker::finish`
  without changing its unconditional transition, so regressions can demonstrate
  the defect before correcting it. Added status/event tests for Partial,
  AwaitingUser and Completed, plus a real supervised runtime test whose child
  executable is absent. That test checks the failed-child summary, Partial
  status, and absence of a Complete stage event.
- The baseline regression command is compiling with `RUSTFLAGS="-D warnings"`
  and `CARGO_INCREMENTAL=0`. No passing result or fix is claimed yet. Build
  artifacts remain in this repository's disk-backed `target/` directory.

- Baseline execution finished: four stage tests passed and all three negative
  regressions failed at the expected assertions (exit 101). The failed-child
  runtime emitted `[Execute, Complete]` despite returning Partial; both status
  tests incorrectly advanced to Complete as well. The exact baseline patch,
  output and terminal status are preserved under `target/harness-reliability/`.
- Applied the fix: only Completed advances to Complete. Coordinator and
  supervised runs use their actual returned status; the single-agent runtime
  now uses the same helper while preserving its existing completion rule.
  Successful completion still publishes only one transition. Full validation
  is pending; this milestone has not been published.
- Native CI now explicitly executes the stage-tracker regression filter on
  Linux, macOS and Windows, including the failed-child runtime scenario.
  Workflow YAML parses successfully; all warning policies remain unchanged.
- Fixed-source focused run passed all seven stage tests, including all three
  regressions that failed on the baseline and the successful-completion control.
  Formatting, diff checks and native workflow YAML validation passed. The full
  workspace/CI-equivalent battery is running sequentially with warnings denied;
  `h21-status.json` records each completed command. Commit/push and remote CI
  verification remain pending until that battery succeeds.

## 2026-11-05 — Dependency warning triage during H21 validation

- Traced three duplicate-version warnings (`axum`, `axum-core`, `matchit`) to
  `utoipa-axum = "0.1"`, declared in the workspace and API-server manifests.
  A repository-wide reference search found only these manifest declarations;
  the server builds its routes with `axum::Router`, `utoipa::OpenApi` and
  `utoipa_swagger_ui::SwaggerUi` directly (`crates/api-server/src/routes.rs`).
- Recorded H28 for removal and verification after H21's required checks pass.
  Existing API tests exercise the OpenAPI endpoint, docs-disabled routing,
  and embedded Swagger assets, providing behavior checks for that cleanup.
  No dependency or warning-policy changes are mixed into the running H21
  validation; all 74 warnings remain visible until individually resolved.

## 2026-11-06 — H21: workspace passed; remaining validation resumed

- The full workspace run exited 0: 6,077 passed, zero failed, 16 ignored across
  85 unit/integration/doc-test groups. Confirmed the code, workflow and changelog
  diff still matches the saved validation snapshot; only the work log changed.
- The validation process and its session handle are no longer present. Its
  status file records workspace success but no Clippy result, and the Clippy
  log ends during dependency checking. Preserved that incomplete log and
  resumed the remaining battery from Clippy. An interrupted check is not a pass;
  the already completed workspace result does not need to be inferred or rerun.
- Reclaimed approximately 23 GiB before continuing builds by removing 133
  obsolete generated test executables whose Cargo fingerprints have no warning
  flags. Current `-D warnings` executables, source and validation logs remain.
  The removed-path inventory is saved in `h21-obsolete-test-artifacts.json`;
  available repository disk space increased from 17 to 40 GiB.
- Resumed workspace all-target Clippy completed successfully with warnings
  denied (exit 0). The full workspace build and remaining smoke/security gates
  are now running; publication remains pending their results.
- Full workspace build exited 0. Default launcher/config and cache-report
  smoke checks passed before the frontend feature builds started. Source review
  confirmed blueprint feed labels exclude Complete, so the coordinator's feed
  cannot independently bypass H21's returned-status rule.
- Desktop-only frontend build passed (7m23s). The serial extra-check script
  progressed to the CLI-only build, proving launcher/cache smoke and desktop
  commands returned successfully under `set -euo pipefail`. Saved these substep
  results separately; CLI/WASM builds, benchmark smoke and security scans remain
  pending. No new commit has been pushed.
- CLI-only frontend build, CLI startup/dispatch smoke checks and all four
  wasm32-wasip2 guest builds passed. The serial script has reached the nine
  release benchmark smoke targets. Those and the subsequent palette/Python
  checks and security scans remain pending.

## 2026-11-06 — H29: declared Rust minimum contradicts dependencies

- The workspace declares `rust-version = "1.88"`, but its required SQLx 0.9.0
  and SQLite backend declare Rust 1.94.0. Those packages are used in the passed
  workspace build. Also found higher minimums in opentelemetry-langfuse 0.7.0
  (1.93.1) and tree-sitter 0.27.1 (1.90).
- Verified these values using locked offline Cargo metadata and the downloaded
  dependency manifests. Current CI uses Rust 1.96.0; its green result does not
  establish 1.88 support. H29 requires testing the actual supported minimum and
  aligning the manifest/documentation/CI contract, without claiming an untested
  version. No toolchain or dependency change is mixed into H21 validation.

## 2026-11-07 — H30: remove the dependency failing the security gate

- H21's remaining nine release benchmark smoke targets, palette check and six
  Python tests passed. The full battery then stopped at cargo-deny:
  RUSTSEC-2026-0441 reports `pin-utils` as unmaintained. A separate cargo-audit
  returned zero but emitted the same maintenance warning; that is not a clean
  security result. The dependency path was `iced_futures` → `wasmtimer` 0.4.3
  → `pin-utils` 0.1.0. This advisory is a maintenance finding, not a claimed
  exploit.
- Updated only the locked `wasmtimer` version to 0.4.5, within iced_futures'
  existing compatible requirement. This removes `pin-utils` and uses the
  already-locked `pin-project-lite`; no advisory exceptions or warning-policy
  changes were added. Upstream's [pinned changelog](https://github.com/whizsid/wasmtimer-rs/blob/101a11e164f3e4fad93758147e580bb72ecb79e1/CHANGELOG.md)
  records the replacement in 0.4.4 and an Arc leak fix in 0.4.5.
- Restarted the full local CI-equivalent battery on the combined H21/H30 tree,
  with security scans first and Rust warnings denied. The previous H21 logs
  remain intact; new commands and results use the `h30-` artifact prefix.
  Commit/push and exact-head remote CI verification remain pending.
- Both fresh security scans passed after the lockfile update. Cargo-audit
  reports no warnings; cargo-deny still reports the 74 duplicate-version
  families tracked separately. All seven focused stage tests, formatting and
  diff checks also passed. The complete workspace suite is running.
- The combined H21/H30 tree passed the full local battery: 6,077 workspace
  tests, zero failed, 16 ignored across 85 unit/integration/doc-test groups;
  all-target Clippy and all builds with warnings denied; default launcher,
  cache-report and CLI smoke checks; desktop-only/CLI-only builds; four WASM
  guest builds; nine release benchmark smoke targets; palette checks; six
  Python tests; formatting; and both security scans. Source, workflow and
  lockfile diffs match the validation snapshot. No compiler warning was emitted.
- Added a direct `wasmtimer` wasm32-wasip2 compile check because the four guest
  plugins do not depend on Iced's timer. This checks the updated package itself
  on a WASM target; it does not claim browser runtime testing.

## 2026-11-11 — H31: repair SQLite and SQLCipher together

- On resumption, the entire untracked `target/` directory was absent and the
  extra WASM check's process handle was unknown. Its completion cannot be
  established. The November 7 full-battery results were observed directly and
  remain recorded above, but their raw logs are no longer available. The
  tracked source changes still matched the inspected November 7 diff.
- Refreshed security scans before publication. Cargo-deny failed on
  [RUSTSEC-2026-0459](https://rustsec.org/advisories/RUSTSEC-2026-0459.html),
  issued November 9: `libsqlite3-sys` 0.37.0 bundles an affected SQLite engine.
  Database files paired with crafted WAL files can disclose process memory.
  Nothing has been committed or pushed with this failure unresolved.
- Verified the published dependency contracts: SQLx 0.9.0 caps
  `libsqlite3-sys` below 0.38; 0.39.x patches plain SQLite but retains an
  affected SQLCipher amalgamation. Version 0.40.0 uses SQLCipher 4.20.0 with
  SQLite 3.54.1. Updated the workspace requirement and vendored only SQLx's
  0.9.0 SQLite driver to change that dependency requirement. Its Rust source
  is unchanged; provenance, licenses and retirement instructions are included.
- Added a runtime version regression using `SELECT sqlite_version()` so a
  passing generic advisory scan cannot mask an affected SQLCipher build.
  Native CI runs it on Linux/macOS/Windows. Existing encryption feature gates
  remain intact. Dependency resolution changed only the SQLite binding,
  driver source and SQLCipher source package beyond H30's timer update.
- This dependency change invalidates using November 7's full battery as
  verification of the final tree. Fresh security, storage and full-workspace
  verification are required before publication.
- Cargo-deny's advisory check now passes. Its license check initially rejected
  the new source package's SQLite `blessing` and LibTomCrypt `WTFPL` license
  identifiers. Reviewed the shipped component notices and added an exact-version,
  package-scoped license allowance for `sqlcipher-src =420.0.0`; no advisory
  ignore or global license allowance was added. The next cargo-deny run passed
  all four gates. The existing duplicate-version warnings remain visible.
- Native CI also runs the at-rest storage regressions on Linux/macOS, where
  SQLCipher is enabled. Windows retains its existing encryption availability
  behavior and runs the linked-engine version regression. The full session
  suite is rebuilding locally with warnings denied.
- The full session library suite passed: 207 tests, zero failed/ignored,
  including the runtime engine-version regression, encrypted creation,
  wrong-key rejection, plaintext migration, read-only inspection, recovery and
  encrypted audit archive tests. Rust warnings were denied. Cargo-audit also
  passed without warnings; cargo-deny passed with the 74 tracked duplicate
  warnings. The native workflow YAML parses, and every vendored driver source
  file matches the published 0.9.0 bytes.
- Started the full final-tree battery (`h31-validate.py`): direct WASM timer
  compilation, H21 regressions, workspace unit/integration/doc tests, all-target
  Clippy, all builds/frontend variants, launcher/CLI/cache smoke, WASM guests,
  nine release benchmark targets, palette/Python checks and fresh security
  scans. Its statuses are written per completed command. Publication and
  exact-head GitHub verification remain pending.
- The direct WASM timer check passed. After a tool-session handoff, the
  validation coordinator was gone but its orphaned Cargo child was still
  actively compiling the orchestrator target (confirmed through its process,
  compiler children and log descriptor). Kept that build running. A detached
  resume coordinator waits for that exact child to finish, preserves its log,
  and then re-runs the focused command to capture an authoritative exit status
  before continuing the remaining battery. The source checksum manifest still
  matched every file at handoff; no completed check is inferred from a live or
  orphaned process.
- The orphaned build finished, and the detached coordinator captured a fresh
  successful focused run: all seven stage-tracker regressions passed on the
  repaired dependency tree. Formatting and diff checks also passed. The
  coordinator has advanced to the full workspace suite; Clippy, complete build
  and smoke/security gates remain pending. Code search indexing was refreshed
  successfully.
- CI parity review found the Python dataset-export fixture used the default
  temporary directory. That command runs outside Cargo, so Cargo's TMPDIR
  setting does not govern it. Updated this one fixture to use the repository's
  disk-backed `target/` directory, like the cache smoke script. All six Python
  tests passed. Rust/manifests/lockfile remain unchanged during their run; the
  full pipeline will also run the updated Python suite before finishing.

## 2026-11-11 — H31 battery passed; H32 blocks publication

- The detached runner finished all compilation and runtime gates successfully:
  6,078 workspace tests passed, zero failed, 16 ignored across 85 groups;
  all-target Clippy with warnings denied; full workspace build; both frontend
  builds; launcher/cache/CLI smoke; four WASM guest builds; all nine release
  benchmark targets; palette; six Python tests; formatting and diff checks.
  Source checksums still matched apart from this work log.
- The final cargo-deny scan failed on newly issued
  [RUSTSEC-2026-0486](https://rustsec.org/advisories/RUSTSEC-2026-0486.html):
  `rustix` 1.1.4 can mark unwritten extended-attribute buffer memory as
  initialized. The unaffected 0.38 series is separate; the affected 1.x copy
  arrives through multiple transitive paths. No Concerto-specific exploit is
  claimed. The runner stopped at this failure, so its final audit command did
  not run. Earlier audit success does not certify this later advisory state.
- Updated the affected lockfile package to patched `rustix` 1.1.6. Cargo's
  update also reassigned several unrelated Windows dependency edges to older
  already-locked versions. Preserved the previously tested Windows selections:
  the new rustix accepts `windows-sys >=0.52, <0.62`, and locked offline Cargo
  metadata validates the resulting graph. Only rustix's version/checksum and
  references change beyond H30/H31. No advisory suppression was added.
- The full final-tree battery must run on this latest lockfile before
  publication. Earlier successful gates are retained as evidence of H21/H31,
  not substituted for validation of the new dependency tree.
- Fresh cargo-deny and cargo-audit both passed on the rustix 1.1.6 lockfile;
  the direct WASM timer check passed as well. The detached H32 coordinator is
  running the complete battery with Rust warnings denied and TMPDIR explicitly
  set to `/var/tmp`. H31 logs/statuses remain intact. The final PR description
  is prepared locally with validation deliberately marked pending.
- On the rustix-updated tree, all seven stage regressions passed, followed by
  formatting and diff checks. The full workspace suite is running.
- Staged the vendored driver and reviewed all 56 text files (about 387 KiB).
  The staged diff check found trailing spaces in three upstream doc-comment
  lines and extra EOF blank lines in the copied licenses. Removed those and
  updated the provenance note; staged diff checks now pass. A source comparison
  confirms executable Rust is unchanged and only those trailing doc-comment
  spaces differ from the published driver. The validation checksum manifest
  records this documentation-only normalization explicitly.
- Saved H21's three Rust files as local commit `b7f9e65` after the completed
  full-workspace/Clippy checks and the rustix-updated focused regression pass.
  This is not a claim that the bare intermediate commit has current green
  security CI: the dependency repairs, native workflow additions and this log
  remain pending in the integration worktree. No push was made. The final
  combined tree must finish its battery before the series is published.
- Saved the verified Python fixture change as local commit `e2948b7` and the
  SQLite/timer repair as `99c571d`. The latter uses the checksum-verified H31
  lockfile in its commit; the rustix 1.1.6 update remains in the working tree
  for its own commit after validation. Vendored text files use normal 0644
  permissions; no executable source-file flags or build artifacts are included.
  The current integration worktree retains every pending change, and no commits
  have been pushed. Native CI additions and the final verification log remain
  part of the unpublished series.
- Saved native CI coverage as local commit `e0b03e7` after checking the YAML,
  three-platform matrix and SQLCipher platform condition. Its Linux tests were
  exercised by the passing focused/session/workspace suites; Windows/macOS
  execution is still required on the final pushed head. The H32 workspace
  command remains live and is linking integration binaries; process and cgroup
  checks show no OOM event. No restart, warning suppression or push was made.


## 2026-11-12 — H21/H30/H31/H32 complete local verification

- The detached H32 coordinator completed every command with exit zero. The
  final dependency tree passed 6,078 workspace unit/integration/doc tests,
  zero failed and 16 ignored across 85 groups; all-target Clippy with warnings
  denied; full workspace and both single-frontend builds; launcher/cache/CLI
  smoke; all four WASM guest builds; nine release benchmark smoke targets;
  formatting, diff hygiene, palette, six Python tests and both security scans.
  All seven stage-tracker regressions and the direct WASM timer check passed.
- Compared all 994 recorded source hashes against the current tree: only this
  work log differs. Compiler logs contain no warning lines. Cargo-deny still
  reports the tracked duplicate-version families; this is not a claim that
  H28 is resolved or that the entire repository is warning-free.
- Prepared H28 in the disk-backed `Concerto-worktrees/h28` worktree. Removing
  the unused `utoipa-axum` manifest entries removes four packages (the bridge,
  Axum 0.7, axum-core 0.4 and matchit 0.7). Offline metadata resolution preserves
  every retained package's enabled features. No builds were started there
  while the main battery ran. This worktree starts before H32's rustix update;
  its lockfile must not replace the final integration lockfile. API tests and
  final integration verification remain pending. The main worktree under
  validation was not changed by this preparation.
- Publication and Linux/macOS/Windows checks on the final pushed head remain
  required before taking the next change into the integration branch.
- Refreshed both security scans immediately before publication on November
  12: cargo-deny and cargo-audit passed, with no new advisory suppression.


## 2026-11-12 — H28 isolated unused Axum dependency cleanup

- Published the locally verified H21/H30/H31/H32 series as `f8d91bb` in PR
  #379. Main CI run 43127596886 and native CI run 43127596759 both identify
  that exact head. At this checkpoint, formatting, palette, WASM guests and
  cargo-deny passed; the other eight checks remain in progress. No later
  integration milestone has been pushed.
- Advanced the isolated H28 worktree to `f8d91bb` before reapplying the two
  manifest removals and Cargo's minimal lockfile cleanup. The rustix 1.1.6
  security repair is preserved. Locked offline metadata succeeds and confirms
  exactly four removed packages, no added packages and no changed feature sets
  for retained packages. No source import or call uses `utoipa-axum`.
- Started the complete API-server test suite with Rust warnings denied,
  followed by cargo-deny and cargo-audit. Existing tests cover docs-disabled
  routing, OpenAPI, embedded Swagger assets and authentication boundaries.
  Compilation is still running; this entry does not claim passing API tests
  or resolution of the remaining duplicate-version warnings.
- The Axum-only cleanup passed all 63 API-server tests, its binary/doc-test
  targets, cargo-deny and cargo-audit. Cargo-deny duplicate warnings fell from
  74 to 71. Saved that intermediate validation separately before extending
  the same dependency cleanup.
- Reviewed API source, startup and route tests: it does not use its direct
  orchestrator, tower-http, serde or ulid declarations. Removed those four
  declarations, plus the now-unused workspace tower-http declaration. The
  revised lockfile removes five packages in total, adds none, and preserves
  the enabled features of every retained package in workspace metadata.
  Existing authentication and rate-limit middleware remain implemented in
  API source; no route implementation is changed.
- The all-platform normal/build dependency closure reachable from API-server
  shrinks from 707 packages to 444 in resolved metadata. This is a dependency
  count, not a measured compile-time or runtime performance claim. Started
  fresh API tests and a binary build, security scans, and an exact parsed-JSON
  comparison of generated OpenAPI output with the published build. Results
  for this expanded cleanup are still pending.
- The expanded API cleanup passed all 63 tests, its binary build, both
  security scans and parsed-JSON equality of generated OpenAPI output with
  the published binary. Cargo-deny duplicate warnings fell to 70. Saved this
  intermediate validation before the directory dependency consolidation.
- The desktop separately selected dirs 5 while the workspace selected dirs 6.
  Context7 did not index this library; inspected the downloaded published
  sources and pinned upstream sources instead. Linux/macOS lookup code is
  unchanged; the Windows helper changes the null-handle expression for newer
  Windows bindings. Upstream source:
  https://github.com/dirs-dev/dirs-sys-rs/blob/8bcd4aa2c35990d57a2cff2953793525fc42709c/src/lib.rs.
  Switched desktop to the workspace dependency. The remaining dirs 5 edge was
  an unused orchestrator dependency (text occurrences are local variable names
  and comments); removed that declaration as well.
- Froze these manifest/lockfile changes for the complete local battery in the
  isolated worktree. The published integration head remains f8d91bb while its
  required GitHub checks run. No warning policy or advisory exception changes
  are included. Full validation of this combined cleanup is still pending.
- The combined cleanup's initial cargo-deny scan passed with 67 duplicate
  warning families (74 before cleanup), with no other warning categories.
  Initial cargo-audit, direct WASM timer compilation, all seven stage-tracker
  regressions, formatting and diff checks passed. Full workspace validation
  is now running; no source changes have been made since its snapshot.

## 2026-11-12 — H16 execution-path review during verification

- Traced the coverage entry points in `crates/eval/src/lib.rs`. Repository
  searches found no production callers of these public EvalEngine coverage
  methods outside the module; the similarly named desktop method computes
  UI run coverage and is unrelated. Existing coverage tests exercise parsers
  with invented Tarpaulin fields, not the real subprocess/report contract.
- In addition to the recorded process-status, report-file, UTF-8 and
  cancellation defects, discovery probes ambient `cargo` while
  `run_with_coverage` can execute through a configured shell profile.
  Standalone `run_coverage` ignores that profile entirely. Discovery and
  execution need one consistent environment. `run_command` provides bounded
  async execution but does not apply shell profiles, so simply routing all
  coverage through it unchanged would lose that contract.
- Planned execution regressions: nonzero version probes must not select a
  tool; profile-scoped discovery must match execution; report JSON must come
  from a unique run-specific file and remain separate from stdout/stderr;
  zero/ignored-only tests, malformed summaries and a failed test run must not
  pass; Unicode diagnostic truncation must not panic; cancellation before
  discovery and during execution must propagate through all three entry
  points; deadline and report failures must stay explicit. Preserve the
  existing governed-executor fail-closed boundary (no direct coverage spawn).
  No H16 implementation or test result is claimed yet.


## 2026-11-12 — Published head green; H33 fixture isolation repair

- All twelve required GitHub checks passed on exact head
  `f8d91bb4fd45d94e7c3a10aebb1ab1b5e2c57c99`:
  [main CI](https://github.com/NefaroXX/Concerto/actions/runs/43127596886)
  and [native CI](https://github.com/NefaroXX/Concerto/actions/runs/43127596759).
  Updated PR #379 with that evidence. Linux/macOS ran 74 gate, one cleanup,
  one SQLite runtime-version, 25 encrypted-storage, eight rollback and seven
  stage-tracker tests; Windows ran 73, one, one, six and seven respectively
  (encrypted storage remains intentionally unavailable on Windows).
- The H28 local workspace run stopped at `cargo_verification` with one failure.
  Its passing/empty-test fixture executed the separate fixture's deliberately
  failing root/module tests. Both temporary projects used package name
  `h04_fixture`; the isolated-worktree runner's inherited `CARGO_TARGET_DIR`
  made them share the same test artifact path. This is a fixture defect in
  the regression tests added during this work, not an excused baseline issue.
  The original failed log/status remain preserved under `h28-final-*`.
- Assigned each temporary fixture a unique Cargo package identity, preserving
  the real direct/fallback execution paths and parallel testing. Started the
  complete three-test target with the same inherited target directory and
  warnings denied. Its result is pending; the full workspace and remaining
  CI-equivalent gates must complete after this repair before publication.
- H16 preparation is isolated in `Concerto-worktrees/h16`: four parser
  regressions cover the released Tarpaulin report fields, measured zero versus
  absent data, impossible measurements and out-of-range LLVM percentages.
  They have not run; no coverage implementation change is claimed.
- H33 focused verification passed all three Cargo integration tests with
  the same inherited shared target directory and Rust warnings denied. The
  combined tree is proceeding through the full workspace and remaining gates.
- The repaired tree passed the full workspace suite: 6,078 tests,
  0 failed and 16 ignored across 85 unit/integration/doc groups.
  Source hashes match the validation snapshot. Clippy and the remaining
  build/smoke/benchmark/security gates are running; publication remains pending.

- All-target Clippy with warnings denied and the full workspace build passed
  on the repaired H28/H33 tree. Frontend/launcher/WASM/benchmark smoke checks
  and final scans are still running.

## 2026-11-12 — H34: incomplete subprocess output lacks a verdict

- While evaluating process-runner reuse for H16, traced
  `ProcessHandle::read_bounded` in `crates/tools/src/process.rs`: it captures
  the first 10 MiB per stream, drains and discards the rest, and returns only
  a String. Pipe read errors also break the loop without preserving the error.
  `ProcessOutput` carries no completeness flag. The direct coverage code
  currently uses a different, unbounded capture path, so blindly substituting
  this helper would weaken coverage verification.
- `test_output::completed_result` in `crates/eval/src/test_output.rs` accepts
  Cargo exit zero when captured output contains a passing summary and no
  failing/malformed summary. A captured passing prefix with a discarded later
  failure therefore needs explicit incomplete-output handling at the process
  boundary. A nonzero child exit still fails regardless of captured text;
  this concern is successful exits with inconsistent or incomplete evidence.
  This is a source-traced failure path; a process-level regression
  must reproduce it before the repair is claimed. Do not infer output
  completeness from a successful child exit or hide the issue with a larger
  capture limit. Record it separately from H16's Unicode display truncation.
- Both frontend variants, launcher/cache/CLI smoke and all four WASM
  guests passed. The remaining release benchmark targets are compiling.
- Added the three-test Cargo verification integration target to every native
  CI platform with an explicitly shared CARGO_TARGET_DIR. The YAML, platform
  matrix and warning policy validate; the exact command already passed
  locally under that environment. This workflow-only change does not alter
  the Rust/manifests/lockfile under validation and still requires execution
  on the final published head.


## 2026-11-12 — H28/H33 complete local verification

- The repaired combined tree passed the full local battery: 6,078 workspace
  tests, zero failed, 16 ignored across 85 groups; warnings-denied all-target
  Clippy; full workspace and both frontend builds; launcher/cache/CLI smoke;
  four WASM guests; all nine release benchmark smoke targets; formatting,
  palette, six Python tests and fresh cargo-deny/cargo-audit scans.
- Cargo-deny now reports 67 duplicate-version families, down from 74, with
  no other warning category. Cargo-audit reports no warnings. No advisory or
  warning suppression was added. H28 remains open for the remaining dependency
  review; this batch removes 17 packages and adds none.
- Every Rust source, manifest and lockfile hash matches the repaired validation
  snapshot. Subsequent differences are only the changelog, this log and the
  reviewed native-workflow step whose exact command already passed locally.
  The earlier failed workspace run remains recorded; the successful full run
  verifies the fixture repair under the same inherited shared target setting.
- The fixture repair is local commit ad5aea4. The native regression workflow
  and dependency cleanup are being saved separately before publication; the
  final head still needs all required GitHub checks, including the new native
  shared-target integration step. No H16 implementation has been mixed in.


## 2026-11-12 — H16 parser regression draft

- Added four isolated parser regressions for real Tarpaulin percentages,
  measured zero versus missing fields, invalid aggregate measurements, and
  invalid LLVM line/function/branch percentages. Report shape verified against
  https://github.com/xd009642/tarpaulin/blob/0.37.5/src/report/json.rs.
- Formatting has been applied. No baseline execution or implementation fix
  yet: Cargo compilation remains serialized behind the H28/H33 verification.
  This worktree starts at f8d91bb and must incorporate the verified dependency
  cleanup before integration.
- Added three Unix process-level regression tests using a per-fixture
  shell profile and fake Cargo executable. They cover profile-local tool
  discovery/report files, empty and ignored-only suites, and Unicode output.
  Fixtures use disk-backed directories with spaces, avoid global environment
  mutation, and refuse report paths outside their own target directory even
  when exercising the unfixed implementation. Formatting and diff checks
  pass; execution remains queued behind the active H28/H33 battery.

- Advanced this isolated worktree to published 43a3e79, retaining the drafted
  tests and the verified H28/H33 cleanup. Starting baseline execution of the
  seven coverage regressions; no coverage implementation change yet.


## 2026-11-12 — Published cleanup green; H16 failures reproduced

- Both GitHub workflows completed successfully on exact head
  `43a3e7960de997a371cb4aa04ee79b422d734ff0`: main run 43230517229
  and native run 43230517228. All twelve required checks are green, including
  shared-target Cargo fixture verification on Linux, macOS and Windows.
  Updated PR #379 to identify this verified head explicitly.
- The seven H16 regressions compiled without warnings and all seven failed
  against that head before implementation changes. Real Tarpaulin fields
  incorrectly produced zero; missing reports and impossible percentages were
  accepted. Unicode output panicked at a non-character byte boundary.
  Report-file guards rejected the legacy /dev/stdout path with exit 65.
  The empty-suite case stopped at that guard too, so its false-success
  assertion still needs independent execution after report handling is fixed.
- Evidence: target/harness-reliability/h16-baseline.log and status JSON,
  with the baseline source copies and hashes retained alongside them.

## 2026-11-12 — H16 initial implementation and targeted evidence

- Moved coverage execution/parsing into its own module. Runs now discover the
  coverage executable through the same shell profile used for execution, require
  a successful version probe, and share one asynchronous, cancellable deadline.
  Scoped and standalone entrypoints use that path instead of launching a second
  test suite or swallowing coverage/cancellation errors.
- Reports live in unique temporary directories under the project's target/,
  with generated relative paths safe for shell profiles even when the project
  path contains spaces. Reports are read separately from diagnostics; missing,
  malformed, non-regular or oversized reports fail explicitly. Cleanup runs on
  success and early return. Tarpaulin uses its released coverage/count fields;
  LLVM metrics require valid counts/percentages and a single dataset.
- Test success uses the existing complete libtest-summary interpreter and
  character-safe display tail. Empty and ignored-only suites now execute their
  negative assertions successfully. Nonzero commands retain their failure and
  do not attach partial coverage.
- Added a checked entrypoint to the shared process runner so coverage cannot
  accept silently truncated/read-failed output. It retains the existing process
  group cancellation/timeout mechanism and bounded pipe draining. Other legacy
  callers still use their existing capture contract: H34 is not resolved by
  this coverage-specific use of the checked path.
- First repair run: all seven original regressions pass. Expanded eval package
  run: 103 unit tests and three integration tests pass, including discovery/run
  cancellation and timeout, stale/malformed reports, one instrumented run for
  standalone/scoped entrypoints and failure propagation. Process-runner tests
  and warnings-denied targeted Clippy are still running; full CI verification
  and native coverage execution remain pending. Nothing from H16 is published.

- The checked-process suite completed: 23 passed, including both stdout and
  stderr overflow with successful child exits, exact capture boundaries and
  injected pipe-read failure. Targeted Clippy was interrupted without an exit
  record: its coordinator and every compiler child were confirmed absent
  after the execution environment changed. It remains unverified and will
  resume; no compile failure is inferred from the missing process. The same
  interruption stopped llvm-tools installation; both released coverage tool
  archives downloaded successfully with verified GitHub SHA-256 digests.
- Prepared an explicit ignored live-tool contract test for both released
  coverage tools. This requires external binaries and LLVM tools; it is not
  silently skipped as a default passing test. The default regression suite
  remains self-contained. Added its portable parser and Unix process
  regressions to the native matrix; Windows still runs the portable cases.

- The Clippy metadata failure was traced through concerto-config -> figment
  -> pear. Rebuilding only concerto-config and then figment exposed the next
  dependency in that chain; rebuilding pear, pear_codegen and
  proc-macro2-diagnostics restored resolution. No source/dependency-version
  change was made to those packages. The final targeted all-target Clippy
  completed with warnings denied (h16-clippy-pear.log, exit zero). Retained
  all failed logs and the initially rejected config metadata/hash for diagnosis;
  the initial cause of the cache inconsistency is not established.
- Added report-size/type and concurrent-report-path regressions, and extended
  the policy test to standalone/scoped coverage. LLVM requests summary-only
  JSON because only aggregate measurements are consumed. Coverage follows the
  selected tool's supported test types; llvm-cov's stable-Rust run does not
  instrument doctests. Broader package testing is running on these additions.

## 2026-11-12 — H16 released-tool check and full validation start

- The broader package run passed 465 tests: 106 eval units, three Cargo
  verification integration tests and 356 tools units, with zero failures.
  The external-tool contract test is explicitly ignored by default and was
  then run separately; it is not counted as passing in that default run.
- Real cargo-llvm-cov 0.9.1 and cargo-tarpaulin 0.37.5 both executed a real
  fixture test and produced parsed reports (87.5% and 75% line coverage,
  respectively; different instrumentation/measurement semantics, not a
  comparison benchmark). Both runs used project paths containing spaces and
  disk-backed isolated fixture build directories. Tarpaulin used its LLVM
  engine. The LLVM-tools component installation completed successfully.
- The first live test exposed a defect in the new fixture launcher: using
  env!("CARGO") called the bare toolchain Cargo, which cannot interpret
  Tarpaulin's internal +toolchain directive. The fixture now preserves the
  PATH Cargo launcher. The failed live log is retained; after that fixture
  repair, the real-tool test passed for both tools. No production workaround
  was needed. Evidence: h16-live.log and h16-live-launcher.log.
- Starting the full workspace/CI battery from a source hash snapshot. This
  includes warnings-denied Clippy/builds, tests and doctests, frontend/WASM/
  benchmark smoke checks, palette/Python checks and both supply-chain gates.
  Native CI must still run on the final published head. H16 is not yet marked
  fully verified or published; the existing published head remains 43a3e79
  with all twelve required checks green.


## 2026-11-14 — H16 full runtime battery; refreshed security findings

- The H16 coordinator finished. Workspace tests passed: 6,100 passed, zero
  failed, 17 ignored across 86 groups. All-target Clippy with warnings denied,
  full/default and both frontend builds, launcher/cache/CLI smoke, four WASM
  guests, nine release benchmark smokes, formatting, palette and Python checks
  passed. All 998 files match the recorded source snapshot exactly.
- The original audit process returned zero but logged registry timeout errors.
  That is not a complete yanked-package check; its exit code is not treated as
  sufficient verification. The subsequent fresh audit additionally found
  RUSTSEC-2026-0538 in quinn-udp 0.5.15 (raw lockfile gate). Cargo-deny still
  passed. Nothing is published until both gates are fully verified.
- H35: updated quinn-udp to patched 0.5.16. The fetched RustSec advisory
  describes a receive-loop denial of service in the recvmsg paths on affected
  non-Linux/non-Windows targets. Kept all prior dependency selections: Cargo's
  update initially reselected several broad windows-sys requirements, so those
  unrelated changes were removed after checking each published requirement.
  cargo metadata --locked --offline validates the resulting lockfile. Only
  the quinn-udp version/checksum and quinn's resolved edge differ; no new
  package or advisory suppression was added. Metadata node membership alone
  is not proof of an enabled build path.
- H36: cargo-audit 0.22.2 source confirms registry lookup errors are printed
  without entering the returned warnings or failure status. Added
  scripts/check-cargo-audit.py after the existing RustSec CI action: it retains
  the same advisory exceptions, denies warnings, and independently rejects
  error/warning diagnostics even when the process exits zero. Seven real
  child-process regression tests pass; all 13 Python tests pass. The strict
  gate is now being exercised against the real registry.
- Evidence: h16-full-* logs, h16-source-sha256.json, h16-audit-refresh.log,
  h35-resolved.lock (including discarded unrelated resolver changes),
  h35-metadata.json and h36-strict-audit.log. The previous passing runtime
  snapshot does not certify these subsequent lockfile/CI changes; final
  combined validation will run after the security checks complete.

- The patched cargo-deny scan passed. `cargo tree --locked --target all -i
  quinn-udp` reports no enabled reverse dependency, confirming the raw-lockfile
  gate is needed for this optional dependency. The first real strict audit
  rejected a lock-contention warning caused by running it alongside cargo-deny
  against the shared advisory database; it found no remaining vulnerability
  or registry timeout. Both processes completed. Rerunning the strict audit
  alone now, and future local security gates will be serialized. The warning
  was not suppressed or reclassified as success.

- The serialized strict audit completed with exit zero and no error/warning
  diagnostics: freshly fetched database, 1,509 advisories, 1,079 lockfile
  dependencies. Both the advisory scan and registry checks completed. The
  patched cargo-deny scan also passed. Starting final combined validation with
  the minimal quinn patch, strict audit wrapper, 13 Python tests and current
  coverage sources; artifacts use the h16-final-* prefix to preserve the
  earlier runtime-only results and incomplete audit evidence.


## 2026-11-14 — H16/H35/H36 final combined local verification

- Final combined validation completed successfully: 6,100 workspace tests,
  zero failures, 17 explicitly ignored tests across 86 groups; the released
  llvm-cov/Tarpaulin contract test also passed separately. All-target Clippy
  with warnings denied, workspace/frontend builds, launcher/cache/CLI smoke,
  four WASM guest builds, nine release benchmark smoke targets, formatting,
  palette checks and all 13 Python tests passed. Both workflow YAML files parse.
- Both fresh security gates passed. Cargo-deny retains 67 duplicate-version
  warning families and no other warning category; H28 remains open. The strict
  raw-lockfile audit fetched 1,509 advisories and checked 1,079 dependencies
  without errors or warnings, including successful registry checks. No ignore
  or suppression was added.
- All 1,000 source-snapshot files matched after validation. Only this final
  evidence entry is added afterward. The isolated H09 worktree contains two
  drafted durable-compaction regressions, not an implementation, and has not
  run Cargo while this battery was active.
- Saving the quinn dependency repair, coverage repair and stricter audit gate
  in separate commits, followed by their documentation/work-log update. The
  final published head still requires every remote check; local results are
  not presented as native macOS/Windows execution of that new head.

- Saved dependency patch 7d2ab8f, coverage repair 62d1692 and strict audit gate
  e4af9d6 as separate commits. This documentation commit records their shared
  verification evidence; publication and exact-head remote checks follow.


## 2026-11-12 — H09 regression preparation (isolated branch)

- Created fix/harness-compaction-continuity at published 43a3e79 in the
  disk-backed h09 worktree. H16's full battery continues on its unchanged
  isolated source snapshot; no Cargo compilation starts here concurrently.
- Source review confirms two separate clipping boundaries: per-message
  excerpts in summarize_messages and per-child excerpts in summarize_children.
  materialize_history retains original system messages but replaces compacted
  user/assistant messages with those excerpts, so retaining the original audit
  transcript does not preserve instructions in the active model request.
- Drafted durable-store regressions for a constraint after a long user
  preamble and one that survives a leaf checkpoint but disappears after its
  hierarchical merge. They assert model-visible continuity without prescribing
  an implementation. No implementation change or test execution yet.
- The provider context guard also drops older user groups, so fixing only
  durable compaction would not establish end-to-end continuity. ADR-48
  intentionally excludes in-loop LLM summarization; any repair must respect
  that constraint and account for budgets without silently losing instructions.

- Advanced the isolated H09 worktree to published 66309f8 on November 14,
  retaining both drafted regressions. H16/H35/H36 passed the complete final
  local battery and are now awaiting GitHub checks. Starting H09 baseline
  execution with no compaction implementation change.

## 2026-11-14 — published milestone green; H09 reproduced

- All twelve required checks passed on exact published head
  `66309f8e01a345e63a88a017035498d504556a5d`: main run
  [43620320067](https://github.com/NefaroXX/Concerto/actions/runs/43620320067)
  and native run
  [43620319861](https://github.com/NefaroXX/Concerto/actions/runs/43620319861).
  Both workflow conclusions and their head SHA were checked. PR #379 now
  records those results. H16/H35/H36 have passed local and remote validation;
  seven other findings remain open.
- Both original H09 regressions failed against that head with implementation
  unchanged (exit 101, zero passed, two failed). The long-preamble constraint
  disappears at leaf construction; the second constraint survives a leaf but
  disappears after a hierarchical merge. Artifacts: `h09-baseline.log`,
  `h09-baseline-status.json`, source hashes, patch and regression-source copy
  under `target/harness-reliability/` in the main worktree.
- Expanding coverage to original role/order, unfinished assistant commitments
  and the final provider request. A substring in an untrusted system summary
  is not equivalent to a user instruction. The provider guard also clips
  literal XML-like markers inside user messages without provenance.
- Repair direction: preserve user/assistant conversational text and authority;
  reduce historical tool data deterministically; return explicit context
  overflow when mandatory text cannot fit. No keyword-based importance
  classifier or in-loop LLM summarization. This changes ADR-48's lossy-window
  contract and will be documented with its cost and limits before publication.

## 2026-11-14 — H09 first repair; remaining wire and task-state boundaries

- Four durable-compaction regressions and four provider-guard regressions
  failed before their respective implementation changes. Baseline artifacts:
  `h09-expanded-baseline.log`, `h09-provider-baseline.log`, saved regression
  sources and provider source hashes. Cargo stopped at the failing orchestrator
  target in the combined baseline, so the provider target was run separately;
  both executions returned 101 with four assertion failures each.
- The first repair retains user and assistant conversational text in original
  roles/order from the persisted source, including when loading legacy or
  hierarchical checkpoints. Historical tool calls/results are reduced together;
  recent exchanges remain verbatim. Plain conversation does not gain a redundant
  lossy summary. The provider guard no longer drops conversation groups or
  clips conversational prose, and user-authored markers cannot authorize loss.
- Nine focused regressions passed. A broader run exposed one old text-only
  fixture requiring arbitrary prose truncation. Its reduction assertion now
  exercises complete tool exchanges and retains the shrink requirement;
  separate regressions demand exact conversational preservation. The expanded
  context run passes 66 tests (34 orchestrator, 32 provider), including retry
  preservation and durable reload through the real guard. Logs:
  `h09-focused.log`, `h09-context-first.log`, `h09-context-second.log`.
- H37: tracing the final wire conversion found that both Anthropic and Gemini
  overwrite the system prompt for every System message. PromptBuilder prepends
  the main system prompt and appends materialized history, which can contain
  checkpoint System messages. Consequently the final checkpoint can replace
  the main policy prompt on these provider families. Existing adapter tests
  explicitly encode last-system-wins; new independent regressions assert that
  both policy and checkpoint evidence survive. This is not certified by the
  guard-level capture test.
- The guard still trims working memory/run-state/previous-result blocks inside
  system messages. Those can contain active tasks, not merely optional retrieved
  evidence. Added a regression for this remaining H09 path. Wire and task-state
  regressions are running in `h09-wire-baseline.log`; no passing result or full
  H09 validation is claimed yet. ADR-85 remains proposed until these boundaries
  and the full battery are verified. Published head remains green 66309f8.

- The additional baseline completed: both system-policy wire regressions and
  the active system-task-state regression failed (`h09-wire-baseline.log`;
  eleven earlier regressions passed). The guard now retains working memory,
  run state, prior conversation and prior-result blocks even in system
  messages; only retrieved/file evidence retains a clipping budget.
- H37 also covers Gemini dropping assistant text whenever the same message
  carries tool calls. Its independent regression failed before that edit
  (`h37-assistant-baseline.log`, nine other provider regressions passed).
  Both adapters now join system text in source order; Gemini retains nonempty
  assistant text beside function calls, leaving each opaque thought signature
  on its original call. Anthropic cache-boundary validation stays within the
  first system message; new tests cover Unicode and an appended checkpoint.
- Checked current primary API references through Context7: Anthropic's
  [Messages system parameter](https://github.com/anthropics/anthropic-sdk-python/blob/main/src/anthropic/resources/messages/messages.py)
  and [text block cache control](https://github.com/anthropics/anthropic-sdk-python/blob/main/src/anthropic/types/text_block_param.py),
  and Google's [system instruction request format](https://ai.google.dev/gemini-api/docs/generate-content/text-generation).
  Existing single-system request representation remains unchanged.
- Running all provider/orchestrator library tests on the combined repair with
  Rust warnings denied (`h09-h37-packages.log`). This is package validation;
  the full CI battery and remote checks remain required before publication.

- All provider/orchestrator library tests passed: 2,502 passed, zero failed,
  two intentionally ignored (1,897 orchestrator and 605 provider). Extended the
  durable-reload regression afterward to assert that the actual native wire
  bodies contain every conversational text and the original system policy;
  this addition will be covered by the full battery. Formatting/diff checks
  pass. The existing API wire snapshots now retain Gemini assistant text.
- H38 follow-up: current Gemini decoding emits text into a flat delta and
  buffers function calls separately; `Message` stores one content string and
  a tool-call vector. That cannot encode arbitrary original text/call part
  order or a signature attached to a text part. Google's
  [thought-signature contract](https://ai.google.dev/gemini-api/docs/generate-content/thinking)
  requires complete signed parts on replay. The H37 patch preserves canonical
  assistant text and existing call signatures, but does not establish lossless
  native-part replay. A native-response reproduction and an explicit persisted
  representation are still needed; this remains an open finding.
- Corrected TESTING.md's stale claim that obsolete rustdoc warnings were
  acceptable: the obsolete lint is absent from Cargo.toml, and the local
  battery denies Rust warnings. Prepared the combined H09/H37 full validation
  with serialized Cargo/security gates. No local package result is being
  substituted for the complete battery or remote validation.

## 2026-11-15 — H09/H37 complete local battery

- The coordinator finished with every check returning zero. Workspace
  unit/integration/doc tests: 6,116 passed, zero failed, 17 deliberately
  ignored across 86 groups. The released llvm-cov/Tarpaulin fixture also
  passed separately. All-target Clippy, full workspace and both frontend
  builds ran with Rust warnings denied and no compiler diagnostics.
- Launcher/cache/CLI smoke, four WASM guest builds, direct wasmtimer WASM
  check, all nine release benchmark smokes, formatting, palette and all 13
  Python tests passed. Fresh serialized supply-chain gates passed: 1,509
  advisories / 1,079 lockfile dependencies in a complete strict audit with
  no diagnostic errors or warnings. Cargo-deny reports only the 67 tracked
  duplicate-version families; H28 remains open.
- All 1,003 source-snapshot files matched exactly after the battery. Final
  review then corrected a stale Gemini module comment claiming text was
  dropped, and added these documentation/evidence notes; executable code is
  unchanged. Evidence is under the main worktree's
  `target/harness-reliability/h09-final-*` prefix, including source hashes,
  per-check logs and `h09-final-status.json`.
- Committing this combined continuity repair and publishing to the existing
  draft PR. H09/H37 remain pending until all checks pass on the new exact
  head; preceding green 66309f8 is not evidence for that head.
- The isolated h38 worktree was created at 66309f8 for the next native-part
  replay investigation. It has not compiled concurrently with this battery.
  H12/H14/H23/H28/H29/H34/H38 remain open after this milestone.

- Refreshed both security gates again on November 15 immediately before
  publication because the full battery's scan finished the previous evening.
  Both passed; strict audit completed without errors/warnings (1,509
  advisories, 1,079 dependencies), and deny retained only duplicate warnings.
  Logs: `h09-prepublish-{deny,audit}.log` and
  `h09-prepublish-security.json`. No source or lockfile adjustment was needed.

## 2026-11-15 — H09/H37 publication; H38 isolated reproduction

- Saved the verified continuity repair as
  `a2a9cfd70a6fb8002e5a35c8b7cc6720fc5af373` and fast-forwarded the existing
  PR branch. The first push reported success, but a subsequent fresh Git
  lookup and GitHub both showed the preceding 66309f8 tip. The commit itself
  existed remotely. An explicit ordinary fast-forward push of the same SHA
  restored agreement; no force push was used and the discrepancy's cause is
  not established. Earlier runs for 66309f8 do not certify this change.
- GitHub and `git ls-remote` now both confirm a2a9cfd. Exact-head workflows:
  main [43661528656](https://github.com/NefaroXX/Concerto/actions/runs/43661528656)
  and native
  [43661528358](https://github.com/NefaroXX/Concerto/actions/runs/43661528358).
  They are still running. PR #379 records the 6,116 passing local tests and
  pending remote result; the main code index was refreshed after publication.
- Advanced the disk-backed h38 worktree to a2a9cfd before adding regressions.
  H38 spans decoding, canonical collection, persisted messages and Gemini
  rendering: decoding emits flat text deltas and buffers calls separately;
  both collectors return `(text, reasoning, tool_calls, usage)`, and Message
  has no ordered native-parts field. Signatures attached to text are dropped
  at decoding. Reproduction must establish these losses before choosing the
  persisted representation, and incomplete attempts must remain non-replayable.

- All three decoder regressions failed against a2a9cfd with implementation
  unchanged (zero passed, three assertion failures, exit 101). Signed and
  unsigned text decode to identical canonical streams; distinct text/call
  orders also decode identically. A `thought: true` text part is emitted as
  visible answer text instead of reasoning. These are direct decoder outputs,
  before any test reconstruction of collector/storage behavior.
- Artifacts: `h38-baseline.log`, `h38-baseline-source-sha256.json`,
  `h38-baseline-regressions.rs` and `h38-baseline.patch` in the main worktree's
  `target/harness-reliability/`. Repair needs an explicit replay channel through
  completion collection and durable messages, with legacy defaults, bounded
  storage, complete-attempt semantics, and provider-specific replay. Existing
  text/call fields cannot reconstruct the missing distinctions.

## 2026-11-15 — H09/H37 exact-head CI certified; H38 implementation

- Both authoritative workflows above completed successfully on
  `a2a9cfd70a6fb8002e5a35c8b7cc6720fc5af373`: all nine main jobs and all
  three native-platform jobs passed. H09/H37 are closed; ADR-85 is accepted.
- H38 implementation is isolated and unpublished. Adding an optional native
  replay field to completion chunks and persisted messages requires explicit
  `None` initialization across other providers and message constructors. Old
  serialized messages and plugin responses retain defaults and omit the field
  when absent. No dependency change is needed. Native replay is bound to its
  canonical response by a BLAKE3 digest so it cannot override edited text/calls.
- Decoder capture is bounded to 8 MiB and 8,192 parts per turn; only a completed
  stream publishes replay metadata. Thought text is routed to reasoning.
  Migration 042 adds a nullable message column. Collector/orchestration wiring
  and end-to-end tests are in progress; this is not yet a verified fix.

- Initial repaired regression run passed all 16 tests (3 core, 3 orchestrator,
  9 providers, 1 sessions), including the original three decoder failures,
  empty signed trailing chunks, native ID echo, loose-schema argument replay,
  incomplete streams, capture bounds, edited canonical content, legacy JSON,
  both collectors, compaction invalidation and SQLite close/reopen through
  both single and batch writes. Log: `h38-focused-third.log`. Earlier targeted
  builds exposed missing fixture initializers and a test's incorrect method
  name; both were fixed rather than skipped. No full-suite claim yet.
- Added actual agent-loop response, specialist Freeform/DesignDoc next-request,
  coordinator status-reply and context-capacity coverage. Google documents
  native function-call IDs as required when present; the decoder now retains
  them and rendering echoes the original ID in the matching tool response.
  Legacy id-less calls keep local `gc_` IDs without emitting them as native IDs.
- **H39:** tracing production persistence found `AgentLoop::persist_run_success`
  and `persist_run_partial` append `output.summary()` with no calls/reasoning;
  the full model conversation lives in `initial_messages` only. The coordinator
  also builds a local dispatch `messages` vector. Adding a persisted field
  proves that stored messages retain replay state, not that runtime settlement
  actually stores every message. A fresh-run/restart regression and a coherent
  transcript persistence design are required next (including duplicate user
  rows, delivered follow-ups, failed turns and usage attribution). H38 does not
  claim to repair this distinct full-transcript persistence gap.

- The expanded focused run passed all 19 regressions, including the actual
  agent response builder, both specialist output modes and coordinator reply
  history (`h38-focused-fourth.log`). Added signature-size overflow and
  cancellation coverage afterward; the full package/workspace runs will cover
  those too. Running all four affected package library suites with warnings
  denied before the complete workspace/CI battery. No commit has been made
  for this unverified milestone.

- All four affected package library suites passed: **3,252 passed, zero
  failed, two intentionally ignored** (528 core, 1,901 orchestrator, 615
  providers, 208 sessions), with Rust warnings denied. Log:
  `h38-packages.log`. An additional cancellation regression and formatting
  cleanup were added after that package compilation; the complete battery
  below covers the final source snapshot.
- Starting the serialized full local CI battery: workspace unit/integration/
  doc tests, all-target Clippy, default/single-frontend builds and smoke runs,
  WASM guests, release benchmark smokes, released coverage fixture, Python,
  palette, formatting, diff and both supply-chain gates. Evidence uses the
  `h38-final-*` prefix in the main repository's `target/harness-reliability/`.
  This source is still unpublished; a passing package subset is not enough.

- The first full-workspace build stopped on a desktop test fixture that aliases
  `Message` as `SessionMessage`; it lacked the newly required optional-field
  initializer. Added `gemini_replay: None` there. Also replaced an unnecessary
  cloned one-element test slice with `std::slice::from_ref` during review.
  The failed attempt and its exact source snapshot are preserved under
  `h38-attempt1/`; no publication occurred. Restarting the complete battery,
  with all-target Clippy first to catch compile/lint issues before longer jobs.


## 2026-11-16 — H38 complete local verification; publication preparation

- The full workspace run passed **6,135 tests, zero failed, 17 intentionally
  ignored**, across 86 unit/integration/doc-test groups. This adds 19 tests to
  the preceding 6,116-test milestone; two existing orchestration tests were
  also strengthened for replay. All-target workspace Clippy passed with
  warnings denied, as did the full workspace build.
- Default launcher commands, cache-report smoke, desktop-only and CLI-only
  builds, CLI runtime smoke, all four WASM guest builds, all nine release
  benchmark smoke targets, the released llvm-cov/Tarpaulin integration fixture,
  13 Python tests, UI palette, formatting and diff checks passed.
- Fresh `cargo deny check` passed advisories, bans, licenses and sources.
  Its **67 duplicate-family warnings remain open under H28**; they were not
  suppressed. The strict cargo-audit wrapper passed with 1,509 advisories and
  1,079 locked dependencies, including registry lookup, with no warnings.
  No dependency or security-exception change is part of H38.
- An environment restart interrupted the earlier workspace compilation: the
  runner and all compiler children were gone, with no workspace exit result.
  There was no readable prior-boot evidence establishing a cause. Preserved
  `h38-interrupted-*` logs/state; verified all **1,009 source hashes** matched;
  resumed only unfinished gates with one Cargo compilation job. The final
  runner completed every gate with exit zero. A final hash check confirmed
  that source stayed unchanged throughout. Evidence is under the main
  repository's `target/harness-reliability/h38-final-*`; this entry is a
  documentation-only addition after validation.
- Launcher smoke used isolated XDG data/config/cache/state directories under
  `target/harness-reliability/h38-app-smoke`, so migration 042 did not modify
  normal application data. All build artifacts remained disk-backed.
- H38 preserves complete native messages through decoding, collection,
  orchestration and explicit SQLite writes/reloads. It does **not** close H39:
  production settlement still substitutes summaries for full provider history.
  Exact-head GitHub checks are required before H38 acceptance.
- H39 preparation is isolated in the `h39` worktree: success and later-provider-
  failure regressions for original call/result persistence, plus a coordinator
  status-reply regression checking visible-once delivery and durable call/result
  ordering. These are prepared, not yet executed or claimed as reproductions.
- **H40:** `multi_agent_task_with_history` clips each message at 4,000 characters
  and stops older history after 16,000 characters. The headless branch uses
  that helper while the inbox branch receives typed history. Two baseline
  probes target lost late constraints and older unresolved obligations. Final
  coverage must capture the actual headless provider request and inspect
  approved-plan semantics. No H39/H40 implementation is included in H38.


## 2026-11-16 — H38 published; H39/H40 reproduced

- Published H38 as `14390eb0a54581ca9deee7562f2d069f974cd8d9` on the existing
  PR branch; Git transport and GitHub agree on the SHA. Exact-head workflows:
  [main 43785417943](https://github.com/NefaroXX/Concerto/actions/runs/43785417943)
  and [native 43785417957](https://github.com/NefaroXX/Concerto/actions/runs/43785417957).
  At this entry nine checks passed; workspace tests, Windows and macOS remain
  running. The main code index was refreshed after publication.
- Advanced the isolated `h39` worktree to that commit and wired the prepared
  tests without changing production implementation. All **three H39 tests
  failed at the missing-original-turn assertion**: successful single-agent
  settlement, a later provider failure after an executed call, and coordinator
  status-reply persistence. Both single-agent tests reached the second provider
  request and had the expected run outcome; the coordinator produced exactly
  one visible reply before the persistence assertion failed.
- Both **H40 baseline probes failed**: a late explicit constraint disappeared
  after per-message clipping and an older unresolved obligation disappeared
  after aggregate clipping. These helper probes establish the cutoff defects;
  provider-request coverage is still required for the repair.
- Both commands exited 101 from assertion failures, with no compilation error.
  All 1,013 source hashes still match the baseline snapshot. Preserved
  `h39-baseline-{transcript,history}.log`, source hashes, patch and copies of all
  three test files under the main `target/harness-reliability/` directory.
  No H39/H40 fix has been committed or published.


## 2026-11-16 — H38 exact-head CI certified; H39 request-level reproduction

- Both workflows linked above completed successfully on exact head
  `14390eb0a54581ca9deee7562f2d069f974cd8d9`: **all nine main jobs and all three
  native-platform jobs passed**. H38 is closed, ADR-86 is accepted, and PR #379
  records this exact-head proof. Eight findings remain open.
- Strengthened the two single-agent H39 probes: after the first run succeeds
  or fails at its second provider request, discard that loop, assemble history
  from the actual session store through `ContextEngine::assemble` with an empty
  fallback, and run a fresh loop whose provider captures its request. Both
  runs complete normally but the captured request lacks the original completed
  assistant/tool exchange; both assertions fail as expected (exit 101, zero
  passed, two failed). The fixture now carries Gemini native state too, so the
  repair must preserve that state as well as text/reasoning/call IDs/results.
- This is a fresh-loop/context-assembly reproduction using SQLite's in-memory
  backend, not an OS-process or on-disk database restart claim. A disk reopen
  integration remains required before claiming whole-run restart fidelity.
  Evidence: `h39-request-baseline.log`, status, source hashes and saved fixture;
  all 1,013 snapshot files matched before these documentation-only updates.
- No H39/H40 production repair has been committed or published. Their failing
  regressions remain isolated from the green PR head in the `h39` worktree.


## 2026-11-16 — H39 first repair passes reproduced transcript failures

- The unpublished repair records completed assistant turns before tool
  execution, then each completed tool result. A bounded cleanup write preserves
  completed work when generation is cancelled; persistence failures remain
  visible. Run summaries remain in the rendered transcript instead of becoming
  replacement model answers. Coordinator status delivery does not insert a
  second assistant message between its original call and result.
- All three transcript regressions now pass (`h39-first-repair.log`), including
  the two fresh-loop provider-request probes. The headless clipping probes
  remain unresolved. This is focused evidence only, not full verification.
- Expanding coverage to a real disk-backed store reopen, text-driver per-turn
  usage, cancellation, incomplete tool batches and display transcript ownership
  before the full battery. No new commit or publication has occurred.

## 2026-11-16 — H39 disk reopen verified; usage reuse defect reproduced

- The success and later-provider-failure fixtures now drop the original loop
  and store, reopen the real disk database, assemble history without fallback,
  and inspect a fresh loop's provider request. Both pass with original text,
  reasoning, signed native Gemini state, call ID and executed result intact.
  Their durable usage sums match the completed provider requests exactly.
- A new reuse regression fails before the reset fix: the second run reports
  `(24, 12)` input/output tokens instead of its own `(13, 5)`. Usage now resets
  at the external `run()` boundary while remaining cumulative across internal
  continuation rounds. `merge_run_progress` already replaces cumulative metrics;
  inspection found no summing defect there, so it was left unchanged.
- Evidence: `h39-disk-usage-baseline-2.log` (three passed, reuse regression
  failed). The first attempt had two compile errors from this work: a stale
  import and a test initializer incorrectly assuming `Message: Default`.
  Both were corrected; that failed log is preserved separately.
- Expanded tests for text-driver repair success/failure/exhaustion, cancelled
  tool-result persistence, delivered-followup duplication and actual rendered
  status transcript recording are running. This source remains unpublished;
  full verification and interruption recovery are still outstanding.

- The expanded run passed seven regressions, including real cancellation,
  text-driver usage on all three outcomes, follow-up delivery and the rendered
  status recorder. The new interrupted-batch regression failed as expected:
  two recorded results left a third assistant call unanswered on replay.
  Evidence: `h39-expanded-transcript-2.log`; the first expanded attempt used
  the wrong private recorder module path and its compile-error log is retained.
- The recovery candidate groups recorded responses with their original call
  and adds an explicit `outcome_unknown` response only for missing IDs. It
  preserves native assistant bytes and never writes synthetic outcomes back
  to durable history. The status-reply helper now has one display owner, with
  recorder coverage replacing its obsolete canonical-message mirror.
- H40's two failing cutoff probes have moved intact to a separate disk-backed
  `h40` worktree (`fix/harness-headless-history`, base `14390eb`). Their baseline
  evidence remains preserved. H39 can now be verified and published as one
  coherent transcript fix; H40 remains open and will follow separately.

## 2026-11-16 — H39 recovery integration and broader checks

- All eight focused tests passed after adding request-only interrupted-batch
  repair (`h39-recovery.log`). A further disk-reopen request test verifies that
  historical unresolved calls are annotated, never executed automatically.
- The first broader orchestrator run passed 1,911 tests with one ignored and
  one new fixture failure. That fixture incorrectly assumed an incomplete
  provider stream could not retry; the existing contract explicitly retries
  incomplete attempts without executing their calls. Its script ran out and
  supplied a successful default response. The corrected fixture explicitly
  ends the retry with authentication failure and still requires zero executed
  calls, zero completed-turn usage, and no incomplete assistant persisted.
  The inaccurate retry comment in `AgentLoop` was also corrected.
- Cleanup now cancels its own token when its caller is dropped, as well as on
  deadline or completion. Deterministic tests cover the ten-second deadline,
  caller cancellation and propagation of an ambiguous write without retry.
- Scope review: supervised child processes construct `AgentLoop` without a
  session store or prior messages (`bin/agent_process.rs`); their independent
  histories still require an agent-scoped persistence/restore design. The
  parent supervisor's summary is not a substitute for those histories. This
  root-conversation milestone does not close all of H39 or claim specialist
  process restart fidelity. H39 remains open after this milestone until that
  separate boundary is handled and tested.

- The corrected broader suite passed **1,915 tests, zero failures, one
  intentionally ignored test** (`h39-orchestrator-lib-2.log`). This includes
  continuation usage, fresh-request unknown-result recovery and bounded cleanup.
- Root runtime failures now finish the separate rendered transcript with a
  typed error after draining pending status events. They do not add synthetic
  assistant answers to canonical history. An ordering regression covers this
  display boundary before the full battery.
- Another H39 follow-up to verify: runtime metrics/spend settlement currently
  receives the run cancellation token. Canonical completed-turn usage now
  survives cancellation, but that alone does not prove cancelled-run metrics
  and spend-table writes survive. Keep that separate settlement boundary open
  with the supervised/specialist work; do not claim whole-system accounting
  durability from the message-row tests.

- The first full battery stopped at the warning-denied Clippy gate: removing
  aggregate assistant summaries left `message_row_usage` unused in production.
  Removed that obsolete helper and its three helper-only aggregation tests;
  retained the real message-store usage round trip using per-turn values.
  The new runtime usage regressions cover the replacement behavior. The failed
  full-battery attempt is preserved in `h39-attempt1/`; no suppression was added.

- The second full-battery attempt reached all-target Clippy and stopped on two
  new test issues: a redundant complete-struct update and a captured-request
  mutex guard whose scope extended to a later await. Removed the redundant
  update and confined the guard and borrowed results to a lexical block before
  the database await. Evidence is preserved in `h39-attempt2/`; no warnings were
  ignored or suppressed. The process is terminal, not merely an expired
  observation handle, and the battery is restarted on the corrected source.

## 2026-11-16 — Review caught missing runtime outcomes before publication

- Review found a defect in the unpublished H39 repair: deleting summary rows
  outright also deleted runtime-only verification and termination details.
  Verification can run after the final provider reply, so retaining provider
  turns alone would let the next request miss a failed check or blocked reason.
  The old `publish_end_reason` comment explicitly described that now-removed
  persistence path. This is a gap introduced by this repair, not a baseline
  failure or a reason to weaken checks.
- Stopped the verified validation process tree during workspace compilation;
  Clippy, formatting and the external coverage fixture had passed, but no
  workspace result is claimed for that interrupted attempt. Preserved all
  artifacts and the stop reason in `h39-outcome-review-interrupted/`.
- Added regressions for a real post-provider verification error surviving disk
  reopen into a fresh request, and for a partial exit retaining its blocked
  reason. Running them against the current candidate before the correction.
  The fix must retain labeled runtime facts separately from original assistant
  turns, without inserting aggregate usage a second time.


- Both runtime-outcome regressions failed at the missing-evidence assertions
  (`h39-runtime-outcome-baseline.log`, zero passed/two failed). The correction
  adds labeled system observations with completion status, changed paths,
  compact verification/evidence references and stop details. Original provider
  replies stay intact, and runtime observations carry no usage. Hard errors
  and cancellation also record their reason through the bounded cleanup path.
- The first compile of that correction used the wrong public path for
  `ProviderError`; corrected it to `concerto_core::error::ProviderError` and
  retained the failed log. The broader suite is running on the corrected source.


- The corrected root-outcome implementation passes **1,915 orchestrator tests,
  zero failures, one intentionally ignored** (`h39-runtime-outcome-repair-2.log`).
  Both new regressions now pass alongside the earlier transcript/usage/cancel
  cases. ADR-87 and the changelog describe runtime observations as well as
  original turns; the work log keeps the remaining H39 boundaries open.
- Restarting the complete local battery on this final candidate. The outgoing
  PR head remains `14390eb`, with its twelve checks green; no H39 change is
  published until the new battery passes. H40's offline CLI fixture remains
  prepared and unexecuted in its separate worktree.


## 2026-11-16 — H39 checkpoint and OpenCode handoff

The user requested a checkpoint and handoff before publication. The full runner
has terminated; there is no remaining validation process to wait on.

- Workspace unit/integration/doc suites: **6,149 passed, zero failed, 17 ignored
  across 86 groups**. The explicit released-tool coverage fixture passed too.
- Formatting, diff check, warning-denied all-target Clippy, full workspace build,
  desktop-only and CLI-only builds, launcher/cache-report smokes, all four WASM
  guests, all nine release benchmark smoke targets, palette check and 13 Python
  tests passed. Local Cargo compilation used `-j1`, `RUSTFLAGS="-D warnings"`,
  `CARGO_INCREMENTAL=0`, disk-backed target and `/var/tmp` scratch.
- Cargo-deny passed its advisory, ban, license and source gates. It still emits
  **67 duplicate-version warnings** tracked under H28; they are not resolved or
  suppressed by this milestone.
- **Strict cargo-audit failed (exit 1).** It loaded 1,509 advisories and scanned
  1,079 dependencies, but the registry yanked-package check timed out. The strict
  wrapper correctly rejected cargo-audit's misleading zero exit status. This
  is incomplete verification, not a pass; do not bypass registry checking,
  weaken the gate or publish the candidate on this evidence.
- Evidence: main repository `target/harness-reliability/h39-final-*`; the exact
  audit diagnostic is also retained in `docs/verification/h39-audit-checkpoint.txt`.
  All **1,014 source hashes matched** after the runner finished, before these
  checkpoint documentation updates. No production/test source changed during
  the final battery.
- Root H39 remains unpublished and ADR-87 remains Proposed. The outgoing PR
  head is still `14390eb`, previously verified with all twelve remote checks.
  Rerun the unchanged strict audit first; investigate and fix any real finding.
  After every local gate is clean, publish through the existing topic PR and
  verify all twelve checks on its exact new SHA.
- H40 is separately checkpointed preparation: two reproduced cutoff probes,
  an unexecuted real-CLI loopback fixture, and an unwired coordinator parity
  control. It needs H39's public explicit-path store API before compilation.
  No H40 production routing repair has been made.
- H41 was found while reviewing fixture isolation: `settings_commands.rs`
  redirects only XDG directories but used `cfg(unix)`. The installed `dirs`
  6.0.0 macOS implementation resolves configuration/data to Library/Application
  Support, and Concerto delegates to it. The tests issue mutating commands.
  Restricted the prepared H40 fixture to Linux; no real macOS profile was used
  to reproduce the unsafe path. The correction is not yet verified/published.

## 2026-11-16 — H39 strict audit rerun passes; publication ready

- Reran only the incomplete strict gate on the unchanged candidate, keeping the
  earlier failing diagnostic. `scripts/check-cargo-audit.py` exited **0** with
  no `error:`/`warning:` diagnostics: 1,509 advisories loaded, 1,079
  dependencies scanned, registry yanked-package check completed. Log:
  `target/harness-reliability/h39-audit-resume-1.log`, committed copy at
  `docs/verification/h39-audit-resume-1.txt`. The gate was not bypassed
  (`--no-yanked`, `--no-fetch`, new exceptions and exit-code-only assertions
  were not used).
- Re-verified source integrity against `h39-final-source-sha256.json`:
  **1,013 of 1,014 hashes match**. The single difference is
  `docs/harness-reliability-work-log.md`, whose checkpoint section was added
  after the battery finished; `docs/verification/h39-audit-checkpoint.txt` was
  the other post-run addition. No production or test source changed, so the
  already-passing battery evidence is retained rather than repeated.
- All local gates are therefore clean on this candidate. ADR-87 moves to
  full-local-verification-complete pending exact-head CI. Publication goes
  through the existing topic PR #379 to `dev`; exact-head remote results must
  still be recorded here and in the ADR before it is marked Accepted.
- H39 remains open beyond the root milestone: specialist/process-scoped history
  and cancelled-run spend settlement are unresolved. H40/H41 remain
  checkpointed preparation only.
- Published the root milestone as `2dbf25a` on `fix/harness-streaming-integrity`
  (PR #379, base `dev`). **All 12 exact-head checks passed**: `43910428429`
  (format, clippy, tests, build, benchmarks, WASM, cargo-deny, cargo-audit,
  palette) and `43910428481` (Linux/macOS/Windows native shell). ADR-87 is
  Accepted for the root boundary. H39's specialist/process and cancelled-run
  spend work stays open, so this is not overall H39 completion.

## 2026-11-16 — H40 runtime repair and H41 verification

- Rebased the H40 checkpoint onto the published H39 head `72c414a` (published
  squash `2dbf25a` plus the ADR-87 acceptance doc commit) on
  `fix/harness-headless-history`. Wired the moved
  `coordinator/tests/coordinator_history_regressions.rs` into the coordinator
  test module; it passes as the typed-history parity control with and without
  an interactive inbox.
- Executed the prepared CLI fixture for the first time and repaired only its
  own harness: `run` must own its flags (`--multi-agent` after a `--project`
  startup pair was stripped before `run` saw it), and the loopback server must
  answer `stream: false` requests with a JSON completion body (the coordinator's
  weak-model transport is non-streamed). The failing runs are preserved:
  `h40-baseline-cli.log` (empty-stderr startup timeout),
  `h40-baseline-cli-2.log` (non-streamed body rejected),
  `h40-baseline-cli-3.log` (request captured, constraint lost).
- Request-level baseline is preserved in
  `h40-baseline-headless-history.log`: the provider request contained exactly a
  system message and one user message whose task text carried
  ` <conversation_history>`; the long-preamble constraint and the older
  obligation were both gone, and the earlier assistant turn was flattened into
  user prose.
- Repaired production routing in `run_multi_agent`: ordinary runs attach
  `req.conversation_history` as typed messages whenever no approved plan is
  bound, independent of `conversation_inbox`; headless runs no longer need a
  manufactured inbox. The submitted task description stays the caller's
  objective. Approved-plan runs still receive no conversation transcript
  (ADR-60 D7 verified-artifact/ledger contract) and the D7 tests pass unchanged.
- Deleted the clipped-prose `multi_agent_task_with_history` helper and the two
  helper-only tests it fed (including the `include!` probe file). Replacement
  coverage is request-level: the headless CLI fixture asserts both durable user
  constraints, exactly one assistant-role prior reply, and the absence of
  `<conversation_history>` inside the submitted task; the coordinator parity
  control asserts the same contract with and without an inbox.
- Targeted checks pass: `cargo test -p concerto-cli --test headless_history`
  (`h40-fix-headless-history.log`), the coordinator history control
  (`h40-orch-history-control.log`), `approved_plan_d7` 4/4
  (`h40-orch-d7.log`), `agency_topology` 9/9
  (`h40-orch-agency-topology.log`), `cargo fmt --all -- --check` clean
  (`h40-fmt.log`).
- H41 is verified on its supported platform: `cargo test -p concerto-cli
  --test settings_commands` passes 11/11 on Linux
  (`h40-h41-settings-commands.log`). The Linux-only gate is source-confirmed;
  no mutating command was run against a real macOS profile, and portable
  fixture coverage is not claimed.
- Starting the serialized full local CI battery on this candidate with new
  `h40-final-*` evidence names. No publication until every gate and the
  exact-head remote checks pass.

## 2026-11-16 — H40 review round, first battery, approved-plan routing control

- First complete local battery on `81fe15a`: **11 of 12 gates passed** in
  55 m 32 s (wasmtimer, fmt, diff, clippy, ignored coverage-live, workspace
  tests — 6,149 passed / 0 failed / 17 ignored, build, extra group including
  launcher smoke, desktop/cli feature builds, WASM plugins and benches,
  palette, Python script tests, deny). Only `audit` failed, solely because the
  crates.io yanked-package request timed out after the advisory DB load
  (1,509 advisories) and the scan start (1,079 dependencies). The failing log
  is preserved as `h40-final-full-audit.first-attempt.log`; the strict gate
  was not bypassed. A single resumption passed cleanly:
  `h40-audit-resume-1.log`.
- Review found one blocking coverage gap: the approved-plan exclusion had no
  routing-level control, so a future predicate edit could silently re-admit
  the transcript. Extracted the single decision into
  `conversation_history_for_run(approved_plan, history)` and added
  `conversation_history_is_injected_only_without_an_approved_plan` to the D7
  suite: history attaches with no plan and is withheld with a verified
  context. D7 is now 5/5 (`h40-orch-d7-control-2.log`); fmt clean
  (`h40-fmt-2.log`).
- Lower review items: the degraded/legacy plan arm (`approved_plan == None`)
  intentionally keeps pre-D7 history and is now documented at the predicate;
  the `<conversation_history>` marker constants are `#[cfg(test)]`-only, so no
  production emitter remains; the fixture's child is kill-on-drop, its server
  task is aborted after the child exits, each response closes the connection,
  and the 30 s run / 45 s test bounds held under the full workspace suite.
- Restarting the complete battery on the new candidate. The first battery's
  result is not inherited by the new SHA.

## 2026-11-16 — H40/H41 complete local verification

- Final full local battery on `8f2853e`: **all 12 gates passed** in 34 m 02 s
  — wasmtimer, fmt, diff, clippy, ignored coverage-live, workspace tests,
  build, extra group (launcher smoke, desktop/cli feature builds, WASM
  plugins, benches), palette, Python script tests, deny and the strict audit
  (1,509 advisories, 1,079 dependencies, registry yanked check completed).
  Evidence: `h40-final-full-*.log`, `h40-final-status.json` (base
  `8f2853ebe69cfb7d8a3786e327de5a765d4a293d`). The attempt-1 logs remain under
  `h40-attempt1/`; the audit failure there was the transient registry timeout
  described above, not a vulnerability.
- Source integrity recheck against `h40-final-source-sha256.json`:
  **1,019 of 1,019 hashes match**. The candidate tree was clean at the battery
  base; subsequent edits are this documentation record only.
- H40 and H41 are therefore complete for local verification. Publication goes
  through the existing topic PR #379 to `dev`; exact-head remote results must
  be recorded here before the milestone is called complete.
- H39 remains open beyond the root milestone: specialist/process-scoped history
  and cancelled-run spend settlement are unresolved. Passing tests do not
  establish overall harness completion.

## 2026-11-16 — H40/H41 published; exact-head CI certified

- Published the H40/H41 candidate as `91bf006` on
  `fix/harness-streaming-integrity` (PR #379, base `dev`), squashed from the
  rebased WIP checkpoint. The pre-squash checkpoint is preserved locally as
  `checkpoint/opencode-h40-rebased` (`4ea2018`).
- **All 12 exact-head checks passed**: [CI run
  43942883154](https://github.com/NefaroXX/Concerto/actions/runs/43942883154)
  (Formatting, Lints, Tests, Build, Benchmarks, WASM plugins, cargo-deny,
  cargo-audit, palette) and [native run
  43942883053](https://github.com/NefaroXX/Concerto/actions/runs/43942883053)
  (Ubuntu, Windows, macOS).
- H40 is complete: headless multi-agent runs receive typed history, the
  clipped-prose path is gone, and the ADR-60 D7 and routing boundaries are
  pinned by tests. H41 is complete on its supported platform (Linux), with
  the macOS hazard documented and portable coverage not claimed.
- This evidence commit records the certified SHA. Its own exact-head checks
  must also pass before the milestone is called closed.
- H39 remains open beyond the root milestone: specialist/process-scoped history
  and cancelled-run spend settlement are unresolved. Seven findings remain in
  total (H12, H14, H23, H28, H29, H34, H39). Passing checks do not establish
  overall harness superiority.

## 2026-11-16 — H29: declared MSRV aligned to 1.94

- Changed the workspace `rust-version` in `Cargo.toml` from 1.88 to 1.94 and
  updated the live README, CONTRIBUTING, AGENTS, security-threat-model and
  TODO MSRV claims. Historical ADRs, dated plans and existing CHANGELOG release
  entries were left unchanged.
- Evidence basis: `cargo metadata --offline --locked --format-version 1` over
  the resolved closure reports a maximum declared `rust_version` of **1.94.0**
  (sqlx/sqlx-core/sqlx-macros/sqlx-macros-core/sqlx-sqlite 0.9.0), followed by
  opentelemetry-langfuse 0.7.0 (1.93.1) and tree-sitter 0.27.1 (1.90). CI and
  `rust-toolchain.toml` remain pinned to 1.96.0.
- Verified on a real 1.94.0 toolchain: `cargo +1.94.0 check --workspace
  --all-targets -j1` passed with `RUSTFLAGS="-D warnings"`, no warnings or
  errors (17 m 21 s cold, log `h29-msrv-1.94-check.log`), and `cargo +1.94.0
  fmt --all -- --check` passed. The declared MSRV is therefore build-verified
  on the host target. CI remains on 1.96.0; the wasm32-wasip2 guest target is
  still built by CI on 1.96.0 and is not part of this claim.

## 2026-11-16 — H28: unused dependencies removed, duplicate families scoped

- Removed **6 redundant declarations** that repeated a dependency already
  declared in the same manifest (`eval` tempfile and time, `eval-runner` time,
  `mcp` serde_json and tokio, `orchestrator` base64). The retained declaration
  is identical, so the resolved graph and feature selection are unchanged.
- Removed **37 unused direct dependencies** after checking every `src`,
  `tests`, `benches`, `examples` and `build.rs` file for `use`, path forms,
  macro invocations, feature gates and optional-dependency references:
  `api-types` ulid (the `Ulid` type arrives through `concerto_core::ids`) and
  time; `cli` tokio-util (`CancellationToken` is re-exported by
  `concerto_core`); `config` semver; `desktop` ulid (imported by the app module
  from `concerto_core`) and walkdir; `eval` tokio-util, tracing and ulid;
  `eval-runner` dirs, tokio-util, thiserror and tracing; `lsp` thiserror,
  camino, url (URIs come from `lsp_types::Uri`) and the unused `tokio-test`
  dev-dependency; `mcp` serde and thiserror; `memory` fd-lock (the crate uses
  `std::sync::RwLock`; the lock-file helper lives in `config`); `observability`
  the unused `opentelemetry-stdout` dev-dependency; `plugin-sdk` serde and
  serde_json; `providers` tokio-util and thiserror; `sessions` tokio-util and
  futures; `tools` futures, thiserror and ulid; `test-plugin-wasm`,
  `test-provider-plugin-wasm` and `test-adapter-plugin-wasm` serde and
  serde_json; `test-dialect-plugin-wasm` serde only (its serde_json use is
  real and retained).
- Deliberately kept: `desktop` anyhow (used by `tests/ui_quality.rs`; its
  placement as a normal dependency was not changed), `eval-runner` dev
  sqlx/ulid, `lsp` futures (`futures::future::join_all`), `mcp` serde_json and
  tracing, `tools` tokio-util, `config` fd-lock, and every other dependency
  whose crate-level usage was confirmed. No dependency was removed merely
  because a text search missed it.
- Verification on this tree: `cargo check --workspace --all-targets -j1`
  passed in 2 m 15 s (exit 0) with `RUSTFLAGS="-D warnings"`, after a targeted
  check of every touched crate and WASM guest passed in 2 m 02 s. `cargo deny
  check` passed (exit 0, 4.0 s) with **67 duplicate families**, unchanged from
  the pre-cleanup count because none of the removed declarations owned a
  duplicate version (log `target/harness-reliability/h28-final-deny.log`).
  `cargo audit` exited 0 (11.6 s); it reported no vulnerabilities but its
  registry yanked check timed out on this run, the known H36 environment
  limitation (log `target/harness-reliability/h28-final-audit.log`).
  `cargo fmt --all -- --check` passed (exit 0).
- `Cargo.lock` changes: **2 packages removed** — `opentelemetry-stdout` 0.33.0
  (dev-only) and `tokio-test` 0.4.5 (dev-only). No package versions changed,
  no packages were added, and retained packages only lost the removed direct
  edges. `deny.toml`, `.cargo/audit.toml`, `rust-toolchain.toml` and CI were
  not modified.
- Classification of the remaining 67 duplicate families (all upstream-gated or
  platform-specific, and therefore no longer treated as avoidable inflation):
  - **Upstream semver/ecosystem majors:** thiserror 1.0/2.0 and
    thiserror-impl (sqlx 0.9 uses 2.x); reqwest 0.12/0.13 (opentelemetry-otlp
    and langfuse use 0.13); the figment/toml 0.8-era stack — toml
    0.8.23/1.1.6, serde_spanned 0.6/1.1, toml_datetime 0.6/1.1, toml_edit
    0.22/0.25, winnow 0.7/1.0; base64 0.13/0.21/0.22/0.23 (spm_precompiled via
    fastembed, tiktoken-rs, reqwest/utoipa, and newer consumers); the
    iced/winit stack — rustix 0.38/1.1, calloop 0.13/0.14,
    calloop-wayland-source 0.3/0.4, linux-raw-sys 0.4/0.12,
    smithay-client-toolkit 0.19/0.20; the sha2 ecosystem — sha2 0.10/0.11,
    digest 0.10/0.11, block-buffer 0.10/0.12, crypto-common 0.1/0.2,
    cpufeatures 0.2/0.3; syn 2/3 with darling 0.20/0.23 (and darling_core,
    darling_macro); plus other transitive major pairs: bitflags 1/2,
    fancy-regex 0.13/0.16 with bit-set/bit-vec, getrandom 0.2/0.3/0.4,
    hashbrown 0.14–0.17 with foldhash 0.1/0.2, nom 7/8, lru 0.16/0.18,
    quick-xml 0.38/0.39, rustc-hash 1/2, signal-hook 0.3/0.4, and the font
    stack (font-types, read-fonts, skrifa).
  - **Platform-only:** windows/windows-core/windows-implement/
    windows-interface/windows-result/windows-strings/windows-sys/
    windows-targets plus the eight `windows_*` architecture crates; Apple/macOS
    block2, objc2, objc2-app-kit, objc2-foundation, core-foundation,
    core-graphics-types, foreign-types, foreign-types-shared and
    security-framework; Android jni-sys; Redox redox_syscall; UEFI r-efi.
  - **Dev-only:** the rand_core 0.9/0.10 split, where 0.10 arrives only through
    the memory crate's dev-only rand 0.10; criterion and proptest resolve onto
    existing versions and add no family.

## 2026-11-17 — H34: incomplete subprocess capture cannot certify a pass

- Defect: `ProcessHandle::read_bounded` caps each stream at 10 MiB, drains and
  discards the remainder, and `spawn_and_collect` returned only text. On the
  weak `run`/`run_with_env`/`run_native` paths the truncation/read error was
  dropped, so a Cargo child that exited zero with a passing `test result:` line
  in the captured prefix and a failing summary beyond the cap was scored
  `passed = true` by `test_output::completed_result`.
- Fix: `ProcessOutput` carries `pub complete: bool`, set from both streams'
  capture errors on every `spawn_and_collect` return (status-collection failure
  included); `read_bounded`'s bounded-drain behavior is unchanged and
  `run_checked` still returns `ToolError::Io` on incomplete capture. The shell
  tool adds `complete` to its `ToolOutput`, and eval reads it fail-closed
  (missing means not certified). `completed_result` now refuses a pass when
  capture was incomplete and appends an explicit incomplete-evidence note;
  `EvalResult.incomplete` (`#[serde(default)]`) preserves the distinction in
  reports. The direct `wait_with_output` path is complete by construction;
  coverage consumes `run_checked`, which only succeeds with complete output.
- Before/after: on HEAD the verdict was exactly `exit_code == 0 && confirmed`;
  the new eval test's `complete = true` branch is that old logic for the same
  captured prefix and still asserts `passed`, while `complete = false` asserts
  `!passed && incomplete`. The process fixture emits a passing summary, >10 MiB
  filler, then `test result: FAILED.` and exits zero; HEAD returns the same
  truncated prefix and has no completeness signal, whereas
  `process::tests::weak_capture_marks_truncated_output_incomplete` now observes
  `complete == false`, the retained passing prefix, and the absent failing
  suffix. `process::tests::weak_capture_marks_small_complete_output` is the
  complete control; `process::tests::checked_capture_rejects_successful_child_with_incomplete_evidence`
  remains the `run_checked` hard-error control.
- Verification (logs under `target/harness-reliability/`):
  - `cargo test -p concerto-tools --lib process`: 28 passed, exit 0
    (`h34-process.log`).
  - `cargo test -p concerto-eval`: 107 unit + 3 integration passed, 1 ignored,
    exit 0 (`h34-eval.log`); includes
    `test_output::tests::incomplete_capture_cannot_pass_with_a_passing_prefix`.
  - `cargo check --workspace --all-targets -j1`: exit 0 (`h34-check.log`).
  - `cargo fmt --all -- --check`: exit 0.
  - `cargo clippy -p concerto-tools -p concerto-eval -p concerto-core
    --all-targets -j1 -- -D warnings`: exit 0 (`h34-clippy.log`).
  - Focused `concerto-core`, `concerto-orchestrator` and `concerto-tools
    --lib shell` regressions passed (`h34-core-test.log`,
    `h34-orchestrator-test.log`, `h34-shell-test.log`).

## 2026-11-17 — H23: MCP first-stage startup allowance

- The original workspace-run stall was never reproduced: after the failure, the
  focused probe passed unchanged in 0.07 s and its 11-test target in 0.40 s
  (2026-11-04). This change does not claim to have proven the original trigger.
- Mechanism supported by the source evidence: `McpManager::handshake` applied
  one aggregate `timeout_secs` around `spawn + initialize + tools/list`, while
  the client also bounded each request. On a loaded host, child startup and an
  earlier stage consumed that single aggregate budget, and the CLI probe's
  equal-sized outer timeout replaced whichever stage was still waiting with a
  generic "MCP probe timed out".
- `Command::spawn` returns after fork/exec, so bounding spawn alone does not
  cover interpreter bootstrap or the child's first response: both happen while
  `initialize` waits. The first protocol stage therefore gets an explicit
  startup allowance instead of being charged against a shared aggregate.
- Deadline structure: spawn is bounded by `SPAWN_STARTUP_GRACE_SECS` (10 s);
  `initialize` gets the configured stage timeout (3 s in the fixture) plus the
  same 10 s startup allowance (13 s); `tools/list` gets the configured stage
  timeout only (3 s); teardown gets `STOP_GRACE_PERIOD_SECS` (2 s). One extra
  second is a watchdog scheduling margin, so
  `concerto_mcp::handshake_budget(3)` = 10 + (3 + 10) + 3 + 2 + 1 = 29 s. The
  CLI probe's outer select uses that total.
- Attribution: a timed-out stage returns its `McpError::Timeout { method }` and
  the probe reports `MCP probe timed out during <method>` plus the server id
  (`<id>`). The outer watchdog only reports when no stage error arrives within
  the stated total budget, so it cannot mask a stage-specific timeout.
- Reaping: a failed `initialize` or `tools/list` stage calls the client's
  `stop()` before the handshake returns its error — stdin is closed, the
  process group is killed after the grace period, and the child is waited for.
  Ctrl-C and `kill_on_drop` teardown paths are unchanged.
- Regression: `startup_delay_within_grace_still_probes_successfully` uses a
  Python fixture that writes its PID and delays its `initialize` reply by 4 s
  (> the configured 3 s, < 3 s + 10 s grace). The probe now succeeds and lists
  the tool; measured 4.05 s including CLI startup. This is the case that failed
  before the change. `hung_mcp_initialize_times_out_by_stage_and_reaps_the_child`
  reads `initialize` and never replies; it asserts the stage-specific error, a
  generous bound of `handshake_budget(3) + 5 s` (34 s), a gone `/proc/<pid>`,
  and an unchanged config file. Measured 15.03 s. The existing
  `explicit_mcp_probe_connects_and_stops_without_persisting_enable_switches`
  test remains green.
- Verification (logs under `target/harness-reliability/`): `cargo test -p
  concerto-cli --test settings_commands` 13 passed (startup 4.05 s, hung
  15.03 s); `cargo test -p concerto-mcp` 32 lib + 22 client + 9 manager tests
  passed; `cargo check --workspace --all-targets -j1` passed; `cargo clippy -p
  concerto-mcp -p concerto-cli --all-targets -j1 -- -D warnings` passed;
  `cargo fmt --all -- --check` passed.

## 2026-11-17 — H14: refuse absent checkpoint tooling specifically; retry the audit-pool open

- **Deterministic mechanism:** `build_standalone_harness_with_memory` builds its
  pool through `build_audit_sink` → `create_audit_pool`. Any failure opening
  `sessions.db` is deliberately fail-soft: `build_audit_sink` returns
  `(NoopAuditLog, None)`. With no `gate_pool`, the checkpoint store is `None`
  and `register_harness_tools` skips `checkpoint_create`/`checkpoint_inspect`.
  `HarnessService::invoke` then executed the missing name and surfaced the
  executor's generic `ToolError::ExecutionFailed { message: "tool not found:
  checkpoint_inspect" }`.
- **Misleading symptom:** the CLI printed
  `harness operation failed: tool not found: checkpoint_inspect`, which reads
  as a dispatch bug rather than a startup degradation. That was the observed
  H02-era intermittent failure.
- **Not reproduced:** the original trigger for the failed database open under
  load was never captured or reproduced. This change makes the degraded state
  deterministic and attributable; it does not claim to have proven the open
  failure's root cause.
- **New refusal:** `checkpoint_create` and `checkpoint_inspect` now dispatch
  through a guard that returns `HarnessServiceError::CheckpointUnavailable`
  before invoking when `CheckpointAccess` is absent **and** the corresponding
  tool is not registered (checked by name in
  `ToolExecutor::tool_definitions`). A registered checkpoint tool still
  dispatches without wired access, so the mock/registry path and
  `invoke_dispatches_each_operation_name` are unchanged. The variant's message
  now covers create/inspect/restore and names the checkpoint store/sessions
  database instead of claiming only restore is unavailable.
- **Bounded retry:** `build_audit_sink` opens the pool through
  `create_audit_pool_with_retry`: three attempts with 25 ms then 50 ms backoff,
  logging every failed attempt with its attempt number and error, then
  returning the final error so the existing fail-soft `(NoopAuditLog, None)`
  contract is preserved. Non-checkpoint operations keep running on a degraded
  pool.
- **Visible cause:** when `build_standalone_harness_with_memory` finishes
  without checkpoint parts, it logs a `tracing::warn!` naming the project root
  and stating that the sessions database could not be opened, so the cause is
  visible in logs rather than inferred from the tool-not-found symptom.
- **Regression coverage:**
  `harness_service::tests::missing_checkpoint_tooling_is_a_specific_refusal`
  asserts the error variant for both `checkpoint_inspect` and
  `checkpoint_create` through `invoke`, and that the text names the checkpoint
  store/sessions database and never `tool not found`.
  `harness_service::tests::registered_checkpoint_tool_dispatches_without_checkpoint_access`
  pins the preserved registry path. `invoke_dispatches_each_operation_name`
  still passes.
- **Verification (logs under `target/harness-reliability/`, `h14-` prefix):**
  - `cargo test -p concerto-orchestrator --lib harness_service`: 8 passed,
    0 failed.
  - `cargo test -p concerto-cli --lib dispatch::harness`: 10 passed, 0 failed
    (including `cli_checkpoint_create_then_inspect_share_the_service_payloads`).
  - `cargo test -p concerto-cli --test settings_commands`: 13 passed, 0 failed.
  - `cargo test -p concerto-orchestrator --lib`: **1927 passed, 0 failed,
    1 ignored**.
  - `cargo check --workspace --all-targets -j1`: exit 0.
  - `cargo clippy -p concerto-orchestrator -p concerto-cli --all-targets -j1
    -- -D warnings`: exit 0.
  - `cargo fmt --all -- --check`: exit 0.

## 2026-11-17 — H12: bound durable event subscriber queues

Branch: `fix/harness-headless-history` (HEAD `34a09ee` before this change).

- **Failure:** `EventBus::subscribe_durable` wrapped an unbounded
  `mpsc::unbounded_channel`. The bus observed backlog only at 4096 (warn) and
  65536 (lag) and never bounded storage, so a stalled durable consumer — the
  session event recorder (audit), `--events-json` writer, or the orchestrator
  event/transcript recorders — could grow memory without limit for the life of
  a long session. (Spend, routing, indexer and provider-telemetry
  `subscribe_durable` calls are test-only on this HEAD.)
- **Change:** replaced the per-subscriber unbounded mpsc with a bounded
  `Mutex<VecDeque<Arc<Event>>>` queue shared through an `Arc` between the
  publisher-side `DurableSender` and `DurableEventReceiver`, plus `Notify`,
  `closed: AtomicBool`, `pending: AtomicUsize` and `dropped: AtomicU64`.
  `DURABLE_QUEUE_CAPACITY = 8192` (above the 4096 warn threshold). `send` locks
  briefly, and when full pops the oldest event before pushing the new one
  (`dropped += 1`, `lagging = true`) and notifies one waiter. Publishes never
  await the consumer, and tracing output happens after the queue lock is
  released. `recv` registers the `Notify` waiter with `enable()` before
  checking the queue/closed state, so wakeups are not lost; `try_recv` maps
  empty/closed to the existing `mpsc::error::TryRecvError` contract. Receiver
  `Drop` closes and wakes the queue, and the last `EventBus` handle closes all
  queues (a keepalive clone does not). The last-handle decision uses an
  explicit `Arc<AtomicUsize>` handle counter incremented by a manual `Clone`
  and decremented in `Drop`, not `Arc::strong_count` on an internal field, so
  the bus identity (`id`/`Hash`/`Eq`) and keepalive semantics are preserved.
  Pruning and the 32-subscriber cap are unchanged.
- **Contract:** durable delivery is lossless only while a consumer keeps up.
  On overflow the oldest events are discarded, the retained suffix stays in
  publish order, and loss is counted and observable through
  `DurableHealth::dropped_events` (bus-wide) and
  `DurableEventReceiver::dropped_events()` (per subscriber, cumulative). The
  receiver also exposes `capacity()`. Consumers must compare the receiver count
  across receive iterations; an increase is a gap. The unreachable
  `DURABLE_PENDING_LAG = 65536` threshold was removed; `lagging` now latches on
  the first drop and clears when the backlog drains, while the cumulative
  drop count remains.
- **Observability:** `DurableHealth` gained additive `dropped_events: u64`
  (summed across subscribers) alongside `subscriber_count`, `max_pending` and
  `lagging_subscribers`. Overflow logs at the first drop and at each
  power-of-two drop count with the cumulative count and capacity; the existing
  backlog warning remains rate-limited and resets when the backlog drains.
- **Consumer gap surfacing:** `EventRecording` polls the receiver after every
  `recv`/`try_recv` drain step, plus one final observation after the
  cancellation drain and before the receiver drops (the residual
  publisher-vs-close race is documented in place), accumulates the observed
  total, exposes
  `pub fn dropped_events(&self) -> u64`, logs one rate-limited `tracing::error!`
  per observed gap naming `session_id`, `dropped`, `gap`, `total` and
  `capacity`, and makes `finish(self)` return `SessionError::Storage` naming the
  session and drop count so run completion fails closed. `Drop` still only
  cancels. The two orchestrator recorder loops (session events and typed
  transcript) poll the same accessor and log rate-limited errors naming the
  consumer (`session-event-recorder`, `transcript-recorder`), the session and
  the count; their `JoinHandle<()>` loops have no error return path, so they
  remain log-only. The CLI `EventsWriter` writes one
  `{"event":"events_dropped","dropped":<cumulative>,"capacity":<cap>}` NDJSON
  record (with the next monotonic `seq`) before the next event or the terminal
  `run_finished` line; its failure policy is unchanged. `sessions::spend`,
  `providers::routing`, `orchestrator::provider_telemetry` and
  `memory::indexer` are producer-only on this HEAD: their `subscribe_durable`
  calls are test-only, so there is no production receiver to poll. That
  boundary is explicit rather than silently treated as a covered consumer.
- **Audit outcome:** `EventRecording::finish` fails closed for callers that use
  it (the cache/replay and desktop smoke paths); the orchestrator's
  `start_event_recorder` loop — the session-event recorder used by
  `run_shared_agent`, `concerto run` and the desktop runtime — and
  `start_transcript_recorder` both return `JoinHandle<()>` with no error path,
  so their gaps are logged only. Provider-call telemetry persisted through
  those recorders is therefore also log-only, and `--events-json` remains a
  progress trace whose gap is explicit in the file rather than an audit
  authority. No control flow was changed at those boundaries.
- **Tests (`crates/core/src/event.rs`):**
  `durable_overflow_drops_oldest_and_reports_loss` (cap 4, 10 published →
  6 dropped, retained 6–9 in order, `max_pending == 4`, lag=1, drain clears
  pending/lag but keeps the loss count),
  `stalled_durable_receiver_does_not_block_publisher` (cap 1, 100 published →
  99 dropped, prompt return), `dropped_durable_receiver_is_pruned_from_health`
  (drop → publish prunes, health returns to zero),
  `dropping_bus_closes_durable_receiver` (drain then `None`),
  `parked_durable_receiver_is_woken_without_loss` (spawned receiver parks on
  `recv().await` after a handshake, two events published while parked arrive
  in order as `Some`, `dropped_events == 0`, pending back to 0),
  `durable_queues_close_only_when_last_bus_handle_drops` (three handles
  dropped sequentially: queue stays open/`Empty` while a clone survives and
  delivers through it, then becomes `Disconnected` on the last drop),
  `durable_delivery_is_lossless_within_capacity` and
  `durable_receiver_does_not_drop_burst_events` (1000 events under the default
  bound), `durable_receiver_exposes_capacity_and_cumulative_drops` (cap 4, 10
  published → accessor reports 6 and survives draining), plus the existing
  pending, prune, ordering and broadcast-interaction tests.
- **Tests (`crates/sessions/src/recording.rs`):**
  `normal_short_run_reports_no_drops_and_finishes_cleanly` (3 events,
  accessor 0, clean `finish`, all 3 recorded),
  `dropped_events_accessor_is_cumulative`,
  `gap_observer_accumulates_each_new_gap_once`, and
  `finish_fails_closed_when_drops_were_reported` (`SessionError::Storage` names
  the session, count and "incomplete"). The core test-only capacity
  constructor is not reachable outside core tests, so sessions cannot force
  real overflow through the bus; detection/accumulation is tested directly and
  the finish gate is tested with a synthetic cumulative counter.
- **Tests (`crates/cli/src/dispatch/run.rs`):**
  `events_json_reports_durable_queue_drops_before_terminal_line` forces real
  overflow at the default 8192 bound (publish `capacity + 1`, drain the
  retained events, then run the writer), asserts exactly one `events_dropped`
  record with `dropped == 1` / `capacity == 8192`, strictly monotonic `seq`, the
  next event still present, and `run_finished` last.
- **Verification (h12c follow-up logs under `target/harness-reliability/`,
  `h12c-` prefix; one Cargo job at a time with `-j1`, warnings denied,
  repository `target/`):**
  - `cargo test -p concerto-core --lib event`: 36 passed, 0 failed (includes
    `parked_durable_receiver_is_woken_without_loss` and
    `durable_queues_close_only_when_last_bus_handle_drops`).
  - `cargo test -p concerto-sessions`: 212 passed, 0 failed (+ doc-tests 0).
  - `cargo test -p concerto-cli --lib dispatch::run`: 39 passed, 0 failed.
  - `cargo check --workspace --all-targets -j1`: exit 0.
  - `cargo clippy -p concerto-core -p concerto-sessions -p concerto-cli
    --all-targets -j1 -- -D warnings`: exit 0.
  - `cargo fmt --all -- --check`: exit 0.
  - `git diff --check`: exit 0.
  - The earlier `h12b` pass also ran `cargo test -p concerto-orchestrator
    --lib provider_telemetry`: 1 passed, 0 failed (orchestrator code is
    unchanged in this follow-up).

## 2026-11-17 — H39a: cancelled/errored-run settlement is exact-once

- **Defect.** `runtime_runner` persisted terminal metrics/spend with the run's
  `req.cancel_token.clone()` on all four terminal sites (single-agent Ok/Err,
  multi-agent Ok/Err). `SqliteSessionStore::record_metrics` starts with
  `check_cancel(&cancel)`, so a cancelled run token made every write fail and
  the tokens/cost consumed before cancellation never reached
  `provider_metrics`, `spend_records` or the session aggregates. Settlement
  was also not explicitly exactly-once per run.
- **Mechanism.** `persist_provider_metrics` and `persist_spend_records` no
  longer accept a `CancellationToken`; each owns a fresh
  `CancellationToken::new()`, so a caller cannot pass the run token and the
  writes outlive cancellation. They stay best-effort: store failures are
  logged and swallowed. A private `RunSettlement { done: AtomicBool }` is
  created once in `run_shared_agent`, threaded as `&RunSettlement` into
  `execute_agent_loop` and `run_multi_agent`, and claimed with
  `!done.swap(true, SeqCst)` by
  `settle_run_accounting(store, session_id, task_id, metrics, settlement)`,
  which only the winner uses to call both persist helpers. The latch is
  claimed **before** the writes, so a partial write failure is logged and not
  retried — duplicate telemetry is worse than a missing row.
- **Metric sources kept verbatim.** Single-agent uses
  `agent.provider_metrics()` (one aggregated settled entry; non-destructive).
  Multi-agent uses `coordinator.settled_metrics()`, which is non-destructive
  (`&[ProviderMetrics]`) and either the exact copy of the success output's
  `provider_metrics` or the pre-failure per-dispatch accumulation. Its
  semantics were not changed.
- **Tests (`crates/orchestrator/src/runtime_runner/tests/spend_dispatch.rs`).**
  `cancelled_run_token_still_settles_metrics_and_spend` (real in-memory
  `SqliteSessionStore`, two providers, a run token already cancelled at
  settlement. The test exercises the defect mechanism directly: a
  `record_metrics` call with that token returns the cancellation error before
  and after settlement, proving the guard is still live; settlement's own
  fresh-token writes then land as two spend rows and session totals 200 in /
  100 out / 0.03 cost),
  `settle_run_accounting_is_exactly_once_per_latch` (two calls with one latch:
  one spend row and undoubled totals), and the adapted
  `persist_spend_records_writes_one_record_per_metrics_entry`.
- **Verification (serial `-j1`, `TMPDIR=/var/tmp`, repository `target/`,
  `RUSTFLAGS="-D warnings"`, `CARGO_INCREMENTAL=0`; logs under
  `target/harness-reliability/h39a-*`):**
  - `cargo test -p concerto-orchestrator --lib runtime_runner_impl::tests`:
    69 passed, 0 failed (includes the three spend/settlement tests).
  - `cargo test -p concerto-sessions`: 212 passed, 0 failed (+ 0 doc-tests).
  - `cargo check --workspace --all-targets -j1`: exit 0.
  - `cargo clippy -p concerto-orchestrator -p concerto-sessions --all-targets
    -j1 -- -D warnings`: exit 0.
  - `cargo fmt --all -- --check`: exit 0.
- **Residual boundary (H39b, explicitly not fixed here).** Supervised
  agent-process child history and parent spend reconciliation, and
  specialist-scoped history, remain open. H39 is not fully closed; only
  cancelled/errored-run root accounting settlement is.


## 2026-11-17 — H39b foundation: agent-scoped message store + spend attribution

- **Scope.** Step 1 of 3. Adds the persistence substrate only: an
  agent-scoped message table, fail-closed store API, and optional per-agent
  spend attribution. In-process specialist plumbing, supervised child history
  files and IPC changes are explicitly **not** part of this step.
- **Schema.**
  - `crates/sessions/migrations/043_agent_scoped_messages.sql` creates
    `agent_messages(id TEXT PK, session_id TEXT NOT NULL REFERENCES
    sessions(id) ON DELETE CASCADE, agent_id TEXT NOT NULL,
    agent_sequence_num INTEGER NOT NULL, role TEXT NOT NULL, content TEXT NOT
    NULL, tool_calls TEXT, tool_results TEXT, reasoning_content TEXT,
    tokens_in INTEGER NOT NULL DEFAULT 0, tokens_out INTEGER NOT NULL DEFAULT
    0, gemini_replay TEXT)` plus
    `idx_agent_messages_stream(session_id, agent_id, agent_sequence_num)`.
    Column shapes mirror `messages` (001 + 042) so `Message` round-trips
    without loss.
  - `crates/sessions/migrations/044_spend_agent_id.sql` adds nullable
    `spend_records.agent_id` and `idx_spend_session_agent(session_id,
    agent_id)`. Additive: pre-H39b rows and JSON read back as `None`.
  - Migration README's next-free number is now 045; no registry list exists
    (`sqlx::migrate!` enumerates files).
- **Store API (additive, non-breaking).**
  `SessionStore::append_agent_messages(session_id, agent_id, &[Message],
  cancel)` and `load_agent_messages(session_id, agent_id, cancel)` have trait
  defaults that return `SessionError::Storage("agent-scoped messages are
  unavailable in this store")` — fail closed, never a silent success. Both are
  implemented for `SqliteSessionStore`. Append is transactional and assigns
  `agent_sequence_num = COALESCE(MAX(...), 0) + 1` scoped per `(session_id,
  agent_id)`; load orders by that sequence. Root and agent loaders share one
  `message_from_row` decoder, preserving role, content, tool calls/results,
  reasoning, per-turn usage (0 ⇒ `None`, per ADR-48 §4) and Gemini replay.
- **Isolation proof.** `agent_messages` is a separate table with its own
  sequence; `load_messages` still selects only `messages`, and
  `load_agent_messages` filters `(session_id, agent_id)`. The interleaved
  root/alpha/beta test asserts each loader observes only its own ordered
  stream. `delete_session` never names `agent_messages`; its rows disappear
  through the FK cascade, which the cascade test proves by direct SQL.
- **Spend attribution.** `SpendRecord` gains `#[serde(default)] agent_id:
  Option<String>`; `record_spend`/`list_spend_records` persist and decode it.
  Every workspace construction site was updated; the orchestrator's terminal
  settlement passes `None` for now.
- **H39a follow-ups folded in.** `cancelled_run_token_still_settles_metrics_and_spend`
  now calls `record_metrics` with the pre-cancelled run token before and after
  settlement and asserts both calls fail at the cancellation guard — the defect
  mechanism is exercised rather than only described. ADR-41 has a dated
  amendment: terminal failure/cancellation settlement is best-effort and
  independent of the run cancellation token.
- **Adoption plan (steps 2–3).** Step 2 routes in-process specialist history
  through `append_agent_messages`/`load_agent_messages` with a stable agent id
  and passes that id into spend records. Step 3 does the same for supervised
  agent-process child history files (IPC/transport explicitly deferred until
  then) and reconciles parent/child spend using the same `agent_id`.
- **Verification (serial `-j1`, `TMPDIR=/var/tmp`, repository `target/`,
  `RUSTFLAGS="-D warnings"`, `CARGO_INCREMENTAL=0`; logs under
  `target/harness-reliability/h39b1-*`):**
  - `cargo test -p concerto-sessions`: **220 passed, 0 failed** (+ 0
    doc-tests), including all eight new H39b tests and the updated spend
    round-trip.
  - `cargo test -p concerto-orchestrator --lib
    runtime_runner_impl::tests::spend_dispatch`: **6 passed, 0 failed**.
  - `cargo check --workspace --all-targets -j1`: exit 0.
  - `cargo clippy -p concerto-sessions -p concerto-orchestrator
    -p concerto-api-server --all-targets -j1 -- -D warnings`: exit 0.
  - `cargo fmt --all -- --check`: exit 0; `git diff --check`: clean.
- **Status.** H39 remains open until steps 2–3 land; this entry closes only the
  H39b persistence foundation.

## 2026-11-17 — H39b step 2: in-process specialist history persist/restore

- **What is persisted.** `AgentRunner` now writes the completed turns a
  specialist produced during one dispatch to that role's agent-scoped stream
  (`agent_messages`, keyed by `(session_id, agent_id)`). `agent_id` is the
  dispatched role string (`format!("{role}")`), the same identity the rest of
  the runner already uses for lifecycle events. The `AgentHistory` delta lives
  in `AgentContext`; `AgentRunResult` is unchanged.
- **When.** Before `agent.run`, the runner loads
  `load_agent_messages(session_id, role)` and installs the result as the
  prompt seed. After `agent.run` returns — `Ok` or `Err`, including
  cancellation — it appends only `AgentHistory::produced()`, never the seed.
  A trailing assistant tool call without its matching tool result (the
  contract submission, or a cancellation between request and result) is
  trimmed before the append: OpenAI-compatible and Anthropic APIs reject that
  shape on the next request. The append uses a fresh `CancellationToken` and
  a 10 s timeout, so a
  cancelled run still keeps turns completed before cancellation.
- **What is recorded by the agent loops.** Freeform and structured submission
  seed `messages` with the restored turns (current task prompt stays last),
  start their recorded index *after* the seed, and call `record_from` after
  the initial prompt, at the top of every loop iteration, and once after the
  loop. That records completed assistant/tool turns and never records an
  attempt whose provider call failed before its messages were pushed.
- **Failure policy.** History is strictly best-effort. A load error logs a
  warning and starts the dispatch with an empty seed; an append error or
  timeout logs a warning. Neither is returned, neither affects settlement, and
  the run result is unchanged. No store is required: `AgentRunner` defaults to
  `None` and only the multi-agent runtime injects the session store. The
  single-agent `AgentLoop` keeps its existing history path.
- **ADR-87 compatibility.** Only the agent-scoped stream is read or written.
  Root `messages` is untouched in both directions; the tests assert
  `load_messages` stays empty after a specialist run.
- **Known limits (H39 remains open).** Streams accumulate across dispatches
  (no compaction or truncation yet); supervised child history files are still
  step 3, and spend attribution (`SpendRecord::agent_id`) is still `None` at
  the orchestrator settlement boundary.
- **Verification (serial `-j1`, `TMPDIR=/var/tmp`, repository `target/`,
  `RUSTFLAGS="-D warnings"`, `CARGO_INCREMENTAL=0`; logs under
  `target/harness-reliability/h39b2-*`):**
  - `cargo test -p concerto-core`: **539 passed, 0 failed** (+ 4 doc-tests),
    including five `AgentHistory` slicing/seed unit tests.
  - `cargo test -p concerto-orchestrator --lib agent_runner`: **25 passed,
    0 failed**, including agent-stream/root isolation, seed restore without
    duplicates, cancelled-run persistence, trailing-tool-call trimming, and
    append-failure fail-soft.
  - `cargo test -p concerto-orchestrator --lib agents::generic`: **85 passed,
    0 failed**, including freeform prompt-after-seed ordering, submission
    validation-turn persistence, and mid-run cancellation recording only
    completed turns.
  - `cargo check --workspace --all-targets -j1`: exit 0.
  - `cargo clippy -p concerto-core -p concerto-orchestrator --all-targets -j1
    -- -D warnings`: exit 0.
  - `cargo fmt --all -- --check`: exit 0.
- **Residual test gap.** The fail-closed *default* store stub was not built
  because `SessionStore` has ~40 required methods; append failure is exercised
  through a real SQLite foreign-key failure instead, and load failure is
  fail-soft by construction (warning + empty seed).

## 2026-11-17 — H39b step 3: supervised child history and spend attribution

- **Shared file contract.** New `concerto_orchestrator::supervised_history`
  owns the parent/child boundary: a per-agent typed JSON history array
  (`CONCERTO_AGENT_HISTORY_PATH`) and a JSON Lines metrics sidecar
  (`CONCERTO_AGENT_METRICS_PATH`). Agent ids are sanitized to
  ASCII alphanumerics, `_` and `-` for file names, so a hostile id cannot
  escape the parent-created directory. History reads stop at 32 MiB and the
  metrics sidecar at 4 MiB. Writes are atomic sibling-temp + rename and mode
  `0600` on Unix; the per-run directory is mode `0700`.
- **Restore and append.** The parent loads
  `(session_id, agent_id)` history from the session store, trims a trailing
  unanswered tool call, writes the seed once, and stamps both paths on every
  child command (`build_supervised_commands`). The child restores the
  accumulated file before `AgentLoop::run`, appends only completed provider
  turns through a poison-tolerant sink every 500 ms, and does a final flush
  after the loop. `append_turns` reads the accumulated file and appends the new
  delta without trimming, because the assistant turn carrying a tool call is
  persisted before its result exists; a periodic trim there would drop the
  call and orphan the later result in the middle of history. At startup the
  child trims a crash-left unanswered tail in memory and rewrites the file
  before any append only when the file has grown past the parent-stamped seed
  length (see the review entry below), and the parent trims its harvested
  delta. `AgentRunner`'s in-process trim now delegates to the same helper. A
  rewrite that would exceed the 32 MiB cap is refused without touching the
  readable existing file.
- **Harvest before cancellation.** After `run_until` (including budget
  teardown) and before the parent's cancellation early return, the parent
  reads the child files and appends only `messages[initial_seed_len..]` with a
  fresh token and a 10 s timeout. Metrics are read independently of history
  failures. Each non-empty provider entry becomes one `provider_metrics` row
  and one `SpendRecord` with `agent_id = Some(child id)` and the run's root
  `task_id`; failures log and continue. Root `AgentOutput.provider_metrics`
  stays empty, so root settlement cannot account the child twice.
- **IPC.** No protocol version bump and no new IPC methods. The terminal
  whiteboard payload gains an additive compact `provider_metrics` array
  (`agent_id`, provider/model, tokens, cost, latency) for inspection; the
  authoritative rows come from the parent-owned sidecar.
- **Failure policy.** History/metrics are best-effort. A seed load/write
  failure disables that child's history for the run; a child restore/append
  failure logs and continues; parent append/metrics/spend failures log and
  never change the run outcome. A rewrite that would exceed the history cap is
  refused without touching the readable existing file. The per-run directory
  is removed best-effort after harvest.
- **Verification (repository `target/`; focused runtime tests at
  `--test-threads=1`; logs under `target/harness-reliability/h39b3-*`):**
  - `cargo test -p concerto-orchestrator --lib`: **1944 passed, 0 failed,
    1 ignored**, including the new shared-module, AgentLoop sink, parent
    harvest, metrics-independent-of-history and oversized-rewrite rejection
    tests.
  - `cargo test -p concerto-orchestrator --lib agent_runner`: **25 passed,
    0 failed**.
  - `cargo test -p concerto-orchestrator --lib
    runtime_runner_impl::tests::spend_dispatch`: **6 passed, 0 failed**.
  - `cargo test -p concerto-orchestrator --test supervisor_agent_process`:
    **5 passed, 0 failed**, including a real child that restores a seed with a
    crash-left unanswered tool-call tail, rewrites the trimmed file, appends
    its completed turns, emits metrics, and leaves one metric row.
  - `cargo check -p concerto-orchestrator --all-targets`: exit 0.
  - `cargo check --workspace --all-targets`: exit 0 (downstream crates and
    the wasm plugin fixtures still compile).
  - `cargo clippy -p concerto-orchestrator --all-targets -- -D warnings`:
    exit 0.
  - `cargo fmt --all -- --check`: exit 0; `git diff --check`: clean.
- **Status.** H39 remains open until review.

## 2026-11-17 — H39b review/security fixes

- **Metrics file permissions.** `append_metrics` now forces mode `0600` after
  opening the sidecar, not only at creation. `OpenOptions::mode` applies to a
  newly created file, so a pre-existing metrics file (for example one copied
  into the run directory) kept its wider mode when appended to. On non-Unix
  the chmod is a no-op. Covered by a Unix test that pre-creates the file at
  `0644` and asserts `0600` after append.
- **Seed-length harvest boundary (data-loss fix).** The parent already trims
  the seed before writing it, and now stamps the exact trimmed message count
  as `CONCERTO_AGENT_HISTORY_SEED_LEN` on every child command. At startup the
  child always trims the accumulated tail for `with_initial_messages`, but
  rewrites the file only when it grew past that seed length; a file at or
  below the seed is left byte-identical. Previously any trimmed tail was
  rewritten, so an externally truncated or seed-length file could shrink
  below the parent's `initial_seed_len`, shifting the harvest slice and
  dropping the first child turn. The parent's short-file path remains a loud
  `warn!` with agent id, path, expected and actual counts rather than a silent
  skip. The new regression
  (`startup_never_shrinks_a_seed_length_file_and_harvest_keeps_every_child_turn`)
  constructs a seed ending in an unanswered assistant tool call, runs the
  child startup/appends/harvest sequence, and proves every child turn is
  persisted with no seed turn and no offset loss.
- **Cleanup retry.** Post-harvest `remove_dir_all` retries once on failure and
  warns with the leaked directory path if both attempts fail, so a transient
  filesystem error does not silently leave child history behind.
- **Atomic-write hardening.** Temporary names now include a fresh ULID in
  addition to the PID and sequence (still `create_new(true)`), so concurrent
  writers and restarts cannot collide. The temporary file is `sync_all`ed
  before the rename; a sync failure fails the write and leaves the previous
  history intact rather than publishing a file whose contents may be lost on
  a crash.
- **Metrics cap keeps whole lines.** When a batch would exceed the 4 MiB
  sidecar cap, `append_metrics` now appends the contiguous prefix of whole
  lines that fits and logs how many were dropped. Lines are never split, and
  only a batch with no fitting line is dropped entirely. A focused test fills
  the file to exactly one line's remaining budget and asserts the first line
  is appended whole while the second is dropped.
- **Trust boundary documented.** `supervised_history` now states explicitly
  that child-written turns are trusted semantically as that child's own turns
  (ADR-60 makes the child the attribution boundary); the parent enforces only
  structural tail trimming and size caps. A child that wrote a structurally
  valid forged turn would be trusted like one it produced itself.
- **Known limits (H39 remains open).** Agent-scoped and supervised history
  still accumulate without compaction; cancellation between a child's last
  unflushed turns and the parent harvest loses those turns; metrics remain
  best-effort telemetry (a line larger than the remaining budget is dropped
  whole); and the file contract still assumes the parent's seed and the child
  share one local filesystem with atomic rename semantics. This entry
  addresses the review/security findings only. H39 is not closed.
- **Verification (serial `--test-threads=1`, `TMPDIR=/var/tmp`, repository
  `target/`, `RUSTFLAGS="-D warnings"`, `CARGO_INCREMENTAL=0`; logs under
  `target/harness-reliability/h39b4-*`):**
  - `cargo test -p concerto-orchestrator --lib supervised_history`:
    **17 passed, 0 failed** (includes the new metrics-cap, permissions and
    seed-boundary regression tests).
  - `cargo test -p concerto-orchestrator --lib
    runtime_runner_impl::tests::supervised_history`: **5 passed, 0 failed**.
  - `cargo test -p concerto-orchestrator --test supervisor_agent_process`:
    **5 passed, 0 failed**, including a real child stamped with seed length 2
    that trims and rewrites its crash-left tail before appending.
  - `cargo check --workspace --all-targets -j1`: exit 0.
  - `cargo clippy -p concerto-orchestrator --all-targets -- -D warnings`:
    exit 0.
  - `cargo fmt --all -- --check`: exit 0; `git diff --check`: clean.
- **Status.** H39 remains open pending further end-to-end review; this entry
  claims only the H39b review fixes above.

## 2026-11-18 — H39b review follow-ups: in-process attribution and bounded history

- **In-process spend attribution.** `ProviderMetrics` gains
  `#[serde(default)] agent_id: Option<String>` (the specialist/child that
  consumed the tokens; `None` = root coordinator or single-agent run).
  `metrics_from_result` stamps `Some(result.role)` for each specialist result,
  while coordinator planning and every non-coordinator producer leave `None`.
  `persist_spend_records` now copies `metric.agent_id` into the
  `SpendRecord`, so the root settlement writes attributed specialist spend.
  `record_metrics` is unchanged and keeps `provider_metrics` unattributed.
  Root settlement remains the only writer for coordinator-path metrics, and
  `AgentRunner` still does not write spend, so nothing is double-counted.
  Supervised child metrics keep parent-side harvest attribution and are still
  absent from the root `AgentOutput.provider_metrics`.
- **Bounded prompt history.** New `concerto_core::types::MAX_AGENT_HISTORY_MESSAGES
  = 512` and `bound_agent_history_seed` / `AgentHistory::with_seed_bounded`
  keep only the most recent 512 restored messages, then drop leading
  `Role::Tool` messages so the prompt window never starts with an orphaned
  tool result. Assistant tool-call/result pairs wholly inside the window are
  preserved in order, and at or below the cap the seed is untouched.
  `AgentRunner` uses the bounded constructor after `load_agent_messages`, and
  `load_supervised_seed` bounds the seed before it is written for the child.
  This bounds prompt growth only; persisted `agent_messages` rows continue to
  accumulate.
- **Unit coverage.** Core adds five `AgentHistory` bound tests (last-512,
  leading-tool drop, in-window pair survival, ordering, no-op at/below the
  cap). The spend-dispatch suite adds an attributed-vs-unattributed
  `SpendRecord` test, and the coordinator's `metrics_from_result` test asserts
  the role lands in `agent_id`.
- **Remaining known limits.** Supervised history still has a sub-500 ms crash
  window between periodic flushes; metrics are lost if a child crashes before
  flushing its sidecar; and in-process specialist history is keyed per role,
  so multiple concurrent dispatches of the same role share one stream.
- **Status.** Implemented pending the full local battery and exact-head CI;
  this entry does not claim CI green.

## 2026-11-21 — H39b final validation, replay flake fixes, supply-chain closure

- **Local battery green at `494efd4`.** Re-ran the CI-equivalent sequence with
  `CARGO_TARGET_DIR=/home/sol/Projects/Concerto/target`, `-j1`, and
  `RUSTFLAGS=-D warnings`: fmt; clippy all targets; workspace tests; workspace
  build; `concerto` desktop/cli feature builds; launcher/config/cache/CLI
  smokes; all wasm32-wasip2 guest builds; palette and Python script tests;
  workspace bench smoke; `cargo deny check`; `check-cargo-audit.py`. All exit
  zero. Logs: `target/harness-reliability/h40-ci2-*.log`.
- **Failed-child spend regression fixed.** `AgentLoop::run` now forwards
  provider metrics on both success and error, so a supervised child that
  consumed tokens but failed is still harvested and attributed once. Added
  the failed-run metrics sink test and legacy metrics JSON without `agent_id`.
- **Replay determinism.** H39 put `provider_metrics` into `subtask-completed`
  payloads; mock `latency_ms` is wall-clock, so two identical replay fixtures
  occasionally differed 0 vs 1. `replay_diff` now scrubs `latency_ms` from the
  canonical view while still comparing tokens, cost, provider, model, agent,
  ordering, filesystem, and cursors.
- **Screenshot collision.** The battery exposed second-resolution screenshot
  filenames overwriting each other. Filenames now include nanoseconds; the
  desktop screenshot tests pass.
- **Supply-chain closure.** `zip` moved to `9.0.5+` (locked 9.7.0) for
  RUSTSEC-2026-0548 while keeping no-default-features + `zlib-rs`; chrono and
  chrono-tz maintenance notices carry justified ignores; wasmtime moved to
  `36.0.23`, clearing RUSTSEC-2026-0566/-0569/-0571. The nine heapless 0.8
  unsound notices are ignored in both files with the transitive
  gix-hash/faster-hex scope and the exact reachable API (`Vec::resize`,
  `String::from_utf8`); no wasm guest uses that path. Security re-review
  approved the pair after restoring incidental `windows-sys` lock references.
- **Known limits unchanged.** Supervised history has a sub-500 ms crash window
  between periodic flushes; metrics are lost if a child crashes before sidecar
  flush; in-process specialist history is per role, so concurrent dispatches
  of one role share a stream; persisted `agent_messages` rows still
  accumulate while only the restored prompt window is capped at 512.

## 2026-11-22 — H39b specialist history, failed-attempt spend, pause repair

- **Agent-scoped specialist history.** `AgentRunner` now restores and appends
  the specialist's own `agent_messages` stream keyed by `(session_id, role)`,
  bounded to 512 prompt rows and repaired request-only for unanswered tool
  calls before the run. The seed is never re-appended. Load/append failures
  remain best effort and cannot fail or settle the run.
- **Live usage survives provider errors.** Completed generic-specialist
  requests record tokens and provider-priced cost on the run-owned
  `AgentHistory`. On error `AgentRunner` settles that measured usage instead
  of refunding the reservation to zero, so the live session total retains it
  and a later dispatch is refused once the cap is exhausted. The failed
  attempt is persisted as one attributed `spend_records` row when a store is
  attached; the success path still leaves persistence to settlement.
- **Batch pause repair.** The freeform specialist records the assistant batch
  before executing tools and each completed result as it finishes. A
  mid-batch approval pause now preserves the batch and prior result; the
  paused call stays unresolved on disk and loads as request-only
  `outcome_unknown`. A regression drives two calls in one provider stream
  (write succeeds, publish pauses), asserting the retained file and repair.
- **Verification (repository `target/`):**
  - `cargo test -p concerto-orchestrator --lib`: **1960 passed, 0 failed,
    1 ignored**; includes the new failed-attempt spend and mid-batch pause
    tests plus the earlier agent-history suite.
  - `cargo test -p concerto-core --lib`: **542 passed, 0 failed**.
  - `cargo check --workspace --all-targets`: exit 0.
  - `cargo clippy -p concerto-orchestrator --all-targets -- -D warnings`:
    exit 0.
  - `cargo fmt --all -- --check`; `git diff --check`: clean.
- **Status.** Implemented pending the full CI-equivalent battery and
  exact-head CI; this entry does not claim CI green.

## 2026-11-22 — Codex takeover after review round 2

- Resumed implementation on `fix/harness-headless-history` from `90afd73`,
  following the independent report committed as `7f546f5` on the review branch.
- Working first on R4 (paid text-tool repair usage lost on failure) and R6
  (cloned fallback contexts charge prior attempts again). The review probes
  reproduced both defects before implementation; moving those scenarios into
  the permanent suite and adding real runner/store budget coverage.
- R5 runtime recorder-integrity propagation follows the accounting milestone.
  Full local CI-equivalent checks and all twelve exact-head remote checks
  remain publication gates.
- Accounting implementation now records each completed request before repair
  parsing, prices successful runs from the same accumulator, preserves each
  malformed reply with its own usage, and resets attempt state independently
  of history-store availability. Eight permanent tests cover both review
  counterexamples plus successful repair, native errors, concurrent context
  clones, history-load failure, durable spend after SQLite reopen and budget
  refusal before another provider request.
- Intermediate verification: the `accounting` filter passed all nine selected
  tests (eight new plus existing settlement coverage); workspace formatting
  and all-target clippy with warnings denied passed. The full serialized local
  CI battery is running; retained logs use
  `target/harness-reliability/round2-accounting-ci-*`. Accounting was checkpointed locally at `6a11791`; no remote validation is
  claimed for that commit yet.

## 2026-11-22 — Accounting validation and dependency gate repair

- The first full accounting battery passed all 6,237 workspace tests (17
  ignored), warnings-denied clippy, formatting, workspace and both frontend
  builds, launcher/cache smoke checks, WASM guests and benchmark smoke tests.
- Its supply-chain gate rejected `url 2.5.8` for RUSTSEC-2026-0592 (recursive
  nested `blob:` origins can exhaust the stack). Raised the direct dependency
  minimum to 2.5.9 and updated the lockfile; its required `form_urlencoded`
  patch is the only accompanying version update. Cargo also remapped two
  existing dependency edges (`gix-imara-diff` → `hashbrown 0.17.1`,
  `prost-derive` → `itertools 0.14.0`) without introducing other versions.
  No advisory suppression.
- `cargo deny check`, `cargo audit` and the complete-audit wrapper now pass
  with the patched lockfile. A fresh full CI-equivalent run is underway in
  H40, with logs under `target/harness-reliability/round2-accounting-patched-ci-*`.
  The earlier test pass is not treated as validation of the changed lockfile.

## 2026-11-23 — Accounting and dependency milestone verified locally

- Completed the fresh full local CI-equivalent battery on accounting fix
  `6a11791` plus URL security patch `4f3e7e3`. All 18 stages exited zero: fmt,
  warnings-denied workspace/all-target clippy, workspace tests and doc tests,
  workspace build, default-launcher/config/cache smoke checks, desktop-only and
  CLI-only builds and startup checks, four WASM guests, benchmark smoke, deny,
  audit, complete-audit wrapper, palette check and Python script tests.
- Workspace results: **6,237 passed, zero failed, 17 ignored**, across 87 test
  groups. The ignored cases remain explicitly marked in the existing suite.
  No compiler warnings. Logs and per-command exit codes are retained under
  `target/harness-reliability/round2-accounting-patched-ci-*`.
- R4/R6 are implemented and locally verified. Publication to PR #380 follows
  this checkpoint; all twelve remote checks on the published head remain
  required. R5 is implemented in the separate recording-integrity worktree,
  with its own compilation and full validation still outstanding.

## 2026-11-22 — R5 recorder integrity implementation in progress

- Isolated worktree `r5`, branch `fix/harness-recording-integrity`, based on
  accounting checkpoint `6a11791`, now fast-forwarded to dependency fix
  `4f3e7e3`. The H40 accounting battery completed successfully; this worktree was
  then fast-forwarded to validation checkpoint `88020d0` before R5 testing.
- Added terminal recorder health, direct durable integrity events outside the
  bounded queue, normal runtime output propagation, and separate headless JSON
  recording status. Task execution status remains independent. Failed writes,
  task failure and failure to save the integrity result cannot report complete.
- Durable consumers can close before draining, freezing the drop counter.
  Per-session subscriptions filter before enqueueing so unrelated session
  traffic cannot cause false integrity failures. Normal recorders and the
  existing benchmark recorder use these boundaries.
- Added deterministic stalled-recorder scenarios with a fast export subscriber,
  durable health reload from SQLite, failed final transcript writes, recorder
  task panic and integrity-write failure. Implementation and tests are not yet
  compiled or certified; R5 remains open until verification completes.


- R5 review added bounded-write/drain and cancelled-stop regressions, healthy
  SQLite reopen coverage, real single-agent/supervised runtime output checks,
  and reply-only presentation coverage. CLI documentation scopes the status to
  the event log/display transcript rather than claiming all persistence is
  certified. These tests now enter validation after the completed H40 battery.

## 2026-11-23 — R5 focused regressions passed

- `cargo test --locked -j1 -p concerto-orchestrator --lib record` passed all
  **95 selected tests, zero failures**, with warnings denied. This includes
  both real runtime-recorder overflow scenarios, durable terminal-health reload
  from SQLite, healthy recording, failed event/final transcript writes, failed
  integrity persistence, worker panic, write/drain deadlines, cancelled-stop
  cleanup and reply-only warning presentation. The export control is an
  independently drained durable subscription, not a CLI file-writer fixture.
- Workspace formatting and `git diff --check` passed. The full workspace
  battery now runs against R5, including the core queue boundary tests, CLI
  JSON/report contract, and single-agent/supervised integration assertions.
  Logs: `target/harness-reliability/round2-recording-focused.log` and
  `round2-recording-ci-*`. R5 publication remains gated on the entire battery.

- The first R5 workspace pass cleared all-target clippy but failed the test
  build: Cargo reused a workspace-feature core artifact lacking the new API,
  while the focused orchestrator build had compiled and tested that API.
  Clearing only selected top-level packages when switching worktrees was
  insufficient. Cleared artifacts for **all 25 workspace packages**, retaining
  third-party dependency caches and every verification log, then started a new
  full battery under `round2-recording-clean-ci-*`. No source workaround,
  warning suppression or reused test-pass claim; the failed build is retained
  as `round2-recording-ci-test.log`.

## 2026-11-23 — R4/R6 accounting milestone certified on GitHub

- All **12 checks passed** on exact published head
  `88020d0d0a1a38ef3375fd85e85bdf4f9ff4033e` in PR #380.
  [Main CI](https://github.com/NefaroXX/Concerto/actions/runs/45110412213)
  and [native shell CI](https://github.com/NefaroXX/Concerto/actions/runs/45110412161)
  both identify that SHA; Linux, macOS and Windows passed. This certifies
  accounting fixes `6a11791` and the dependency patch `4f3e7e3`, together with
  the full local battery recorded above.
- R4/R6 are closed for the reviewed failures. R5 remains unpublished pending
  its fresh full local battery and its own exact-head remote checks.

## 2026-11-23 — R5 local checkpoint; full verification running

- The fresh workspace/all-target clippy pass completed with warnings denied
  after clearing all workspace artifacts; formatting also passed. Combined
  with the 95 focused regressions, this is the local checkpoint gate. The
  restarted full workspace test/build/security battery is still running;
  this checkpoint does not claim it passed and will not be published yet.
- The source hashes in `round2-recording-source.json` match the checkpoint.
  The active driver is `target/harness-reliability/round2-recording-clean-ci.py`
  (logs/results use the same prefix). Check its actual process/results before
  restarting it after an interruption.
- Before final R5 certification, extend the existing Linux loopback fixture
  `crates/cli/tests/headless_history.rs` to assert the real multi-agent CLI's
  recording status and match both stdout recorder outcomes to durable
  `RecordingFinished` events after reopening SQLite. This complements the
  single-agent/supervised runtime assertions and the CLI mapping unit test.

## 2026-11-23 — R5 full test pass and real CLI persistence round trip

- The fresh battery passed **6,250 tests, zero failures, 17 ignored** across
  87 groups, followed by workspace/default/desktop/CLI builds and startup
  checks, all four WASM guests and benchmark smoke. Clearing workspace
  artifacts resolved the earlier build mismatch without changing source.
- Deny and ordinary audit passed, but the complete-audit wrapper correctly
  rejected a registry timeout in the yanked-package check, despite
  cargo-audit's zero exit. The gate remains required; no suppression or
  `--no-yanked` substitution. Its failure is retained in
  `round2-recording-clean-ci-audit-complete.log`.
- Extended the existing Linux loopback CLI fixture to require complete
  recording and reopen SQLite after the CLI exits. Each returned recorder
  outcome must match exactly one durable `RecordingFinished` event. The
  real multi-agent CLI fixture passed with warnings denied (one test).
- Final validation now includes this additional boundary assertion and retries
  all supply-chain gates first, under `round2-recording-final-ci-*`. Palette
  and Python checks are also still required; the previous battery stopped
  before reaching them. R5 remains unpublished until every gate passes.

## 2026-11-23 — Fresh raw-lockfile advisory repaired

- The final audit fetched 1,563 advisories and rejected locked `cookie 0.18.2`
  for newly published RUSTSEC-2026-0594 (private-cookie nonces can repeat across
  forked processes). Updated only the `cookie` lock entry to patched 0.18.3;
  no direct dependency or advisory exception was added. The fetched RustSec
  advisory identifies 0.18.3 as the fix.
- The raw-lockfile audit found this even though the preceding feature-resolved
  deny check passed, preserving the reason for retaining both gates. That
  attempt also reported a registry timeout, so it is not complete validation.
- A fresh full battery with the patched lockfile and real CLI round-trip
  assertion now runs under `round2-recording-release-ci-*`, again checking
  supply-chain gates first. Earlier failures and source fingerprints are
  retained; no failed or incomplete result is treated as a pass.

## 2026-11-23 — R5 complete local verification

- All **18 stages** of `round2-recording-release-ci.py` passed on the final
  source with the CLI round-trip assertion and patched `cookie 0.18.3`.
  Workspace results: **6,250 passed, zero failed, 17 ignored**, including
  unit, integration and doc tests across 87 groups.
- Formatting, warnings-denied workspace/all-target clippy, workspace build,
  default launcher/config/cache smoke, desktop-only and CLI-only builds and
  startup checks, all four WASM guests, benchmark smoke, palette and Python
  checks passed. Deny, audit and the complete-audit wrapper all passed with
  live advisory/registry checks; no incomplete-audit diagnostic was accepted.
- Source fingerprints match the tested candidate. The earlier cache-mismatch
  build and registry-timeout failures remain retained alongside the passing
  run; neither was dismissed or counted as a pass.
- Runtime recording status covers the event log/display transcript. Error or
  timeout responses without an `AgentOutput` remain explicitly `unknown`; any
  completed cleanup reports are inspectable in the session database. Separate
  provider-history, spend and policy-audit writes are outside this status.
- Publication to PR #380 follows this checkpoint. R5 still requires all twelve
  remote checks on its newly published head before certification.

## 2026-11-24 — Power-interruption recovery and publication route

- The final local candidate is committed at `dac153b`. After the power
  interruption, both review and implementation worktrees are clean, no Cargo
  or validation-driver process remains, all 18 release-battery stages retain
  successful terminal results, and all 24 recorded source fingerprints match.
  No interrupted process is being mistaken for a completed check.
- The remote branch behind PR #380 is now `90afd73`, although the previously
  published accounting candidate `88020d0` passed all twelve checks. Fetch
  reported the remote rewind before the power interruption; its cause is
  unknown. Preserve that branch and publish the complete verified candidate
  on `fix/harness-recording-integrity` as a separate draft PR targeting `dev`.
  This supersedes the preceding publication plan, not its validation evidence.
- Current `dev` is `b58b6a6`. A read-only merge-tree check succeeds and produces
  exactly the candidate's tree, so no integration edit is needed. Changelog
  entries now describe the recording and accounting behavior. This recovery
  checkpoint changes documentation only; exact-head remote certification is
  still required after publication.

## 2026-11-24 — Major fixes checkpointed; handoff to OpenCode

- At the user's request, stop after the current major fixes and hand further
  work back to OpenCode. The complete handoff is
  [harness-opencode-handoff.md](harness-opencode-handoff.md). This review
  checkout contains the handoff; the implementation is in
  `/home/sol/Projects/Concerto-worktrees/r5` on
  `fix/harness-recording-integrity`, published as draft
  [PR #381](https://github.com/NefaroXX/Concerto/pull/381).
- R4 paid-repair accounting and R6 attempt isolation are fixed in `6a11791`;
  their earlier full local/remote certification is recorded at `88020d0` in
  the implementation work log. R5 now returns and durably saves independent
  recorder health, including overflow/write/worker/report failures. Its
  implementation is `f856f1d`, with actual CLI/SQLite outcome matching added
  in `dac153b`. Patched URL/cookie dependencies clear their new advisories.
- The final production/test candidate passed all **18 local stages**,
  including **6,250 tests, zero failed, 17 ignored**, warnings-denied clippy,
  builds/smokes, all four WASM guests, benchmarks, palette/Python checks and
  all three supply-chain gates. The portable
  [verification manifest](verification/2026-11-24-recording-local.json)
  preserves commands, results and 24 matching source fingerprints. Full logs
  remain in `target/harness-reliability/round2-recording-release-ci-*.log`.
- Candidate HEAD and remote both equal
  `f45008e6b77f06006fcbf769bdf113413fe33417`; the r5 worktree is clean.
  At **17:11 UTC**, GitHub reports **7 passed, 5 running, zero failed**.
  Passing: fmt, clippy, benchmarks, deny, audit, WASM, palette. Running:
  tests, build, native Linux/macOS/Windows. Main workflow `45443176392` and
  native workflow `45443176381` both identify this exact head. OpenCode must
  finish that live CI watch; full remote certification is not claimed.
- Preserve PR #380's externally rewound branch (`90afd73`). No merge or
  force-push was performed. The documentation handoff is on this review
  branch so it leaves PR #381's running checks intact.
- The power interruption lost no committed source or completed local results.
  No local build/test process remains. The optional r5 CCC refresh was
  intentionally stopped for handoff at 742 files / 22,040 chunks; its
  partial index/settings remain and `ccc index` can resume from r5. Do not
  claim the refresh completed or restart the old parent-home indexing job.
- Accepted crash-window/history-growth/same-role-stream limits remain scoped
  as documented. No additional production fix was started after the handoff
  request; the broader harness improvement effort remains open.

## 2026-11-29 — Resume and exact-head certification

- Re-fetched Git and checked PR #381: implementation and remote remain
  `f45008e6b77f06006fcbf769bdf113413fe33417`, clean, draft and unmerged.
  No intervening OpenCode implementation commit was found in local/remote
  refs. No local Cargo or validation process is running.
- All **12 checks passed**, including the five that were still running at
  handoff. Both workflow records independently confirm the candidate SHA and
  terminal success: [main CI](https://github.com/NefaroXX/Concerto/actions/runs/45443176392)
  and [native Linux/macOS/Windows](https://github.com/NefaroXX/Concerto/actions/runs/45443176381).
  Combined with the retained 18-stage local battery, this closes R5's pending
  publication verification. R4/R6 remain covered by the same full candidate.
- Reconciled this review branch's stale findings table and added supersession
  notices to older handoffs so their historical open states do not restart
  completed work. Production source and the certified PR head are unchanged.
- Next: check current supply-chain results and any remaining concrete blocker.
  Accepted residuals and the unmerged PR remain explicit; these checks do not
  establish comparative superiority over other harnesses.

## 2026-11-29 — Fresh security pass and review reconciliation

- All three fresh gates passed: deny, raw-lockfile audit and the wrapper that
  rejects incomplete registry checks. The
  [security record](verification/2026-11-29-security.json) preserves command
  results; complete output remains under `target/harness-reliability/` with
  prefix `resume-2026-11-29-`. No source/lockfile or exception changed.
- Rechecked all 24 source fingerprints against the portable local manifest;
  all match. Accounting implementation/test paths are unchanged since their
  earlier certification. The
  [follow-up verification report](reviews/2026-11-29-harness-verification.md)
  maps R4/R5/R6 requirements to evidence and preserves the exact coverage
  limits. PR #381's description now records its completed remote checks.
- Inspected a possible same-name tool-correlation issue. The recorder matches
  by name, but a reachable overlapping producer case has not been established;
  no synthetic-only failure is being claimed as a production blocker. Further
  work on this lead must first demonstrate that path.
- Asked the owner whether to merge the verified PR into `dev`, as required by
  the handoff's explicit no-merge-without-authorization instruction. That
  decision is pending. No merge or force-push was performed. Resumed the
  optional CCC refresh only from the initialized r5 worktree.

## 2026-11-29 — Scoped code-index refresh completed

- The live r5 `ccc index` process exited successfully: 924 files, 27,552
  chunks, 182 added, 2 reprocessed, 740 unchanged, zero errors. `ccc status`
  confirms the r5 project path and no indexing operation remains active.
- A scoped semantic search returned the new `recorders/health.rs` persistence
  and bounded-drain implementation. This verifies the implementation worktree
  index, rather than relying on the older main-checkout index. No source,
  dependency or certified PR-head change was needed.
- Merge authorization remains pending; the candidate stays at `f45008e`
  with all twelve remote checks passed. No additional production blocker has
  been confirmed during this resume.

## 2026-11-29 — Delegated approval and integration into dev

- The user explicitly delegated approvals and continuation to the lead
  developer. Updated AGENTS.md and the handoff notices to supersede the old
  owner-approval wait. This is standing authorization for the current work,
  not a reason to weaken review, CI or branch protections.
- Rechecked PR #381: exact head `f45008e`, twelve successful checks, no review
  threads or change-request reviews, clean mergeability, unchanged `dev` base.
  A read-only merge-tree check matched the candidate tree exactly. Marked it
  ready and merged through GitHub, preserving its atomic commits.
- Merge commit: `bf1c23c3920303f9f660347f8695f5c731068d7a`. Git fetch and a
  full tree comparison confirm no file difference from certified `f45008e`.
  Post-merge verification: [main CI](https://github.com/NefaroXX/Concerto/actions/runs/46260524194),
  [native platforms](https://github.com/NefaroXX/Concerto/actions/runs/46260524242),
  and [Windows/Linux dev binaries](https://github.com/NefaroXX/Concerto/actions/runs/46260524206).
  These runs identify the merge commit; passing PR checks do not substitute
  for their results.
- This documentation follow-up brings the review reports, reproduction
  artifacts, portable verification manifests and current handoff into `dev`
  through a topic PR. It preserves the implementation work log and corrects
  its stale merge/certification summary. Production files remain unchanged;
  local validation checks documentation, JSON records and tested source hashes.

- GitHub also marked ancestor PRs #379 and #380 merged through #381. Updated
  the main checkout to `dev` via fast-forward, retaining the review/topic
  branches. PR #382 carries these documentation-only closeout artifacts;
  checked Python probe syntax, JSON records, all 24 source fingerprints and
  the absence of production/manifest/workflow changes before publishing.

## 2026-12-20 — H42: fresh security scan after final integration

- All twelve final integration checks passed on `bf99155` (main workflow
  `46765401520`, native workflow `46765401503`). Earlier production merge
  `bf1c23c` also passed Windows/Linux dev binaries in `46260524206`.
- Fresh cargo-deny now rejects serde_json 1.0.154 for RUSTSEC-2026-0649/-0650/
  -0659 and Wasmtime 36.0.23 for RUSTSEC-2026-0633/-0634/-0637/-0638/-0639/
  -0640/-0642/-0646/-0648/-0691/-0693. Retained failure:
  `target/harness-reliability/final-2026-12-20-deny.log`. Historical green CI
  does not establish a current supply-chain pass.
- Raised manifest minimums and locked serde_json 1.0.157 and Wasmtime 36.0.25,
  including coupled Cranelift/Pulley/internal crates. Restored Cargo's unrelated
  gix-imara-diff hashbrown edge rewrite to its prior selection. No advisory
  exception or sandbox feature changes; memory64 remains disabled, Winch off.
  Upstream release evidence:
  [Wasmtime 36.0.25](https://github.com/bytecodealliance/wasmtime/releases/tag/v36.0.25),
  [serde_json 1.0.157](https://github.com/serde-rs/json/releases/tag/v1.0.157).
- The patched advisory scan then identified yanked `owned_ttf_parser 0.25.1`
  and `pin-project-lite 0.2.17`. Updated the lockfile to compatible published
  versions `0.25.3` and `0.2.19`. No direct dependencies or exceptions were added.
  The failed deny attempt is retained alongside the fresh run.
- The 68 duplicate-version warnings match the November 24 and 29 scans.
  The 67-family H28 review predates `85376e3`, which introduced a second
  `constant_time_eq` version. The manifests for `blake3 1.8.5` and `zip 9.7.0`
  require incompatible 0.4 and 0.6 releases respectively. Updated H28's
  current count and kept the warnings visible.
- Full Clippy exposed the font-parser API incompatibility in `ab_glyph 0.2.32`
  (private `PreParsedSubtables.face` access). Updated to upstream `0.2.33`,
  retaining the repaired parser. Preserved attempt-one logs/results and reset
  validation for the new lockfile.
- The revised lockfile changes only versions and checksums for 33 packages.
  Fresh deny, audit, complete audit (1,666 advisories and 1,078 dependencies),
  formatting and all-target Clippy passed. The workspace test process survived
  the pause and finished with 6,250 passed, zero failed and 17 ignored in 87
  groups. This includes provider and adapter calls and fuel exhaustion under
  Wasmtime 36.0.25. The default build, launcher routing, cache replay and
  desktop-only build passed. Logs and results are under
  `target/harness-reliability/december-security-ci-*`.
- CLI-only compilation, help and dispatch, all four WASM guests, 65 benchmark
  smoke cases across nine targets, the palette check and 13 Python tests also
  passed. All 18 stages succeeded with Rust 1.96.0 and warnings denied for
  rustc and Clippy. Rechecked all 870 recorded inputs after the run.
  The [verification record](verification/2026-12-20-security-local.json)
  includes the manifest and lockfile hashes, environment and stage results.

## 2026-12-20 — H42 integration and H43 specialist restore

- [PR #383](https://github.com/NefaroXX/Concerto/pull/383) passed 12 checks
  on `a7aa27a`. The merge `529c4c7` preserved the tested tree and passed all
  14 jobs across [CI](https://github.com/NefaroXX/Concerto/actions/runs/50692172093),
  [native tests](https://github.com/NefaroXX/Concerto/actions/runs/50692172114)
  and [dev builds](https://github.com/NefaroXX/Concerto/actions/runs/50692172187).
  Both binary artifacts reference the merge SHA. The user directed Codex to
  continue directly. The December handoff is now a historical checkpoint.
- Both restore paths fetched and deserialized every row before applying
  the 512-message prompt limit. With malformed JSON in the oldest of 513
  rows, the file-backed AgentRunner regression observed **zero** of the
  expected 512 recent messages. Retained failure in
  `target/harness-reliability/h43-before.log`.
- Added a prompt-only store method used by both runners. The SQLite query
  reads backwards through `idx_agent_messages_stream` with a limit of 513
  and decodes at most 512 turns. The extra row detects a truncated tool batch.
  The full stream remains available to consumers that require all history.
  No migration or pruning is involved.

## 2026-12-21 — H43 verification

- The same AgentRunner regression now restores all 512 recent messages in
  order. The full read still reports a serialization error. SQLite tests
  cover the exact cutoff, multiple orphaned results, stream isolation,
  cancellation, retained rows and malformed data inside the active window.
  Existing supervised tests also passed for repair, seed lengths and harvest.
- Rust 1.96.0 passed all 18 local stages with compiler and Clippy warnings
  denied. The workspace ran 6,253 tests successfully with 17 ignored across
  87 groups. All nine benchmark targets passed 65 smoke cases. The default
  and single-frontend builds, CLI and cache checks, four WASM guests, palette
  and 13 Python tests passed. Fresh deny and both audit checks passed with
  the same 68 tracked duplicate families and no new warnings.
- Rechecked all 870 inputs against the source snapshot. Local results and
  logs use the prefix `target/harness-reliability/h43-ci-`.

## 2026-12-21 — Dependabot review on dev

- Reviewed all five open Cargo PRs against `64dc6da`. Each had twelve
  successful checks on its October branch, with no pending review threads.
  The combined branch `deps/december-dependabot` preserves the four applicable
  bot commits and tests their changes together with the December fixes.
- [#360](https://github.com/NefaroXX/Concerto/pull/360) updates libc to
  0.2.191. [#361](https://github.com/NefaroXX/Concerto/pull/361) updates
  async-trait to 0.1.92, using the existing syn 3.0.4.
  [#362](https://github.com/NefaroXX/Concerto/pull/362) updates log to 0.4.34.
- [#363](https://github.com/NefaroXX/Concerto/pull/363) updates ignore to
  0.4.33 and requires regex-automata 0.4.18. Resolved its lockfile conflicts
  by retaining those two package entries and preserving current Windows
  bindings, rustix and redox_users. Locked metadata resolved successfully.
  Exactly five packages changed across the four PRs.
- Closed [#364](https://github.com/NefaroXX/Concerto/pull/364). Commit
  `3daffe9` removed the unused opentelemetry-stdout development dependency.
  The current manifests and lockfile have no remaining reference to it.
- Fresh cargo-deny, cargo-audit and the complete audit check passed for the
  combined lockfile. The scan covered 1,078 dependencies and 1,667 advisories.
- All 18 local stages passed on `c1ac313` with Rust 1.96.0, locked builds,
  three Cargo jobs and compiler and Clippy warnings denied. The workspace
  passed 6,253 tests with zero failures and 17 ignored, including nested
  ignore rules, sensitive-file exclusions and the full indexer. Also passed
  the default and single-frontend builds, launcher and cache checks, four
  WASM guests, 65 benchmark cases, palette check and 13 Python tests.
  Rechecked 870 input hashes and compared all 68 duplicate-version warnings
  with H43. No warning changed. Logs use `target/harness-reliability/deps-dec21-ci-*`.

## 2026-12-21 — Competitive harness review

[PR #385](https://github.com/NefaroXX/Concerto/pull/385) merged as `d492944`.
All 12 PR jobs and 14 post-merge jobs passed. The next pass tracks complete
user workflows in the [harness review](harness-review.md).

- H44. The persistent wrapper reads history before checking the session's
  project. The runner checks existence, repeats the history read and logs
  assembly errors as warnings. The active mapping can also change between
  the two lookups.
- H45. `run` implicitly follows the active conversation. The existing
  `sessions resume` command changes the active project and starts the TUI.
  A batch job needs a way to read and append to one conversation without
  redirecting the next interactive prompt.

## 2026-12-21 — H46, preserve work in progress

- An isolated provider probe nested inside a larger checkout triggered a
  repository-wide `git stash push`. Restored all 11 tracked files from the
  exact stash and verified a byte-identical diff. Both new files remained
  intact. Discarded the test result from the changing checkout.
- A separate disposable Git repository reproduced the issue before the fix.
  Its nested-project test failed because the index, working files and stash
  list changed without any requested edit.
- Run startup now checks for Git history with a bounded, cancellable probe.
  The existing acknowledgement and audit path remains for missing history.
  Explicit Git snapshots preserve the index and worktree, reject nested
  projects and clean trees, and restore by object ID. They keep the stash
  available for recovery. See [ADR-82](adrs/ADR-82-harness-contract-surface.md).
- The provider probe also separated two cases for H47. A configured extra
  model reached the endpoint under the correct name. An unknown default
  model was sent to the first endpoint too. H48 showed that requesting a
  simple explanation in forced single-agent mode retried 25 times, then
  returned an error with no session ID. Preserve the mandatory evidence
  rules on real work while addressing these findings.

## 2026-12-21 — H44–H46 focused verification

- SQLite checks ownership in the same statement as activation and detects
  inconsistent mappings. The shared runtime pins a validated session before
  reading its history. The terminal and desktop controller no longer reads
  the same history before handing the turn to the runner. Cancellation,
  lookup and history errors stop preparation.
- Added `run --new`, `run --resume ID` and `run --resume active`. Headless
  commands preserve the active project. `sessions list --json` reports
  selection and metadata. `sessions show ID --json` exposes message roles
  and content. A literal prompt can follow `--`.
- The original SQLite test rejected the implementation's acceptance of a
  foreign session. The replacement passed all 223 session tests at that
  point. The expanded set passed 30 focused tests, including the real CLI,
  a project switch mid-turn, malformed history, a legacy foreign mapping,
  staged and unstaged work, overlapping stash labels and restore conflicts.
  Logs are under `target/harness-reliability/h44-*` and `h46-*`.

## 2026-12-21 — H49, native verification

- A loopback provider issued a real filesystem write. A Makefile checked the
  contents and exited zero. SQLite recorded `ExecutionSucceeded` for
  `make test`, yet the CLI returned `blocked` with exit 4. The profile-based
  shell included `complete` in its result while the native process tool
  discarded it. The evaluator correctly refused to certify missing evidence.
- Both shell paths now use a single conversion from `ProcessOutput`. Keep
  the evaluator's rejection of incomplete or missing capture status.
- All five focused tests passed. The same edit with complete output returned
  `done` and exit 0. With a four-byte limit, the successful command returned
  incomplete evidence and the task stayed `blocked` with exit 4. Each
  follow-up saw the original typed tool result exactly once. The fixture
  uses a real CLI process, isolated Git repository and a loopback provider.
  See `target/harness-reliability/h49-focused.log`.

## 2026-12-21 — H44–H46 and H49 verification

- Saved the worktree protection in `c877445`, session binding in `97b95bc`,
  native verification in `164172d` and headless controls in `d6c5ebc`. After
  recovery and commit, removed only the probe's stash after checking its
  object ID and verified that the unrelated stash remained intact.
- All 18 local stages passed under Rust 1.96.0, with compiler and Clippy
  warnings denied. The workspace passed 6,268 tests, with zero failures and
  17 ignored across 87 groups. The launcher, CLI, desktop, WASM, palette,
  cache, 65 benchmark cases and 13 Python tests all passed.
- Both supply-chain checks and the complete audit validator passed. Audited
  1,078 packages. Compared all 68 duplicate-version warnings with the prior
  scan. The H28 set is unchanged. Rechecked all 871 build and test inputs.
  Local records use `target/harness-reliability/h44-h49-ci-*`.

## 2026-12-21 — H47, one-turn provider and model selection

- Submitted H44–H46 and H49 as [PR #386](https://github.com/NefaroXX/Concerto/pull/386)
  at `519372d`. Continued H47 on a separate topic branch while CI ran.
- The new CLI regression failed on an unknown default. A listener received
  a prompt despite the invalid model. Separate inspection found that an
  OpenAI-only environment could use a Claude request model, and that
  coordinator profiles inherited primary-model capabilities after switching
  to an alternate model.
- Configured runs now select a provider and model together. The coordinator
  reuses the connector chosen before session creation. Profile generation
  takes the selected model. A plugin exposes its manifest model and a
  key-only setup uses the connector's own default. The initial strict build
  caught an unused coordinator binding. Removed the redundant lookup and
  kept stale coordinator assignments out of the role registry.
- Added `providers list --json`, `run --provider ID`, `run --model MODEL`
  and `provider_metrics` in JSON output. Two independent loopback listeners
  confirm which destination got each request. All ten focused tests passed,
  including the original failure case, both key-only constructors and
  opposite tool-support declarations on the same provider. The red and
  corrected runs are in `target/harness-reliability/h47-*`.
- Extended the two-listener fixture through a real write and verification.
  The first assertion expected one metrics row per completion. Inspection
  showed that a single-agent loop intentionally settles an aggregate.
  Replaced the count assumption with exact checks of both provider replies,
  the CLI total, the metrics row, session totals and individual message
  usage. All eight headless integration tests passed. Updated the CLI guide.
- The desktop test for a missing role model could satisfy its assertion
  with an unrelated missing provider. Supplied the runtime's provider list
  and checked for the named specialist. The shared preflight checks the
  configured destination and uses it for new interactive session labels.
- The first full battery stopped in `text_focus_tracks_chat_input`. The
  empty configuration now correctly rejects dispatch, while the test
  expected the editor to clear. Verified both behaviors in one test.
  Rejection retains focus and the original draft. After supplying a working
  local provider the same text is accepted and the editor clears.
- Replaced two tautological desktop assertions with actual model selections.
  Desktop and terminal use the shared configured-model resolver and picker
  candidates. Neither borrows an unrelated specialist assignment for chat.
  All 17 focused frontend and routing checks passed. Restarted the full
  battery from scratch under `h47-ci2`.
- [PR #386](https://github.com/NefaroXX/Concerto/pull/386) passed 12 GitHub
  jobs and merged into `dev` as `bb156f9`. Checked the merge parents and
  verified its tree matched `519372d`. Fast-forwarded the routing branch
  without changing its source inputs.
- Saved the resolver in `e79eae6`, the shared runtime and interactive
  behavior in `58cf47f` and headless commands in `40ddfec`. The final
  local run passed all 18 stages. Of the workspace tests, 6,280 passed,
  none failed and 17 were ignored. Checked all 872 source inputs, the
  65 benchmark cases, 13 Python tests and both dependency checks.
  The H28 duplicate-version warning set matched the prior 68 entries.
  The first eight jobs on the #386 merge passed and six were pending.

## 2026-12-21 — H48, explicit inspection and planning

- [PR #387](https://github.com/NefaroXX/Concerto/pull/387) carries H47 at
  `4b01388`. Started H48 separately while the hosted jobs ran.
- A normal question in forced single-agent mode could spend 25 requests
  with no tool calls. Each text-only response triggered a request for a
  file write or deletion. That reminder was also persisted as a user turn.
  Work mode now gives one correction between tool turns. A no-action
  response still fails, preserves the two paid replies, skips project
  tests and recommends the explicit inspection options.
- Added `run --read-only` and `run --plan`. The new path restores
  conversation history without resuming a pending execution checkpoint.
  It builds a read-only registry, narrows the existing policy and excludes
  command probes, verification, Git initialization and extensions.
  Normal provider accounting and session recording stay active.
- The first focused run confirmed the real project remained unchanged
  and the model saw the file it requested. The expected denial text in
  one test was too late in the execution path. Input validation rejected
  a write before policy. Now check the structured tool error and call ID
  at the provider and exercise the policy and tool guards independently.
  The captured prompt also revealed irrelevant shell advice. Replaced
  that advice for inspection and disabled eager skill discovery there.
- The first 117 targeted tests passed. The full battery then caught
  missing audit entries in the coordinator's consultation and investigation
  tests. The enum in the advertised schema rejected a well-formed mutation
  before the policy could record it. Retained the narrow tool interface
  and mandatory execution guard. The operation description advertises
  only reads, and the read-only policy now records denials with their path
  facts. Verified the exact decision and path in the CLI fixture's database.
  Both failing tests and all 27 other focused checks passed. Restarted
  the entire battery as `h48-ci2`.
- All 14 jobs passed on the #386 merge, including both development
  binaries. [PR #387](https://github.com/NefaroXX/Concerto/pull/387) then
  passed all 12 pull request checks. No review threads were open. Merged
  as `7b61964` and verified the merge parents and tree match the reviewed
  source. Started monitoring the three workflows on `dev`.
- Committed the policy and runner as `b0f9154` and the CLI and process
  tests as `dd7939e`. All 18 local stages passed. The workspace passed
  6,287 tests, with zero failures and 17 ignored. Rechecked all 873 inputs,
  the 65 benchmark cases and 13 Python tests. Deny, audit and the complete
  audit validator passed. The 68 H28 warnings matched the prior scan.

## 2026-12-21 — H50, interruption and error reporting

- Submitted inspection as [PR #388](https://github.com/NefaroXX/Concerto/pull/388)
  at `c759766`. Started the interruption work on a separate branch.
- In an isolated project a loopback model made one paid call, requested
  a file write and then stalled. The CLI timed out with exit 6. The file
  existed and SQLite held 10 input and 3 output tokens. Stdout reported
  no session, usage, tool calls or edits. The terminal event had no ID.
  Repeated with a denied write. The default shell security gate requested
  approval for that ordinary write, contrary to the CLI documentation.
- Added an invocation-scoped observer. It records the session once started,
  cumulative provider usage, recorder outcomes and single-agent tool
  attempts and edits. Errors share the same evidence rendering as normal
  outcomes. A pre-session rejection still has no session. Recorded totals
  belong to this turn even if a separate conversation is active.
- Replaced the detached timer with a cancellation-aware wait that owns the
  invocation until it returns or the ten-second cleanup grace expires.
  Ctrl+C and Unix SIGTERM report `cancelled` and exit 130 and 143.
  Paused-clock tests cover a stalled runner, a late success, an immediate
  signal and a finished run with no lingering timer.
- All 51 targeted checks passed. Real CLI tests stop a second request after
  a first confirmed or refused edit. Verified the signal status, stdout,
  ordered tool summaries, terminal event, recorder results and session
  totals. Repeated both manual probes with the rebuilt binary. Both showed
  10 input and 3 output tokens, one attempt and the right session. Only the
  accepted edit appeared in modified files. The logs use
  `target/harness-reliability/h50-before-*` and `h50-after-*`.
  Started all 18 stages as `h50-ci`.
- Saved the observer in `e4f66b0` and the CLI lifecycle in `28a4777`.
  The complete rerun passed all 18 stages. Checked 875 inputs, 6,294
  passing tests with zero failures and 17 ignored, 65 benchmark cases,
  13 Python tests and both supply-chain gates. The same 68 H28 duplicate
  warnings remained. Pushed a separate topic branch based on the reviewed
  #388 tip while its hosted checks were running.

## 2026-12-21 — H51, private automation exports

- Reused two mode-`0644` output files in an isolated CLI fixture. Both
  stayed world-readable. Two names for the same destination let the report
  overwrite the trace, and final symlinks overwrote both sentinel files.
  Recorded this in `target/harness-reliability/h51-before.log`.
- Prepare a fresh sibling file per output. Publish events before dispatch,
  serialize and sync the complete report before replacement, and recheck
  its parent. Reject a shared destination before any run or export. Refuse
  final links and nonregular files. Preserve warning-only report failures.
  A closed stdout pipe no longer panics during result delivery.
- Promoted the CLI's existing `tempfile` dependency to runtime. No lockfile
  changes. All 50 focused checks passed. Repeated the fixture with the rebuilt
  binary. Both outputs used `0600`, both sentinel files survived, and the
  collision left the old file intact and returned exit 1. See `h51-after.log`.
  Started the complete `h51-ci` battery.
- Saved the implementation in `7389b1b`. All 18 local stages passed.
  Verified 876 inputs, 6,303 passing tests with zero failures and 17
  ignored, 65 benchmark cases and 13 Python checks. Both supply-chain
  gates passed. The 68 duplicate-version warnings tracked in H28 were
  unchanged. Based this branch on the verified interruption changes.

## 2026-12-21 — H52, exact edits and stale file protection

- The filesystem tool required a complete file for even a one-line change.
  Added a unique literal replacement to its write operation. The executor
  resolves the edit through an authorized, bounded read, then presents the
  complete proposed write to the usual policy decision. A caller can also
  require an earlier read's content hash.
- Gate replay runs before expansion. Refuse a conflicting read claim and
  prohibit merging different bytes into a version-bound approval. Recheck
  the shared overlay and disk before publication. Preserve the original for
  review and update the overlay only after a successful disk replacement.
  The tools crate now uses its existing `tempfile` dependency at runtime.
- All 78 targeted checks passed, including overlap, deletion, stale claims,
  refused reads and writes, approval-time changes, cancellation, replays,
  native tool aliases and an end-to-end model call. The independent
  `target/harness-reliability/h52-after.log` fixture preserved Unicode
  and CRLF, reported a single edit and recorded an allowed read followed
  by one approved write. An earlier fixture sent whole-file content and
  was discarded. Started the complete `h52-ci` run.
- Saved the implementation in `f561898`. All 18 local stages passed on
  878 verified inputs. Counted 6,313 passing tests, zero failures and 17
  ignored. All 65 benchmark cases, 13 Python checks and both dependency
  gates passed. The H28 duplicate-version warning list remained at 68.

## 2026-12-21 — H53, workspace saves and deletes during approval

- Found a gap between the operator's revision check and the actual write or
  delete. Approval could wait while another writer changed the document.
  Carry the revision through policy and check again under the shared
  filesystem lock. Publish new files without replacing another writer's
  directory entry. Prevent an approval for one revision from being merged
  into a different one by the write gate. Reject binary documents.
- All 84 targeted checks passed. A test approval sink writes competing
  content during each create, edit and delete. Every request refused to
  clobber the competing file and left the overlay and directory clean.
  Also covered stale gate requests before persistence, duplicate creates,
  successful saves and byte-for-byte Unicode and CRLF round trips.
- A separate CLI probe exercised eight workspace commands without a
  provider. Duplicate creation and stale edit and delete requests failed,
  and the new revision allowed deletion. Assertions on the disk bytes
  passed. See `target/harness-reliability/h53-after.log`. Started all 18
  local stages as `h53-ci`.

### Integration through 13:18 UTC

- The provider selection merge `7b61964` passed all 14 hosted jobs.
  [#388](https://github.com/NefaroXX/Concerto/pull/388) passed 12/12 with
  no open review comments. Merged inspection and planning as `7bb6493` and
  verified the merge parents and the full tree. Started post-merge checks.
- Opened [#389](https://github.com/NefaroXX/Concerto/pull/389) for H50
  and H51 together at `0197256`. The separate implementation commits and
  both local verification runs cover a single workflow from interruption
  through safe publication of the terminal report.

### H53 verification

- Saved `e9f9554`. All 18 stages passed on 878 verified inputs. Counted
  6,317 passing tests, zero failures and 17 ignored, with 65 benchmark cases
  and 13 Python checks. Both supply-chain gates passed. All 68 H28 warnings
  matched the prior run.

## 2026-12-21 — H54, bounded reads and line ranges

- Added inclusive line selections to the normal and inspection filesystem
  schemas. Complete files have a 1 MiB limit. Page reads cap the source at
  8 MiB and the response at 400 whole lines and 64 KiB. Byte and line
  bounds are explicit. The raw revision covers the entire source. A page
  never enters the ordinary whole-file cache. Reads check both metadata
  and the actual byte count to bound files that grow during access.
- All 155 targeted checks passed. Coverage includes CRLF, multibyte text,
  limits, cancellation, staged changes, a fresh disk read and request
  isolation. A separate loopback CLI probe selected lines 34,816–34,817
  from a 1,168,918-byte, 35,817-line file. The provider saw the exact
  two lines, full hash and next position. Both neighboring markers were
  absent. The audit showed one allowed, completed read and no writes.
  See `target/harness-reliability/h54-after.log` and the full `h54-ci` run.

### Project trust investigation

- In a temporary home and project with two fictitious `.invalid` providers,
  ran `providers list --json` without credentials or network requests.
  The default changed from the user provider to a project-defined one
  when `.concerto.toml` appeared. The shared loader applied the project
  table automatically. Recorded `h57-before.log`. Prioritize this before
  integrating explicit file attachments.

### H54 verification

- Saved `f5bc727`. All 18 stages passed on 879 verified inputs. Counted
  6,320 passing tests, zero failures and 17 ignored, with 65 benchmark cases
  and 13 Python checks. Both supply-chain gates passed. Compared all 68
  duplicate-version warnings with H53 and found no changes.

### Integration through #389

- #388 passed all 14 post-merge jobs on `7bb6493`. Reviewed and merged
  #389 at `635c1cc` after all 12 PR jobs passed. Verified both parents and
  the exact reviewed tree. Started post-merge monitoring and opened #390
  for H52–H53 at `c100be7`.

## 2026-12-21 — H55, recursive search through the filesystem policy

- Added recursive literal and path search to the agent, inspection and
  provider-free CLI. A search uses the registered filesystem tool. Every
  listing and file read, including each scoped ignore file, passes through
  the executor with fresh authorization and an audit record. A refusal,
  approval timeout or cancellation stops the search.
- Reused the workspace `ignore` crate for nested rules, including parent
  rules for narrow searches. Bounded traversal, per-file bytes, aggregate
  content, output and directory listings. Do not scan incomplete listings
  because they can hide ignore rules. Expose incomplete results for
  non-text, oversized or unaddressable files and skipped links. Added
  provider-free `workspace read --lines` using H54.
- Initial focused run passed 148 tests. Added coverage for approval timeout,
  lossy file names and an oversized directory. The expanded run passed
  151. A loopback CLI request returned one matching line at line 2,
  column 3. Neither ignored nor out-of-scope markers reached the request.
  The SQLite audit contained both records for all seven authorizations
  (search, three listings and three reads). See `h55-after.log` and
  `h55-focused2.log` under `target/harness-reliability/`.

### H64 policy review for #391

- #390 passed all 14 post-merge checks on `11aaeb8` including macOS
  replacement job `156883156909`. #391 reached 12 successful jobs at
  `4fc5501`. Both macOS attempts had no runner. Mutation job
  `156867575141` exhausted its 1,800-second budget after 142 of 239
  cases. The partial report had 33 missed, 33 caught and 76 unviable.
  Held the merge.
- Reproduced all 239 locally with isolated incremental compilation and
  no debug symbols. The full run took 1,430 seconds and found 65 missed,
  81 caught and 93 unviable. See `mut391-a-report/gate-report.json`.
- Five new boundary tests failed on the initial source. A regex could
  collide with a path glob in the compiled map. An invalid deny pattern
  could fall through to allow. Missing path components followed by a
  parent step could leave a link unresolved. A cancelled ceiling request
  or rate acquisition could still proceed.
- `dcf662a` separates the indexes and rejects invalid rules. The path
  check resolves existing links on re-entry. The rate limiter distinguishes
  exhaustion from internal failures and checks cancellation first. Tests
  cover tool-specific permissions, audit effects, pattern nesting, time
  windows, accounting and rate limits. A single traversal replaces two
  independent pattern walks. One word scan handles network executable
  names. Keep the check for compound Git commands.
- Passed 568 core tests and four doctests with warnings denied. All
  targets passed core Clippy. All 21 mutation contract cases passed.
  See `h64-regress-before.log`, `h64-core-b.log`, `h64-lint-a.log`
  and `h64-contract.log` in `target/harness-reliability/`.
- `2c4f32f` applies the measured Cargo settings only to the pilot's
  private copy. No changes to target scope, timeouts, baseline, worker
  count, tests or pinned mutation tool. With `274e6eb` the six workflows
  use actions with supported Node runtimes. Verified action inputs and
  ran actionlint 1.7.12. The release workflow was checked statically.
- The first local workspace run caught a database lock warning. The second
  plain audit printed a registry timeout despite exiting zero. Rejected
  both results. Isolated the audit cache and seeded its public registry
  index. Both online scans then passed without warnings or errors. See
  `h64-audit-seeded.log`.

- Mutation testing also exposed a test that could wait forever under a
  paused clock when the limiter returned the wrong verdict. Reversing
  `remaining == 0` triggered a 300-second timeout. With `88d4b0d`, the
  same change failed at admission in 0.00 seconds. Restored and checked
  the original implementation. All 568 core tests, four doctests and
  Clippy passed. See `h64-guard-repro.log` and `h64-core-c2.log`.

- The second full mutation run on `274e6eb` finished with 133 caught,
  91 unviable, zero missed and the one timeout above. The gate correctly
  reported an inconclusive result. The original 1,800-second limit stays.
- Ran the 18 local stages again on `88d4b0d`. Verified 885 source and
  configuration inputs, 6,353 passing Rust tests, 17 ignored, zero failures,
  65 benchmark cases and 13 Python tests. Both online audits scanned 1,078
  packages against 1,667 advisories without diagnostics. The 68 duplicate
  warnings tracked under H28 matched H55 exactly. See `h64-ci3-results.json`.

- The complete pilot on `88d4b0d` passed in 1,210 seconds. Of 225
  mutations, 134 were caught and 91 could not compile. Zero missed, zero
  timeouts. See `mut391-c-report/gate-report.json`.

### Additional probes during the #391 rerun

- H65. The isolated provider sent a partial response with a length or
  filter stop, followed by a real usage frame. The CLI returned success.
  A truncated tool turn even caused a read and a second request. After
  correcting the provider decoder, a coordinator regression caught a
  planning failure that still showed no provider class and zero cost.
  Preserving the provider error and settled usage made all three CLI
  regressions pass. See `h65-stop-before.log`, `h65-stop-after.log`,
  `h65-cli-a.log` and `h65-cli-b.log`.
- H66. In a separate worktree, search and fork passed four store tests,
  two argument and display tests and two CLI tests. The SQL transaction
  rolled back a simulated failure on the second message. A loopback
  continuation of a five-message fork rejected an overwrite after an
  outside change. A fresh read allowed the intended update. The source
  still matched its original transcript. See `h66-gate-b.log`.
- H67. The same stale-write probe printed an explanation for a prose-only
  response after a real workspace conflict. Preserve the refusal in the
  run summary and distinguish successful calls from failed attempts.
  These follow-ups are separate from the #391 branch.

### H68, reliable CLI shutdown and portable search tests

- Investigated both failures on #391. On Linux the missing-session command
  printed a valid error and then aborted. A second isolated run reproduced a
  segmentation fault on invocation 1,713. The main thread was in OpenSSL
  process cleanup and another thread was still in libcrypto teardown.
- Initialize OpenSSL before SQLCipher in the Linux CLI. The existing
  rust-openssl binding requests no exit handler on OpenSSL 1.1.1b and newer.
  No package version changed. Explicitly close the primary session pool
  under the data lock and bound both pool and worker shutdown.
- The patched binary completed 3,000 missing-ID probes under allocator
  stress, 1,500 missing-active probes and 500 session listings. Require
  the actual exit code, valid output and a reusable store. An empty WAL
  occasionally remained after a normal exit, so its presence alone cannot
  identify a crash. A separate test holds a checked-out connection and
  checks that closing waits for it and stops new clients.
- On macOS, the original fixture failed at file creation with an illegal
  byte sequence. Exercise the replacement character and backslash on Unix
  and check both colliding directory entries together on Linux. The raw
  byte spelling must never open the other file.

- The local Linux run passed 6,356 workspace tests with 17 ignored,
  formatting, warnings-denied Clippy, both supply-chain checks, workspace,
  desktop, CLI and WASM builds, plus the launcher and cache probes.
  The macOS fixture still needs a native runner.

### H55 verification

- Saved `1bd0c01`. All 18 stages passed on 883 verified inputs. Counted
  6,331 passing tests, zero failures and 17 ignored, plus 65 benchmark
  cases and 13 Python checks. Both supply-chain gates passed. The direct
  core use of `ignore` changed no resolved versions. All 68 H28 warnings
  matched the H54 run.

## 2026-12-21 — H57, project configuration trust before attachments

- Closed the provider override demonstrated in `h57-before.log`. A project
  needs approval for its exact bytes and canonical directory before it can
  choose a route, change policy, enable extensions or raise limits. Added
  `workspace trust status`, `approve REVISION` and `revoke`. Only the
  user profile supplies grants. Covered inline TOML so global-only
  orchestration keys stay global. ADR-88 explains the compatibility change.
- Added a shared regular-file opener. Bound the single settings read and
  refuse links, directories and special files. Prevent generic settings
  writes from restoring stale grants. Keep approval records out of settings
  output. Check the current source and grants at interactive submission and
  again at the shared runtime. Preserve the active project, pending draft
  and session if switching fails.
- All 150 initial focused tests and the expanded set of 152 passed, including
  separate desktop and TUI switch regressions. Repeated the offline provider
  experiment. The project route was rejected before approval, accepted for
  the reviewed bytes, then rejected on a change. A stale digest failed.
  Revocation worked with a malformed project file and denied the original
  document after restoration. Removing it restored the user route. See
  `h57-after.log` and `h57-focused2.log` under `target/harness-reliability/`.

### GitHub runner status

- The first macOS job on #390 (`156821260350`) was cancelled without a
  runner or any test steps. The check annotations reported Apple Silicon
  runner capacity and failure to acquire a hosted runner. Kept the merge
  blocked pending a successful run of the same check.

### H57 full-suite corrections

- The first run stopped in the configuration tests. One additional case
  expected a project to raise a $1 cap to $2 without review. Retained the
  precedence assertion after approval. Added rejection before review and
  an allowed $0.50 limit that leaves the global $1 value intact. All 284
  configuration tests passed.
- The second run passed the Rust suite and stopped in the cache smoke test.
  Its synthetic project supplied unapproved prices. The smoke now checks
  that the CLI refuses those prices, verifies the isolated user profile
  and exact synthetic input, then grants only that fixture revision and
  performs all existing cost and coverage assertions. The standalone smoke
  passed. Started the complete `h57-ci3` rerun.

### Linked instruction file investigation

- With instruction loading explicitly enabled in a test profile, linked
  the isolated project's `AGENTS.md` to a synthetic marker in its parent.
  The read-only CLI sent that marker to the local test provider. No private
  file or external endpoint was involved. A separate regular file showed
  multibyte content counted in characters against a byte setting. See
  `target/harness-reliability/h58-before.log`. Prioritized H58 before H56.

### H57 verification

- Committed the implementation and regression tests as `fd40db3`.
  The final `h57-ci3` run passed all 18 stages. Rechecked 885 source and
  configuration inputs. Rust reported 6,345 passed, zero failed and 17
  ignored. All 65 benchmark smoke cases across nine targets and all 13
  Python tests passed.
- Rust and Clippy treated warnings as errors. Both supply-chain checks
  and the complete audit gate passed. Compared the 68 duplicate-version
  warnings with the H55 run and H28 tracking. No additions, removals or
  suppressions. The two new direct platform bindings were already in the
  lockfile. See ADR-88 for the operator procedure and its limits.

## 2026-12-21 — H58, instruction file scope and size limits

- Replaced unbounded reads with a regular-file check and one lookahead
  byte per source. Enforced a shared UTF-8 byte limit including headings,
  paths and truncation markers. A short source frees room for the other.
  The default is 32 KiB, capped at 1 MiB. Empty and missing files clear
  their own entries. A failed refresh preserves each usable source
  independently. No update reminder for a failed or partial project file.
- All 48 initial focused tests passed. The isolated read-only CLI included
  both instruction markers once, used 599 of 600 bytes, then refused the
  linked file without making another request. Work-mode regression tests
  check that valid global rules remain on the wire. See `h58-after.log`.
- Reproduced a separate path mismatch. A literal `~/rules/AGENTS.md`
  inside the checkout supplied the global instructions instead of the
  operator's home file (`h58-home-before.log`). Expanded the home path in
  the shared loader and rejected other relative paths. Updated the desktop
  labels and operator docs. Invalid file locations, budgets and reminder
  intervals cannot replace a valid saved profile.

### GitHub runner recovery

- Windows passed on #390. Retried only the unassigned macOS job on the
  same revision `c100be7`. Replacement job `156847034402` acquired a
  hosted runner and started executing the native checks.

### H58 follow-up verification

- The expanded focused build caught an obsolete boolean argument in a
  second desktop path-label caller. Corrected it and reran the expanded
  suite. All 64 tests passed. Repeated both loopback checks. The user home
  marker was present, the checkout marker was absent and the symlink and
  599-byte results held. See `h58-focused3.log`, `h58-home-after.log` and
  `h58-after2.log`.
- Post-merge CI on #389 (`635c1cc2`) passed 14/14. GitHub runs
  `50814583567`, `50814583588` and `50814583793` completed successfully.

- Implementation `7c60310` passed all 18 local stages in `h58-ci`.
  Rechecked 885 inputs and compared all 68 duplicate-version warnings
  with H57. No changes or suppressions. Rust passed 6,354 tests with
  zero failures and 17 ignored. All 65 benchmark smoke cases and 13
  Python tests passed. Both audit views and the desktop palette check
  passed with compiler warnings denied throughout.

## 2026-12-21 — H60, desktop profile scope and settings saves

Brought this forward while checking H57–H58. A user profile could receive
project provider settings from the desktop form despite the shared
configuration writer correctly rejecting a project-sourced profile.

- Applied the three initial regression tests alone to `c204d1f`. All
  three failed. The form prepared to save the project endpoint under
  the user's provider ID. An effective project override hid a new global
  provider on reload. Discard left a $4 spending limit blank, which
  would have removed the cap on a later save. See `h60-before.log`.
- Kept editable settings on the global profile through reload, navigation
  and discard. Chat uses the effective project. Retire obsolete discovery
  request IDs, check the endpoint and credential reference before sharing
  results and avoid refreshing the wrong endpoint from the global form.
- Restore the full saved form on discard. Preserve the applied theme,
  in-flight work and service handles. On save, validate numeric inputs
  before conversion. Serialize edits before clearing the ownership flags.
  Keep the approval timeout, report a failed write in the footer and
  retain correctable drafts. Apply shared runtime validation to profile
  saves and reject non-positive or non-finite spending limits.
- The three original cases passed after the fix, along with new coverage
  of failed writes and retries, bad input, hidden overrides, retained
  relationship edits, discovery responses and configuration round trips.
  All 342 focused tests passed in `h60-focused.log`.

### H60 verification

- `18e4706` passed all 18 local stages in `h60-ci`, including both
  standalone frontend builds, the launcher and cache smoke checks and
  four WASM targets. Rechecked 885 inputs. Rust reported 6,361 passed,
  zero failed and 17 ignored. The benchmark smoke suite passed all 65
  cases, and all 13 Python tests passed.
- Both supply-chain checks and complete audit validation passed. Compared
  all 68 duplicate-version warnings with H58. No differences or added
  exceptions. Compiler warnings remained fatal.

### GitHub integration

- The replacement native macOS job `156847034402` succeeded. Reviewed
  [#390](https://github.com/NefaroXX/Concerto/pull/390) with 12 passing
  checks and merged H52 and H53 into `dev` at `11aaeb8`. Verified both
  parents and exact tree equality. Watching post-merge CI.
- Opened [#391](https://github.com/NefaroXX/Concerto/pull/391) for the
  governed line reads and recursive search at `4fc5501`. H57, H58 and
  H60 are verified on topic branches behind that change.

## 2026-12-21 — H56, explicit project context for a single turn

- Added `run --file PATH[#L12-L23]` to work, inspection, plan and
  coordinator turns. Resolve all reads through the authorized executor,
  including its audit log. Reject invalid paths, duplicate selections,
  incomplete ranges, output collisions, binary files and excessive sizes.
  Limit each request to eight selections, 64 KiB of text and 96 KiB
  after encoding. Any failed selection blocks the entire submission.
- Keep untrusted data separate from the task, approval parser, checkpoint
  and durable conversation. Report the path, full content revision, byte
  count and line numbers. A model can still quote or act on the text.
- Fixed a moved path in the new coordinator test during compilation.
  All 49 focused tests passed in `h56-focused3.log`. The explicit
  denial test covers inspection, planning and work with automatic
  approvals, including the filesystem audit row in each mode.
- An isolated CLI and loopback provider received one 29-byte CRLF line
  and one 11-byte whole file exactly once. The marker was absent from
  stdout JSON, the report, progress stream, session files and the next
  resumed request. A missing file, short range, outside link, report
  collision and denied read produced no further provider requests
  (`h56-after2.log`).

### H56 verification

- `d9eff82` passed all 18 stages in `h56-ci`. Verified 886 source and
  configuration inputs. Rust reported 6,369 passed, zero failed and 17
  ignored. All 65 benchmark cases across nine targets and all 13 Python
  tests passed. Both standalone frontends, the workspace, launcher,
  cache checks and four WASM builds passed.
- Denied compiler and Clippy warnings. Both supply-chain gates and the
  complete audit check passed. Compared the 68 duplicate-version
  diagnostics with H60 and found no changes. No exception was added.

## 2026-12-21 — H59, interactive inspection and session restoration

- Added `/ask`, `/read-only` and `/plan` to both frontends through the
  shared conversation controller. Restrict the selected provider, tool
  registry and service construction before running a turn. Keep the
  checkpoint untouched. Queued follow-ups and recovered drafts retain
  the restriction. Refuse mode changes while busy.
- Match credential readiness to the provider factory, including a real
  environment lookup. Inspection skips specialist preflight. Tests use
  an isolated Linux child process, temporary SQLite store and loopback
  listener with an unusable specialist. Check the same session, three
  actual requests, tools, mode, plan guidance and checkpoint retention.
- Fixed a Rust ownership error in preparation. The first 77 focused
  tests passed, but a real pseudo-terminal exposed a separate startup
  side effect. After adding a cursor-position reply to the PTY driver,
  `h59-tty2.log` found a new `.git`. A follow-up check found it before
  the first keystroke (`h59-start-before.log`). The startup regression
  test independently failed at that assertion (`h59-startup-before.log`).
- Terminal startup now validates and loads an active selection without
  creating a session or starting Git. A supplied session manager cannot
  re-enable initialization when disabled by the effective settings.
  The same PTY check in `h59-start-after.log` found an empty project on
  startup and after both messages, only the filesystem tool, the expected
  prior question on the second request and exit status zero. All 84
  focused tests passed in `h59-focused3.log`.

### GitHub checks in progress

- macOS jobs `156867444231` on the #390 merge and `156867573215` on
  #391 were both cancelled without a runner or steps. Both annotations
  report macOS arm64 capacity and no assigned runner. Retried only the
  PR job after its native siblings passed. Its replacement is
  `156880942078`. The merge remains gated on the actual results.

### H59 verification

- `8405d0c` passed all 18 stages in `h59-ci`. Rechecked 886 inputs.
  Rust reported 6,374 passed, zero failed and 17 ignored. All 65
  benchmark cases and all 13 Python tests passed. Checked both single
  frontend builds, the workspace, four WASM guests, startup, launcher,
  cache and palette checks.
- Both supply-chain gates and complete audit validation passed. All
  68 duplicate-version diagnostics matched H56. Compiler warnings were
  denied. Checked SQLCipher rejection output against the passing
  wrong-key tests.
- Retried only the unassigned macOS job on the #390 merge after its
  Windows and Linux siblings passed. Job `156883156909` acquired a
  runner. Both #390 and #391 still require final macOS results.

### Spending-control investigation

- A local mock provider reported 5,000 input and 500 output tokens.
  With a $0.01 cap, estimated session usage reached $0.0175. Four
  additional requests were sent while resuming in read-only, plan
  and normal work modes. A fresh ordinary work turn also paid for
  an unnecessary second response in the simulation. No live service
  or credentials were used. See `h63-budget-before.log`. Prioritize
  admission, settlement and regression coverage for this path.

## 2026-12-21 — H63, session spending at request boundaries

- Added three headless regressions and observed all three fail in
  `h63-before.log`. They exercise a resumed session, a paid response
  before a correction, and an unaffordable first request.
- Single-agent work and inspection share the policy tracker's balance.
  Charge every completed model turn before deciding on another call,
  including repairs. Check the coordinator's live balance before its
  next decision. A capped request can reduce its output allowance.
- Recheck saved session cost before dispatch. Preserve the session ID
  and completed usage on refusal. Reject invalid limits and multiplier
  overflow. Document the default 3× multi-agent limit, estimates, and
  the remaining risk of unreported charges and concurrent sessions.
- All 113 focused tests passed. The loopback server saw a 906-token
  request limit, then reported $0.0175 in estimated usage. It received
  zero further requests across four resumes at a $0.01 limit and a
  separate unaffordable fresh run. Each refusal returned exit 4 with
  zero new spend. See `h63-focused2.log` and `h63-limit-after2.log`.

### Integration hold on #391

- GitHub mutation job `156867575141` reached the 1,800-second limit.
  Its partial artifact recorded 142 of 239 cases, with 33 missed, 33
  caught and 76 that could not compile. The replacement macOS job
  also failed to acquire a runner. The other 12 checks passed.
- Hold the merge while reproducing the policy cases and measuring an
  isolated incremental build with debug symbols disabled. Keep the
  one-worker contract, tool pin, target selection, full tests and budget.

### H63 verification

- `0ef0111` passed `h63-ci2`, all 18 stages with the same 887
  executable and configuration inputs verified. Rust reported 6,382
  passed, zero failed and 17 ignored. Ran the ignored fan-out stress
  case separately and it passed. All 65 benchmark cases and 13 Python
  tests passed. The workspace, CLI, desktop and four WASM builds passed
  alongside launcher, cache, startup and palette checks.
- The first full run exposed a loss of evidence in two long coordinator
  scenarios. New spending events filled their 256-slot live broadcast
  channel before the tests read it. The collectors now use bounded
  recorder subscriptions and assert zero drops before inspecting the
  events. The expected six guard events remain required. Focused rerun
  passed 140 tests, then the full battery passed. See
  `h63-ci-test.log`, `h63-focused3.log` and `h63-stress.log`.
- Rust compiler warnings were denied and Clippy passed. Both supply-chain
  checks and complete audit validation passed. The 68 duplicate-version
  diagnostics matched H59 exactly. The #390 merge now has 14 successful
  jobs including the replacement macOS job.
- The H65 loopback probe identified a separate issue with response
  limits. A reply marked as truncated or filtered returned success.
  A truncated reply with a complete-looking read caused a tool attempt
  and an extra request. Preserve costs while preventing both effects
  before integrating the spending changes. See `h65-stop-before.log`.

## 2026-12-21 — H65–H70, coding, testing and recovery

- H68 completed all 18 Linux stages, including 65 benchmark smoke cases
  and 13 Python tests. Pushed the shutdown and search fixture fixes to
  #391 at `d651f8f`. The updated topic builds on those fixes, the reviewed
  profiles at `1613987` and the earlier attachment, inspection and spending
  work. Integrated the H65 and H66 candidates in an isolated worktree.
- H65. Defer tool batches until the provider's terminal verdict. Reject
  explicit incomplete responses, malformed stop codes and contradictory
  late filters. Preserve usage across failure, including coordinator
  dispatch. A logged diagnostic initially lost its parse location.
  Keep the location while omitting the payload excerpt. The rerun passed
  637 provider tests with one ignored.
- H66. Search visible message text in a project. Copy provider history
  transactionally up to an inclusive message number. A failed insert
  midway through a copy left no session behind. Four store tests covered
  rollback, scoping, sequence gaps, paging and independent pruning.
- H67. The old stale-write output claimed zero calls. Attempt counts now
  include failures, while action requirements count successes. A partial
  run retains earlier edits, checks and tool events. All 160 focused
  agent-loop tests passed. The CLI reported the conflict and blocked a
  stale overwrite in a fork. A fresh read and write passed the project
  test and left the source conversation unchanged.
- H69. Added regex, Unicode case folding, file globs and adjustable
  result caps to governed searches. The focused filesystem suite passed
  11 tests. CLI tests cover ignored files, invalid patterns, Unicode
  columns and the next request's actual context.
- H70. Added compact verification records to headless JSON and reports.
  A real Makefile check failed on an incorrect edit. A second process
  resumed, repaired that edit, preserved an outside change and passed the
  same test. A zero exit with truncated output stayed blocked. After
  SIGKILL, the original session retained exactly one tool result and a
  fork ending at the preceding call received a request-only unknown
  outcome. Neither continuation reapplied the edit.
- The final focused Linux rerun passed 43 CLI history cases and 16
  settings commands. Inference used isolated loopback endpoints. These
  results cover orchestration, side effects and recovery, without measuring
  hosted model quality, latency or real billing.

### H70 integration and verification

- The first full integration run exposed a changed ledger order. The
  Python file check followed the project result and consumers expected
  the file check first. Restore the order while keeping an early snapshot
  during the sweep. The original regression passes.
- Added a real offline Rust package to the loopback workflow. Search,
  read and exact edit produced code that compiled and failed an
  integration test. The process returned blocked. Resume read the latest
  bytes, kept an outside edit and passed the same test. A separate
  direct Cargo invocation confirmed the result in the manual probe.
- On Linux with Rust 1.96.0, compared 894 repository inputs with the
  isolated build. All 18 stages passed. The final workspace rerun
  including the Rust fixture passed 6,448 tests with zero failed and
  17 ignored. This includes 44 headless process tests. Formatting,
  warnings-denied Clippy, all frontend builds, launcher checks, the
  cache smoke test, four WASM plugins, 65 benchmark smoke cases, the
  desktop palette check and 13 Python tests passed. Both supply-chain
  gates passed with the same 68 duplicate-version warnings as #391.
- Four ignored tests passed separately. Ran the large cyclic fan-out,
  both real BGE-small embedding tests and the released coverage check.
  Verified the release archive digests for cargo-llvm-cov 0.9.1 and
  cargo-tarpaulin 0.37.5 before running the latter fixture.
- All 16 checks on #391 passed. Its mutation pilot caught 134 changes,
  with 91 unviable, no misses and no timeouts. Merged into dev at
  `11c3ec1`. The native write-version checks passed on Linux, macOS
  and Windows. This platform result applies to #391.

### H71 agent scheduling and ownership

- #392 merged at `b597de8`. The PR and post-merge checks passed.
- [Collaboration delivery plan](agent-collaboration-plan.md) records the
  work order and acceptance criteria. Graph workers now release dependents
  on settlement. Each active specialist owns one history stream. Writers
  reserve declared artifact paths, including ancestor paths, and an unknown
  write set excludes other writers. These reservations coordinate tasks.
  The policy engine and write gate still govern actual tool calls.
- Admission respects remaining dispatch capacity. Failure drains siblings
  before a possible takeover. Cancellation, pending steering and terminal
  errors stop admission while already-started work settles. Restoring a
  checkpoint resets interrupted workers to pending.
- Orchestrator library tests passed 2,013 with one ignored. A notification
  fixture makes one root wait for another root's dependent. A three-root
  test with a single dispatch checks the restored queue. Path tests cover
  owner, ancestor, absolute, relative and uncertain claims.

### H72 independent checks

- With the existing strict gate enabled, changed multi-agent work now
  schedules a final review and test run from distinct non-writing peers.
  This includes coordinator-decided work that actually changed files.
  Eligibility follows the configured stage kinds and coverage. A review
  requires a structured pass without major or critical findings. The
  validator must supply current project test evidence from the native
  verification ledger. Neither check can use a timeline reuse result.
- Missing participants, rejected review, stale evidence or a workspace
  change during checks hold completion. Feedback is attached to the
  author's continuation. The guarantee concerns distinct agent identities,
  which can share an underlying provider or model.
- The orchestrator library passed 2,015 tests with one ignored. The new
  Unix Makefile fixture exercised a passing check, rejected review and
  stale check. The configured gate stays opt-in.

### H73 peer communication

- Added session migration 046 for run-scoped advisory mail. Registered
  model-driven specialists can send a note, support or objection to a
  specific peer. The latest eight messages are injected at dispatch and
  peers can page back during execution. Opposing positions by different
  senders on the same topic are marked contested.
- The runtime supplies sender, task, run and session. Notes are separate
  from evidence, approvals and model usage. Duplicate messages from the
  same task are suppressed. Each recipient can receive 128 notes per run.
- Orchestrator library tests passed 2,016 with one ignored. The file-backed
  SQLite fixture closed and reopened the database, then checked conflict
  flags, recipient, run and session isolation, forged sender rejection,
  prompt escaping, cancellation, quota, pagination and session deletion.

### H74 supervised assignments

- Removed the early broadcast of one root objective to all child processes.
  Supervision runs freeform execution assignments under the same coordinator
  that owns the graph, policy decisions, checks, budget and completion.
  Planning, structured agents, native validators and explicit provider
  rebuilds remain in process. A missing worker binary or a provider that
  cannot be reconstructed produces a warning and uses the local runner.
- A private assignment file carries the scope, original task ID, session,
  dependencies, handoffs and peer inbox. The parent restricts IPC tool
  discovery and execution to the assignment. Children can send and refresh
  peer notes through the parent. The parent checks the result ID and
  requires a bounded result file even on a clean child exit. The child
  cannot supply the final verification ledger.
- The runner harvests raw child turns and usage before cancellation returns.
  Child crash replay is disabled on this path. The coordinator owns recovery.
  IPC handlers drain before the supervisor writes its shutdown checkpoint.
- The orchestrator suite passed 2,126 tests with three ignored before the
  final handler-drain edit. The real worker integration exercised a gated
  write with the assigned task and session IDs. The offline CLI comparison
  after the edit confirmed exact edits, independent checks and message
  delivery across the process boundary. Full workspace checks follow.

### H75 coordinator scheduling and coverage

- A standalone `declare_obligations` call can release a graph with
  `schedule: true`. Omitting `after` still chains work. Explicit `after: []`
  creates an independent root. Invalid edges, malformed artifact lists
  and duplicate open assignments fail before graph mutation.
- With `flexible_owner: true` a busy owner's work may move to a free
  specialist at declaration time. Coverage, effective permissions, output
  mode and validation behavior must match. Every graph dispatch checks
  policy against the actual owner. An unwired coordinator fails closed.
- An existing replan fixture omitted the policy engine. It now explicitly
  allows its mock assignments. A separate denial test verifies that no
  specialist runs without authorization. The orchestrator library passed
  2,019 tests with one ignored. Warnings-denied orchestrator Clippy and
  workspace formatting passed.

### H76 offline team comparison

The Linux build job runs `scripts/collaboration-benchmark.py` on workspace
binaries. All eight cases passed locally. Each team reviewer received the
writer's note and read the corrected source. All four stale edits produced
the expected tool rejection before a reread and successful correction.
Every run preserved the unrelated line and passed a separate offline Cargo
test covering negative, zero and positive inputs. Ruff checks passed.

| Execution path | Clean requests | Stale requests | Clean / stale synthetic tokens |
|---|---:|---:|---:|
| Solo | 3 | 5 | 39 / 65 |
| Direct team | 8 | 10 | 104 / 130 |
| Scheduled team | 7 | 9 | 91 / 117 |
| Supervised team | 8 | 10 | 104 / 130 |

The fixture exercises real workers, tool calls and tests with scripted
provider responses. The request counts describe this one task. Live model
quality, latency and spend need separate measurement.

### H77 supervised verification failures

The first full workspace pass completed with 6,457 passed and 17 ignored.
Six additional offline controls confirmed that all three team paths held
completion on rejected review and on failing tests. They also exposed an
inaccurate diagnosis. The supervisor described a failed child test as an
interruption.

The child now reports a verification failure flag derived from structured
runtime results. The parent records a verification failure in the specialist
continuation. The flag grants no positive verification credit. Earlier
results without the flag keep the conservative partial behavior.
The Linux CI comparison now requires all eight successful repairs and all
six correctly blocked controls, including the supervised failure reason.

After the correction, all 14 offline cases, 2,019 active orchestrator
library tests, five worker-process integration tests and workspace Clippy
passed locally. One orchestrator library test was ignored.

### H78 migration-aware cached builds

The full workspace build reused an older sessions library. All six positive
team cases produced the right edit and passed Cargo tests, but none delivered
the peer note. Inspecting the fixture database showed that `agent_mail`
was absent. The focused inbox test had embedded a separate copy of the SQL
files and missed the discrepancy.

- Track the migration directories in Cargo for sessions, memory and the
  orchestrator test and benchmark fixtures. The inbox regression now creates
  its database through the production session store.
- Using the same build cache, all 14 CLI cases passed and the database showed
  version 46 and the delivered note. The file-backed inbox test also passed.
- An isolated Cargo fixture confirmed that adding a session migration
  rebuilt sessions and orchestrator, adding a memory migration rebuilt
  memory, and unchanged rebuilds compiled no libraries.

### H79 provider write identity across restarts

- Reproduced a supervised repair that failed because the provider issued
  `call_3` for two different edits on opposite sides of a restart. The
  second write received a replay marker, which the tool adapter then
  tried to interpret as a fresh tool result.
- Runtime gates now bind provider calls to the session, actor, tool and
  normalized arguments. An exact retry still executes at most once.
  Legacy decisions remain protected. Both adapters report ambiguous
  outcomes explicitly so the next agent can inspect the workspace.
- The orchestrator library passed 2,022 tests with one ignored. New cases
  cover restart, corrected arguments, distinct actors and sessions,
  mismatched sessions and a pre-upgrade decision. The supervised
  continuation passed the overflow test with the reused provider ID.

### H80 continuation accounting and author retention

- A blocked direct team used 80 input tokens before restart and 60 after
  it. The resumed report showed 140 and each session accounting table
  recorded 220 in total. Keep historical metrics in checkpoint snapshots
  and start a new settlement ledger on each invocation. The same scenario
  now reports 60 new tokens and 140 total in each table. Existing stored
  records are untouched.
- Preserve the original writer's files when a supervised assignment
  continues with read-only inspection. Repeating a rejected review
  previously left the supervised graph without a writer to resume.
  Shared specialist logic restores only that task's files. The final
  report keeps each artifact once in first-observed order.
- The orchestrator library passed 2,022 tests with one ignored. Workspace
  Clippy passed with warnings denied. Focused checks covered the error
  settlement mirror, cumulative progress and duplicate artifact spellings.

### H81 cross-process recovery comparison

- Extended the offline Linux comparison to 23 CLI launches across 14
  cases. All eight ordinary and stale edits passed. In all three team
  modes a rejected review survived a second rejection before completion.
  A separate test failure required a real correction for integer overflow.
- Each new process received the same session ID and `Continue`. The provider
  fixture learned the task ID from the coordinator prompt. The test checked
  the persisted task and run IDs, checkpoint sequence, per-invocation and
  cumulative tokens, costs, reviewer reads, final source and independent
  Cargo results. All six continuations cleared their checkpoints on success.
- Two consecutive local comparison runs passed. Ruff checks passed.
  These are scripted model responses with real tools and processes.

### H82 supervised process test shutdown

- One local workspace run aborted in the allocator after all five supervised
  process tests reported success. The original binary exited cleanly on
  eight repeats. The cause remains unconfirmed.
- Explicitly close each whiteboard pool while the test runtime and database
  directory are still available. The package and workspace test binaries
  each exited cleanly on eight repeat runs after the change.
- Workspace tests passed with 6,460 passed and 17 ignored. Formatting and
  warnings-denied Clippy passed.

### H83 native command repair

- A live NIM run submitted `cargo test --offline` as one executable.
  The agent retried different spellings. Added a concrete example to the
  tool definition and its failed lookup response. Literal paths resolve
  first, and no command line is parsed or run on the model's behalf.
- In the disposable live workspace, the compiler linker and a disk-backed
  temporary directory also needed to be available for Cargo and rustdoc.
  Reproduced both setup errors offline and corrected the fixture. No
  production shell environment permissions changed.
- The offline CLI test received the correction, submitted a new tool call
  and saw the project's named test pass. The next live attempt ran Cargo
  successfully, then timed out waiting for a separate verification call.

### H84 nested project verification

- A live solo run completed its edit and Cargo command, then stalled in
  `verify_run`. An offline replay returned a timeout record at 1,800 ms
  while the final automatic sweep passed. The service was waiting for
  its own per-agent execution permit.
- Bound verification requests separately while keeping nested native
  commands under the existing execution limit. The same local probe
  returned a passing Cargo record in 245 ms. The offline comparison
  requires that record in the actual tool response.
- A subsequent live solo run completed in 28 seconds with a passing
  runtime check and independent test run. Live model choices vary. The
  deterministic replay specifically exercises the nested call.

### H85 coordinator inspection and live checks

- A successful team run listed the unchanged test file and manifest.
  Reproduced offline by reading the test file before delegation. Only
  filesystem observations are excluded. An unfamiliar tool that returns
  an output path still receives the existing write attribution.
- The direct, scheduled and supervised comparisons now inspect the test
  before delegating and require the final report to list only `src/lib.rs`.
- For the live check, the CLI used the NVIDIA NIM provider with
  `nvidia/nemotron-3.5-lightning-30b-a3b` on disposable copies of the
  benchmark project. The prompt requested the increment fix, preservation
  of the comment and tests, and offline Cargo verification. The team
  prompt also requested implementation and independent review.
- The final team run completed in 99 seconds. It returned exactly the target
  source, preserved the original test bytes and reported only the source
  file. Both the runtime check and a separate offline Cargo invocation
  passed. Recording completed and no checkpoint remained. The team used
  208,546 input and 4,722 output tokens across 18 provider requests. This
  small fixture demonstrates a working path. It provides no general success
  rate or model comparison.

### H86 native command test portability

- The first macOS run refused the runner's Cargo command under
  `shell_interpreter_disabled`. The argument test assumed a native
  executable on PATH. It now checks the current test executable, including
  the canonical path recorded in policy facts.
- Added a separate script-wrapper denial test. All seven native process
  tests passed locally with a shell wrapper first on PATH. The offline
  Rust project still executes real Cargo. Production policy is unchanged.

### H87 reviewer access and request size

- Replaying the saved clean team requests from `1702061` exposed an invalid
  fixture assumption. The reviewer called `filesystem` without seeing its
  definition. The loopback provider now checks scripted calls against each
  request, including continuation after a rejection.
- The standard reviewer gets a read-only view of the registered filesystem
  under the run's policy. Tests cover inspection, denied edits, the parent's
  retained write authority and disabled reads. Read-cache policy probes
  leave audit and call limits unchanged.
- Kept the coordinator and writer tools, ordered registry definitions by
  name, and shortened generated documentation sent to models. For nine
  clean team requests the compact JSON bodies fell from 274,483 to 251,230
  bytes. Tool definitions fell from 183,135 to 159,855 bytes including the
  newly advertised reviewer filesystem. No live token savings were measured.

### H88 published crate repair

- Added solo and team runs on checksum-verified `heck` 0.5.0 using a seeded
  Unicode regression. The upstream test passes before injection and fails
  after it. Grading the broken copy failed ten unit tests.
- Both scripted runs restored the release source. Fresh builds each passed
  111 upstream unit tests, 16 documentation tests and one additional test
  covering accented letters, Japanese, Cyrillic and an acronym boundary.
  The independent grader also accepts other passing fixes to the same file.
- The Linux comparison now covers 17 scenarios across 26 CLI processes.
  The scripted provider supplies the patch. A live trial can use the
  [same preparation and grading steps](agent-collaboration-plan.md#live-comparison)
  without giving the model a reference patch.

### H89 interactive conversation stack usage

- Two desktop sessions ended after the coordinator chose execution. Neither
  session contained a completed provider turn or a terminal recording event.
  The headless CLI ran the same prompt successfully. A debug build of the
  interactive controller on a 2 MiB Tokio worker aborted with a stack
  overflow before the loopback endpoint received a request.
- Box the inspection and execution futures at the persistent session boundary,
  and the team runner and coordinator at their call sites. The enclosing
  conversation future in the local debug probe shrank from 72,752 to 21,056
  bytes. These are future sizes, not measurements of total stack use. The
  original task still polls the futures and owns their cancellation.
- The new Linux test runs the real controller in an isolated child process
  with a 2 MiB worker. It uses a loopback OpenCode adapter, an empty project,
  memory enabled and a scripted specialist assignment. It requires a
  provider request, delegation, a return to the coordinator, a complete
  recording and conversation settlement.
- A virtual X11 display exercised the rebuilt desktop window with an empty
  project, a short prompt and a follow-up in the same session. Both responses
  rendered and both recorder completion events persisted for each turn.
  This exercises local application behavior without a live provider.
- Repeated the UI probe with the original Linux dev artifact at `a42a378`.
  It aborted on a Tokio worker before contacting the provider. The same
  artifact completed both turns with `RUST_MIN_STACK=8388608`. The rebuilt
  desktop used the default stack. The downloaded artifact required a newer
  glibc than the test host, so the probe launched it with a private loader
  and library directory. No system libraries were replaced.
