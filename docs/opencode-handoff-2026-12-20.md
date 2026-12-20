# OpenCode handoff for Concerto

Start with the [work log](harness-reliability-work-log.md) and the current
`origin/dev` head. The lead developer owns review, approval, merge decisions
and continuation. Use topic PRs into `dev`, keep `main` protected and never
force-push shared branches.

## December 20 checkpoint

The current checkout is `/home/sol/Projects/Concerto`. H42 is on
`fix/december-security-gates`, based on `bf99155`. To check integration
after this snapshot, look up the [H42 pull request](https://github.com/NefaroXX/Concerto/pulls?q=is%3Apr+head%3Afix%2Fdecember-security-gates)
and verify the workflows for its merge SHA. If merged, resume from updated
`dev`. If open, check all twelve jobs on the current PR head before merging,
then inspect CI, native Linux/macOS/Windows checks and dev binary builds.

A December 20 scan rejected two vulnerable packages and two yanked releases.
The patch requires Wasmtime 36.0.25 on the 36 LTS line and serde_json 1.0.157.
It replaces the yanked font parser and pin-project-lite releases. The updated
parser made a field private, so the desktop build also needs ab_glyph 0.2.33.
Only versions and checksums changed for 33 lock entries. The sandbox features,
disabled memory64 setting and advisory policy are unchanged.

All [18 local stages](verification/2026-12-20-security-local.json) passed.
The workspace suite had 6,250 passes, zero failures and 17 ignored tests.
The nine benchmark targets ran 65 smoke cases successfully. The local run
uses `target/harness-reliability/december-security-ci-*` for logs, input hashes
and results. If recovering an interrupted run, check for an active process
and compare the input hashes before reusing a result. The local driver skips
steps that previously passed, even if sources have changed.

## Earlier work and remaining limits

[PR #381](https://github.com/NefaroXX/Concerto/pull/381) integrated H01–H41
and review follow-ups R1–R6 as `bf1c23c`. [PR #382](https://github.com/NefaroXX/Concerto/pull/382)
integrated the review evidence as `bf99155`. Both passed post-merge checks.
The [round-two verification](reviews/2026-11-29-harness-verification.md)
covers repair costs, retry isolation and recorder failures.

- Recording integrity covers the event log and display transcript. Provider
  history, spend and policy audit writes have separate failure paths. Missing
  recorder health means unknown.
- A supervised child can lose history if it crashes before flushing. Concurrent
  in-process agents with the same role share history. Replay is limited to 512
  messages while stored rows can continue growing.
- H14 has bounded retries and a specific checkpoint refusal. The original
  intermittent pool-open failure remains unreproduced.
- H28 tracks 68 duplicate-version warnings. The extra family since the original
  count of 67 is `constant_time_eq`. The requirements of blake3 and zip differ.

## Local verification

Use the pinned toolchain, `TMPDIR=/var/tmp`, `CARGO_INCREMENTAL=0`,
`RUSTFLAGS="-D warnings"` and `CONCERTO_TEST_MODE=1`. Build in the repository's
disk-backed `target/`. This run used locked Cargo builds with `-j1`. Keep both
cargo-deny and the complete cargo-audit check, which also detects incomplete
registry lookups. Keep the work log current as findings are resolved.

Preserve the older worktrees. The r5 checkout contains the merged recording
work. The h40 checkout retains `88020d0` after the remote branch was rewound.
Switching between worktrees with a shared target previously reused stale
artifacts. Use an isolated disk-backed target if switching checkouts.
