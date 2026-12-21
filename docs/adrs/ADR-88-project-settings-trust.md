# ADR-88 — Project settings trust

Accepted on 2026-12-21. Applies to the settings loader, workspace
commands, desktop, TUI and shared agent runtime.

## Problem

A checkout could change the destination of the first prompt by including
provider configuration in `.concerto.toml`. The shared loader merged this
document automatically. Project rules could also affect tool policy,
extension activation, instruction sources or the cost of a run. Selecting
a folder or consenting to a project root gives no evidence that the
operator reviewed these settings.

## Decision

Load and inspect the exact same project bytes. Require a regular UTF-8
document up to 2 MiB. Strip global-only orchestration keys from the merge,
including inline tables. The trust digest covers the original bytes,
including ignored keys and comments. Never reread a path between checking
the digest and merging the document.

Only a limited set of project keys applies without review. They cover the
current schema version, known display and context preferences, turning
memory off, and positive spending or concurrency limits at or below the
operator's limits. Global shell policy and profile settings always win.
Unknown settings need review. Reject a project that supplies a grant table.

For guarded settings, require a user-global entry binding the canonical
directory to the BLAKE3 digest of the file. The operator can inspect the
guarded section names without loading the project into a runtime, approve a
specific digest, or revoke even if the current document no longer parses.
A stale approval request fails. A change to the document invalidates the
match. Restoring the reviewed bytes matches again unless the operator
replaced or revoked the grant. A grant applies to that directory even if
someone replaces the repository there with another copy of the same file.

Generic settings edits use the user configuration lock across read, edit,
validation and publication. They cannot change approvals. Whole-profile
saves reject stale grants and settings loaded from a project. Settings
inspection omits the grant table to avoid disclosing unrelated paths.

ADR-57 allows a frontend to retain the last good display while files are
being edited. Before accepting new work or a follow-up, compare the cached
project source with the current file and the current user grant. A follow-up
also requires the original settings revision. Repeat the check at the
persistent runner before session preparation. A failed switch leaves the
current project, session and draft in place. A client can keep displaying
old settings while the operator repairs or reviews the document.

## Boundaries

Operators must still review executable references and remote destinations.
A grant pins one document. It cannot pin those resources, isolate processes
running with the user's permissions, interrupt an existing run or retract
data already disclosed to a provider. Approval of settings is separate
from file policy and from the normal approval of a proposed tool action.

## Verification

The H57 work log covers a synthetic checkout with two fictitious providers.
The tests exercise review, exact-byte changes, revocation, canonical roots,
link refusal, profile preservation, spending controls, inline TOML,
project switches and stale follow-ups. See
[the operator procedure](../cli-settings.md#project-settings-and-trust).
