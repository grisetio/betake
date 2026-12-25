# Records

## Every recorded field has a consumer (2026-10-31)

Records exist to make betake better, so every recorded field has a named consumer, such as a benchmark, a regression test, solver training or the detection report, and a field nothing uses is not collected. Raw records roll up into long-lived daily summaries so that the product's evolution stays measurable after the detail expires.

What counts as a consumer (2026-11-20, user): for raw event records, `betake logs` showing a column to diagnose a failure counts as its consumer, because an agent reads the cause, status and state change there to choose its next command, and raw records are short-lived and stay on this machine. Daily summaries, which are long-lived, and the upload list keep the strict rule: a field needs a named use, such as a filter, a grouping, a benchmark or the detection report, and being visible is not one. The strict rule for raw records too was rejected, because it would drop most of what agents read to diagnose a failure.

## What pages and the user say is not recorded (2026-10-31)

A page's content is more sensitive than any single secret and other people's messages are theirs, so the journal, usage records and their exports leave out what a page or the user says. A diagnostics capture is the exception: it is started explicitly for one failure, and its artifact holds that page's data, stays on this machine readable only by the user, and expires.

Exception for design sessions (2026-11-15, user): the timeline of a design session holds the user's actions on lab tabs, including what they type, because the agent works from the user's steps. It covers lab tabs only, is held in session memory only, and never records password fields ([design sessions](direction.md#design-sessions-2026-11-15-user)).

## Directions not yet built (2026-10-31)

- A challenge, cropped to its widget, is kept with its family, the answer given, the outcome and the solver's version as a long-lived local library, because puzzles rarely carry personal data and the library grows in value.
- With the user's opt-in, pointer paths during handoffs are recorded to model the user's own motion.
- The user can delete records for a site or a time range without touching the profile.
- Anything leaving the machine, including into an issue, first passes a review that shows exactly what is included.

## Usage rollups are not sent yet (2026-11-12, user)

betake has one known installation, so any payload would be attributable to its sender whatever it held, and no minimum count or relay changes that ([usage telemetry study](../research/usage-telemetry-prior-art-2026-11.md)). Sending opens only when all three hold:

1. betake is distributed to people other than its author, through a public repository, a release channel or another install route.
2. The study's uniqueness test passes on at least a week of real exportable rollups, after whatever coarsening it requires.
3. Evidence from outside telemetry, such as release downloads, shows enough weekly-active installations for each row the consumers need to be shared by many senders: about 1,000, until the uniqueness test supplies measured shares.

## Terms for sending usage rollups (2026-11-12, user)

The user agreed these terms; #464 marks which details were settled from the study's evidence and why. For these payloads they replace the review that anything else leaving the machine passes.

- Only what could appear in a public dataset is sent. Domains never leave the machine.
- Sending is off by default, one command turns it on or off, and setup offers it once. Only periods that begin after opting in are sent.
- A payload holds only rollups typed exportable and named in an upload list kept in the repository. Changing the list needs a decision recorded here. Each entry names its consumer, among skill prose evaluation, the post-handoff and download rules and benchmark priorities, and the decision it informs, and is removed when it has informed no change.
- The betake version and skill hash take only released values, because a locally edited skill has a hash nobody else shares.
- Each payload counts once towards a row, as a presence flag or a capped bucket, so that counts measure senders rather than activity. The uniqueness test sets whether a period is a day or a week. No per-bucket minimum applies to a payload; summaries derived from the dataset show no row with fewer than 10 senders.
- No payload carries an identifier or any field that links it to the next, so what is sent cannot be deleted or withdrawn, and turning sending off stops future payloads only. The user is told both when opting in.
- Every payload is kept in a local log exactly as sent. The user sees what was sent and what the next send holds whenever they ask, and is never shown it unasked.
- The receiver is a public dataset run by the project, on a host chosen when sending opens, or nothing is sent. It accepts only payloads that match the upload list, publishes them as received, and keeps no address or other transport record. Published data stays public for good, and the opt-in says so.
- A payload travels only through a relay run by someone other than the receiver, such as Oblivious HTTP. Without one nothing is sent, and sending directly would need a new decision. Send times are randomised within the period, because timing is outside what a relay hides.

## The Rust journal's SQLite binding (2026-11-20, #636)

The Rust journal keeps the journal file and schema, so fixture files under `fixtures/journal/` replay cleanly against the SQLite store. It uses rusqlite with the SQLite it bundles, built and linked statically, because the binary then carries one known SQLite whatever the machine has, and the binding keeps `unsafe` out of this repository. Rejected: the system SQLite, because its version and build options differ between machines; sqlx, because it adds an asynchronous pool layer for an embedded database the broker uses sequentially.

The crate is synchronous. The broker appends directly on its single-threaded runtime (`crates/betake-broker/src/recorder.rs`), preserving row order and the exact moment the failure latch trips (see [The journal is written on the runtime thread](rewrite.md#the-journal-is-written-on-the-runtime-thread-2026-11-20-orchestrator-under-552)).

## The timestamp index keeps the journal's schema version (2026-12-25)

Opening a journal adds the index on `timestamp_us` when it is missing, and leaves the schema version as it is. An older betake works with an indexed journal but refuses a version it does not know, so a migration that raised the version would stop the user from going back to an older betake. That migration was rejected.
