# Protocol v1 contract

This page is the language-neutral reference for protocol v1.x over the broker's private Unix socket. Client authors need only this page and the fixtures; Python module paths are private. The package semantic version and the protocol version are separate: package 0.1.0 speaks protocol 1.0.

Protocol v1.x is one of the two supported public interfaces, next to the CLI contract. This page covers framing, decoding, roles, handshake, negotiation, one-command request lifecycles, errors, and compatibility. The MVP retains the existing event role as a reserved handshake value but defines no event subscription lifecycle.

## Frames

Every frame is one JSON object prefixed by its payload length.

- The prefix is four bytes, unsigned, big-endian.
- The payload is exactly one JSON object encoded as strict UTF-8.
- A payload may be at most 64 MiB (67,108,864 bytes). The limit applies to the payload, not the prefix.
- Senders may use compact JSON; the shipped fixtures do. Receivers must treat whitespace as ordinary JSON. Key order carries no meaning.

## Strict decoding and closing rules

The receiver rejects a frame that is any of:

- invalid UTF-8
- an incomplete four-byte length prefix
- a payload whose byte count does not match the declared length, including trailing bytes
- malformed JSON, including trailing content inside the declared payload after the object
- an object with duplicate keys, at any nesting depth
- a non-finite number: the `NaN`, `Infinity`, and `-Infinity` literals, or a number such as `1e400` that overflows to infinity
- a message that is not a JSON object
- a declared payload length above the 64 MiB limit, rejected before the body is read

When the receiver rejects one of these malformed frames, it sends one typed error frame and closes. The connection-level code is `protocol_violation`, which is deliberately not one of the stable operation error codes:

```json
{"type":"error","error":{"code":"protocol_violation","detail":"invalid_utf8: payload is not valid UTF-8"}}
```

The `detail` starts with one of these violation reasons: `invalid_utf8`, `duplicate_key`, `non_finite_number`, `malformed_json`, `malformed_frame`, `not_an_object`, `frame_too_large`, `invalid_handshake`, `invalid_request`. `malformed_frame` covers an incomplete prefix or a byte-count mismatch. Reasons are diagnostic text, not a stable contract; parse the `code`.

## Connection roles

A connection declares exactly one role in its handshake: `command` or `events`. Command connections carry request lifecycles. `events` is reserved for a future additive protocol change and has no subscription behavior in the MVP. A broker command endpoint rejects that role.

## Handshake

The first frame on a connection goes from client to broker and has type `hello`:

```json
{
  "type": "hello",
  "protocol": {"major": 1, "minors": [0]},
  "role": "command",
  "credential": "synthetic-credential-not-secret"
}
```

- `protocol.minors` lists every minor the client supports under the declared major.
- `role` is `command` or `events`.
- `credential` authenticates the connection. Fixtures carry synthetic values only; real credentials never appear in Git, logs, or diagnostics.
- `client` and `package_version` are optional diagnostic strings the broker ignores.

A successful handshake returns a `welcome` frame:

```json
{
  "type": "welcome",
  "protocol": {"major": 1, "minor": 0},
  "broker_instance_id": "broker-instance-1",
  "principal": "ws-research",
  "authority": "workspace",
  "workspace": {"id": "ws-research"}
}
```

`authority` is `workspace` or `administrator`; for an administrator, `workspace` is null. The scope always comes from the authenticated credential.

A structurally invalid hello or welcome is rejected as an `invalid_handshake` protocol violation. Unknown optional fields are not structure violations; see compatibility below.

The broker checks the Unix peer UID and credential before returning `welcome`. Either failure returns the same `authentication_failed` connection error and closes. This code is not a stable operation error. Its detail does not identify which check failed.

## Authority and workspace credentials

The authenticated record determines the connection authority and workspace scope. A workspace credential can issue only workspace operations. An administrator credential can issue only administrator operations. A cross-authority request receives `unsupported_operation` after acceptance.

Workspace commands target the workspace's current owned tab unless they carry a `tab_id` override. An override applies to one command and does not change the current tab. `tab.select` changes the current-tab pointer without activating the headed browser window. Unknown, unowned, and foreign tab IDs all return `not_found`.

A workspace owns at most eight tabs. `tab new` returns `tab_limit_reached` when it already owns eight. Closing its last owned tab creates a blank replacement and makes that tab current. Popups inherit the workspace that owns their opener. The broker closes a popup that would exceed the limit and queues a `popup_closed_tab_limit` warning for that workspace. Unmatched openerless pages are tracked as unowned and appear only to administrator tab commands until claimed. If explicit page creation is canceled, the driver starts bounded background cleanup. A page whose cleanup close fails or does not finish enters normal page-open attribution while its browser context remains active, with openerless pages tracked as unowned. A page from a stopped or replaced context receives bounded cleanup but never enters the current tab registry or emits events for the replacement context. Cleanup does not delay or replace the canceled request's terminal result.

Workspace requests execute in broker acceptance order. The broker serializes page creation through ownership assignment. It also holds one browser-wide lock for each visible-input command, so input from different workspaces cannot interleave. Passive observations do not acquire that lock and may overlap across workspaces.

Commands that declare `queue_timeout_ms` default to two minutes in the registry. The queue clock starts after validation when a valid command enters scheduling. It covers waits for workspace ordering, the visible-input lane, and administrator coordination locks. Expiry returns `queue_timeout` without invoking the queued command's driver operation.

Commands that declare `timeout_ms` use the supplied value or their registry default. Navigation, explicit waits, and `admin.login` default to 30 seconds. Other actions default to 10 seconds. Other observations have no execution deadline unless the caller supplies one. The execution clock starts only after the command acquires its scheduling locks. A pending observation that reaches this deadline returns `wait_timeout`. A visible-input action that expires before the driver reaches its input boundary also returns `wait_timeout`. After that boundary, an expired action returns `unknown_outcome`. Other actions return `unknown_outcome` on execution timeout because they do not expose a comparable boundary. Work that completes at the deadline succeeds; work still pending at the deadline expires.

`admin.takeover.begin` parks workspace observations that have not started. `admin.takeover.release` lets those observations proceed, invalidates all active refs, and fails actions accepted before or during the takeover with `browser_state_changed` before they invoke the driver. Every tab owned at release must complete a fresh snapshot before another action can target it. A snapshot authorizes only its own tab, and an observation that started before takeover cannot publish refs after release. Queue and execution deadlines pause while a request is parked for takeover.

`admin.login` accepts only an absolute HTTPS URL. It begins takeover, opens that URL in a new unowned tab, and returns the tab ID, final URL, and title. The tab remains unowned until `admin.tab.claim` assigns it to a workspace. If tab creation fails after takeover begins, `admin.login` returns `browser_crashed`, runs the normal automatic recovery rule, and leaves takeover active. If tab creation exceeds the execution deadline after takeover begins, `admin.login` returns `unknown_outcome`, does not start automatic recovery, and leaves takeover active. In either case, the terminal error says that takeover remains active and directs the administrator to check `admin.status`. When the browser is `running`, `admin.takeover.release` ends the takeover. When it is `stopped` or `failed`, the administrator must run `admin.browser.start` before `admin.takeover.release`, because release returns `not_running` unless the browser is running. Starting the browser does not release takeover or resume parked workspace work. `admin.takeover.release` returns an empty result and makes no claim that login succeeded. `admin.tab.release` makes an owned tab unowned again. `admin.tab.list` is bounded and returns only tab ID, URL, title, ownership, and, for owned tabs, workspace ID and current-tab status. It never returns page content or workspace credentials.

A broker starts with its browser stopped. It never launches the browser as a side effect of binding the socket or serving a workspace request. `admin.browser.start` is the only public operation that starts it. Start is allowed from `stopped` or `failed`; `admin.browser.stop` is allowed only from `running`. Start or stop during another lifecycle transition, and start while already running, return `browser_state_changed`. Stop while stopped returns `not_running`.

`admin.status` returns a fixed-size object with two scalar fields:

```json
{"broker_state":"running","browser_state":"stopped"}
```

While the journal is healthy, `broker_state` is `running`. A journal write or query failure changes it to `journal_failed` until broker restart. `browser_state` is `stopped`, `starting`, `running`, `recovering`, or `failed`. The plain CLI writes `broker_state=<state>` and `browser_state=<state>` on separate lines in that order. `recovering` is observable during automatic crash recovery. No public v1 command enters it.

Browser-dependent workspace and administrator operations require `running`. Otherwise they return `not_running` without invoking a page driver operation. `request.status`, administrator status, and workspace credential administration remain available while stopped. Stop and automatic recovery first reject new browser-dependent work, then wait for active browser requests to leave the driver before clearing state. An observation that spans the transition fails with `browser_state_changed` and does not publish refs from the old context. A successful stop closes the driver context, invalidates refs, and removes all tab records. Workspace principals and credentials remain. A later successful start creates one fresh blank owned tab for every open workspace. If the driver starts or recovery replaces its context but tab-state initialization or workspace tab seeding fails, the broker clears the partial tab and ref state and closes that context before allowing another start from `failed`. If driver recovery itself fails, the broker does not close the context because it cannot know that replacement succeeded.

The production broker validates and opens its operational journal before binding the socket. Unsupported schema versions fail closed; startup never migrates, replaces, or resets journal history. A journal failure latches `journal_failed`. The broker rejects all queued and new requests except `admin.status`, `admin.broker.shutdown`, `logs`, `logs export`, `admin logs`, and `admin logs export`. This also blocks `request.status` and every other browser or authority-changing operation. The broker suppresses automatic recovery, wakes workspace requests parked for takeover, waits for active driver calls, and closes the browser. An action whose outcome is already known keeps that outcome. An action with no safe known outcome returns `unknown_outcome`. The listed status, shutdown, and history operations remain available until restart. Repairing storage does not clear the latch in the running process.

`admin.workspace.create` returns a broker-generated principal, workspace ID, and random 256-bit credential. `admin.workspace.rotate` preserves the principal and workspace ID but returns a new random 256-bit credential. Both results use this shape:

```json
{"workspace_id":"workspace-example","principal":"principal-example","credential":"one-time-secret"}
```

The broker returns each credential only in that operation result. Persistent broker storage contains the immutable principal, workspace ID, and a bound verifier, never the credential. The active verifier survives broker restart. Rotation replaces it without a grace period.

`admin.workspace.list` returns `{"workspaces":[{"workspace_id":"workspace-example","principal":"principal-example"}]}` and never returns a credential or verifier. `admin.workspace.close` requires `tabs` to be `close` or `release`, revokes the credential, completes that tab disposition, and returns `{"workspace_id":"workspace-example"}`. Unknown workspace IDs return `not_found`. Closed credentials return `authentication_failed`, including after broker restart.

The `live-web` CLI does not use controlling-terminal presence as authorization. An administrator credential authorizes administrator requests, including requests from noninteractive environments. Administrator help remains local and does not open a connection.

`live-web admin setup` is local. It cannot use the socket because it creates the administrator credential required by the first handshake. The command creates or validates the installation identity and protected storage, checks that the profile is safe to use, and prepares the pinned browser artifact. `live-web admin broker serve` is the local, noninteractive process-supervision entry point. It reads the installation paths and `LIVE_WEB_SOCKET_PATH` from the environment, starts the broker with the browser stopped, and runs until terminated. Direct `admin.setup` and `admin.broker.serve` socket requests return `unsupported_operation`.

## Negotiation

The broker selects the highest minor that both sides support under one shared major. A major mismatch or an empty minor intersection fails with a typed `incompatible_protocol` error before any request executes. Negotiation happens once, during the handshake.

## Command request lifecycle

After `welcome`, a command connection submits exactly one request. The shipped CLI generates a random UUID for each invocation and sends the semantic operation with typed arguments:

```json
{
  "type": "request",
  "request_id": "9de9ddf5-e377-4469-be29-47e9b3b01cd1",
  "operation": "page.get_url",
  "arguments": {"tab_id": "tab-7", "queue_timeout_ms": 1500}
}
```

`request_id` is a non-empty opaque string whose UTF-8 encoding is at most 4,096 bytes. The limit guarantees that the broker can return a correlated terminal result within the frame limit. Clients must generate enough randomness to avoid collisions. `operation` is a non-empty operation name; clients should use names from the registry. `arguments` is an object. For a known operation, its JSON values use the types declared by that operation. Clients do not send shell text or CLI argument arrays.

A client may add `"debug": true` to an operation whose registry entry accepts the common `--debug` presentation option. Debug is unavailable for log queries, local setup, broker service, and broker shutdown. It is separate from `arguments` and changes only the terminal presentation. It does not change validation, authorization, scheduling, driver execution, recovery, journaling, or forensic capture.

The broker validates the request envelope before accepting it. For a recognized operation allowed by the authenticated authority, it also validates the arguments against the registry. A well-formed request with an unknown or unavailable operation is still accepted, then fails with `unsupported_operation`. A malformed request gets a `protocol_violation` error whose detail starts with `invalid_request`; the broker then closes the connection without sending `accepted`.

Before sending an `accepted` frame, if the broker cannot append the request's `accepted` or `queued` journal record, it sends an `error` frame with code `journal_failed` and closes without sending `accepted` or a terminal result. The request never executes. This is the pre-acceptance admission error for a command request; errors for accepted operations arrive in failed terminal results.

For a valid request, the broker confirms ownership before execution:

```json
{"type":"accepted","request_id":"9de9ddf5-e377-4469-be29-47e9b3b01cd1"}
```

It then sends one terminal result. Success carries an operation-specific result object:

```json
{"type":"result","request_id":"9de9ddf5-e377-4469-be29-47e9b3b01cd1","status":"succeeded","result":{"url":"https://example.test/fake-tab"}}
```

Failure carries a typed operation error:

```json
{"type":"result","request_id":"9de9ddf5-e377-4469-be29-47e9b3b01cd1","status":"failed","error":{"code":"not_found","detail":"tab was not found"}}
```

An unexpected broker or driver failure still produces a terminal result with a generic detail. An action returns `unknown_outcome` if browser mutation may have started. Other unexpected failures return `browser_crashed`. Captured observation data that cannot be validated, normalized, or rendered safely returns `observation_failed` instead.

After a failure classified as `browser_crashed`, or an untyped action failure classified as `unknown_outcome`, the broker makes at most one automatic recovery attempt in the lifetime started by the most recent successful `admin.browser.start`. It finishes that attempt before sending the failed request's terminal result. Recovery reuses the configured profile and identity, invalidates every old ref, discards the old tab records, and creates one fresh blank tab for each open workspace. It does not replay the failed request or claim to preserve live tabs or in-flight work. If the attempt fails, `browser_state` becomes `failed`; only a new `admin.browser.start` can start another browser lifetime. `observation_failed` preserves the page and prior refs and does not start recovery.

A terminal result may include a `warnings` array. Each warning has non-empty `code` and `detail` strings and may contain warning-specific fields. Warnings do not change the succeeded or failed status. `popup_closed_tab_limit` also includes `tab_id`, `opener_tab_id`, and `limit`. The broker attaches it to the command during which the popup closed, or queues it for the workspace's next command if the command already finished. The plain CLI writes warnings to standard error while keeping command data on standard output. JSON mode includes warnings in the JSON document and writes nothing to standard error.

An opted-in terminal result also includes a `debug` object:

```json
{
  "trace_id": "22222222-2222-4222-8222-222222222222",
  "events": [
    {"type": "request", "phase": "accepted"},
    {"type": "diagnostic", "stage": "transport", "cause": "engine_transport_failure"},
    {"type": "request", "phase": "terminal", "outcome": "failed", "error_code": "browser_crashed"},
    {"type": "recovery", "phase": "started"},
    {"type": "recovery", "phase": "succeeded"}
  ]
}
```

Events are in causal order. Request phases are `accepted`, `queued`, `execution_started`, and `terminal`. Terminal outcomes are `succeeded`, `failed`, `rejected`, or `unknown`; `error_code`, when present, is one of the stable v1 operation codes. Recovery phases are `started`, `succeeded`, and `failed`. Diagnostic stages and causes use the closed values documented under Operational logs. A trace contains at most 64 events and adds `"truncated": true` if more events occurred.

The trace contains no timestamps, durations, request arguments, accessibility data, page text, URLs, refs, element names, exact targets, engine exception messages, or traceback content. Plain CLI mode writes each debug event as a tab-separated line on standard error, so redirected command data on standard output is unchanged. JSON mode adds the typed `debug` object to its top-level result document. Without `--debug`, ordinary command output has no trace ID, stage, cause, timing, or implementation detail. Log queries retain their documented history projection and do not accept `--debug`.

The broker closes this command connection after the terminal result. Closing a client connection does not cancel an accepted request. The broker finishes the request and retains its terminal result for the rest of the broker lifetime.

Request IDs are scoped to the authenticated workspace. Administrator request IDs are scoped to the administrator principal. A later request with an ID already accepted in that scope receives `accepted` followed by the original terminal result, whether the original request is still running or has finished. The later request never invokes another browser operation. Request-ID deduplication, retained terminal results, and `request.status` records do not survive broker restart. Sanitized operational history does survive restart.

The broker records terminal request status under the authenticated workspace for its current lifetime. `request.status` returns `{"request_id":"...","status":"succeeded"}` or the corresponding `failed` status for the caller's own request. Unknown request IDs and IDs owned by another workspace both return `not_found`. The status query does not expose in-flight requests or replace transparent request-ID replay.

After the client has sent a request, transport diagnostics include its request ID. A caller that loses the connection can reconnect with that ID to recover the original terminal result.

An administrator can arm `admin diagnostics capture start --operation OPERATION --duration DURATION --next-failure`, inspect `status`, `stop`, or `purge`. A window lasts at most one elapsed hour, even if the wall clock moves backward. The first matching failed workspace operation disables it. When the browser is still running and takeover is not active, the broker uses the observation engine to prepare an accessibility snapshot within the failed operation's remaining execution deadline and stores at most 25 MiB in a private capture directory. It does not publish the prepared refs. For a failed snapshot whose content was already prepared, it uses that content instead. No capture-only ref table exists. If the browser cannot provide an artifact or capture storage fails, the broker records `capture.failed` without changing the original operation result or marking the operational journal failed. Capture artifacts may include authenticated page data. Keep them out of Git and ordinary agent context. The broker does not provide an artifact retrieval command. Captures are disabled after restart; files expire after 24 hours and `purge` can remove them sooner. The broker removes expired files at startup and when processing requests. While running, it also schedules removal for each artifact's 24-hour expiry and checks wall time at least once per minute while artifacts remain, so a forward clock change can delay idle removal by up to one minute.

## Operational logs

The operational journal is durable across broker restarts and retains records up to its configured age and size limits (30 days and 100 MiB by default). Its schema version is 4; older schemas fail closed at startup and are not migrated automatically. For every accepted request it records `request.accepted`, `request.queued`, `request.execution_started`, and `request.terminal`. It also records broker lifecycle (`broker.started`, `broker.clean_stopped`, `broker.journal_failed`), browser lifecycle and recovery (`browser.starting`, `started`, `stopping`, `stopped`, `failed`, `recovery_started`, `recovered`), takeover (`takeover.started`, `released`), workspace and tab ownership (`ownership.workspace_created`, `workspace_closed`, `tab_opened`, `tab_selected`, `tab_closed`, `tab_claimed`, `tab_released`, `unowned_tab_opened`, `unowned_tab_closed`), credentials (`credential.created`, `rotated`, `closed`), warnings (`warning.popup_limit`, `output_bound`, `output_truncated`), and typed diagnostics (`driver.failure`). A diagnostic record carries the registry operation, one stage (`snapshot_capture`, `parsing`, `frame_resolution`, `element_ref_resolution`, `transport`, `request_output_bounding`, or `browser_recovery`), and one sanitized cause (`invalid_line_shape`, `invalid_string_escape`, `orphan_indentation`, `missing_frame_ref`, `unresolved_frame`, `unresolved_target`, `engine_transport_failure`, `output_limit_exceeded`, or `recovery_failure`). It never stores page data, element names, URLs, exact targets, or engine exception text. Capture lifecycle events are administrator-scoped metadata; `capture.completed` carries only the selected operation and an opaque artifact ID. Neither captured content nor a retrieval path enters the journal, projections, or JSON Lines export. Retention is represented by `retention`; journal failure is recorded as `broker.journal_failed` when storage permits. Browser lifecycle and takeover events are also copied into each workspace's history. A copied event carries a trace ID only in the workspace whose request caused the transition; another workspace's copy has no association with that trace. Other workspace events are scoped to the affected workspace; administrator and system events remain global. Records pruned during append-time retention are summarized with a `retention` event containing the number of pruned records, including records pruned while adding that summary.

Events use a closed typed schema. Common record fields are `sequence`, UTC `timestamp`, `event_type`, `broker_instance_id`, and `scope_kind`; applicable records also carry `trace_id`, `workspace_id`, `browser_generation`, `operation`, `outcome`, `error_code`, queue/execution durations, state transition fields, diagnostic fields, or `event_count`. Request events use broker-generated trace IDs. The journal never stores request arguments, response/page content, public error detail, credentials, verifiers, workspace principals, caller request IDs, refs, or element targets. Credential events identify only the credential operation, outcome, and stable error code. Browser URLs, tab IDs, and titles are not part of operational history.

`logs` returns only the authenticated workspace's records newest first. `--failed`, `--since DURATION`, and `--operation OPERATION` combine as filters. `--before SEQUENCE` requests records with smaller stable sequence numbers. Sequence values are broker-global so the cursor stays stable across pages. A gap can reveal how many hidden journal records fell between visible sequence values, but it does not reveal their scope or contents. Workspace scope is applied before filtering and pagination, and results contain no record fields from another workspace. The default page contains at most 100 records, and `--full` raises that page limit to 1,000. A non-final page returns `next_before` and a valid continuation command. Plain output prints sequence, UTC timestamp, event type, operation, outcome, and error code as tab-separated fields. `--json` uses the normal JSON result envelope. The JSON result contains `records` and `retained_range`, whose `oldest_sequence` and `newest_sequence` are the retained bounds visible to that workspace query scope, or null when the workspace has no retained records. If `--before` is below `oldest_sequence`, the broker returns the newest retained page with the requested filters, sets `cursor_expired: true`, and reports the retained bounds instead of returning a misleading empty page. Plain mode writes `cursor_expired` and the oldest retained sequence to standard error.

```console
live-web admin logs [--workspace WORKSPACE_ID] [--failed] [--since DURATION] [--operation OPERATION] [--before SEQUENCE] [--full] [--json]
live-web admin logs export [--workspace WORKSPACE_ID] [--failed] [--since DURATION] [--operation OPERATION] [--before SEQUENCE] [--full]
```

`admin logs` lists global history and accepts the same filters as `logs` plus `--workspace WORKSPACE_ID`, which limits results to one workspace. Administrators can see system, administrator, and all workspace scopes; workspace callers cannot query another scope. `--failed` selects events with failed, rejected, or unknown outcomes. Plain mode uses the same tab-separated summary as workspace logs. The JSON result contains `records` and `retained_range`, whose `oldest_sequence` and `newest_sequence` are the retained bounds visible to that query scope, or null when the scope has no retained records. When `--before` is below `oldest_sequence`, the broker returns the newest retained page with the requested filters, sets `cursor_expired: true`, and reports the retained bounds instead of returning a misleading empty page. Plain mode writes `cursor_expired` and the oldest retained sequence to standard error. When another page exists, the result also contains `next_before` and a valid continuation command. Records use the sanitized shape above. Administrator projections provide history only; they do not expose page access, refs, credentials, verifiers, or live workspace authority.

`logs export` and `admin logs export` apply the same filters and emit one complete compact JSON object per line; the administrator form also accepts `--workspace WORKSPACE_ID`. The command result carries `retained_range` alongside the JSON Lines `content`. If `--before` is below `oldest_sequence`, export ignores that cursor, returns the newest retained matching records, and sets `cursor_expired: true`. The default output bound is 16,384 UTF-8 bytes. `--full` raises it to 16 MiB. The broker stops only between records and returns `next_before` plus a continuation command when more records remain. List and export work while the browser is running or stopped. They also remain available in `journal_failed` mode while the broker is running, subject to the journal still being queryable. A positive `--since` value whose duration or cutoff is outside the representable time range, or a `--before` value above SQLite's signed 64-bit integer range, is treated as if that filter were omitted. These values do not fail the journal or trigger browser recovery.

## Snapshot output

`page.snapshot` starts with `[tab=TAB_ID url="URL"]`. It then renders accessibility nodes in document order. Each node uses two spaces per depth and this grammar:

```text
- ROLE "NAME" [ref=eN] [STATE]
```

Names and URLs use JSON string escaping. Lone surrogate code units in names and URLs are replaced with U+FFFD before escaping, so snapshot output is always encodable as strict UTF-8. Unnamed nodes omit `"NAME"`. Ref and state markers are optional. State markers retain driver order. A marker such as `[ref=e3]` identifies the public `@e3` ref accepted by later commands.

A full snapshot retains all observed nodes in document order. Eligible addressable nodes receive refs. Named observed-only content remains visible without a ref. An observed-only interactive widget carries `[no-ref]`. `snapshot -i` omits targetless noninteractive nodes while retaining interactive nodes, addressable nodes, retained descendants, and unavailable-frame markers in document order. It emits no omission count and does not trigger a fallback snapshot. `snapshot @REF` scopes the observation to the retained exact target. The adapter never recovers that target by role, name, ordinal, or selector. Neither the broker nor an adapter adds ref markers to the page DOM.

Child frames appear at their tree position between `[frame N]` and `[/frame N]` lines. Frame content has one more indentation level. An inaccessible or detached frame appears as `[frame N unavailable]`. Frame numbers follow document order across the snapshot.

A successful snapshot, including `snapshot @REF`, replaces the target tab's active ref set. Other tabs keep their sets. Capture, validation, normalization, filtering, output bounding, lifecycle revalidation, and final frame encoding complete before publication. Only refs visible in the returned bounded snapshot become active. A failed observation keeps the previous set, except that proven detachment makes only the affected ref stale. Ref numbers come from one workspace-wide monotonic counter while the broker runs. Failed observations and hidden bounded nodes can consume numbers, and the broker never reuses them during that workspace lifetime. Ref sets and ref numbering do not survive broker restart.

Navigation, history movement, reload, document replacement, and tab closure make that tab's active refs stale. An externally closed browser page is tab closure for broker state, and closing a workspace's last page creates a blank replacement tab. Takeover release and browser recovery invalidate every affected ref. A later snapshot or find also makes the tab's previous set stale. An observation spanning one of these lifecycle changes returns `browser_state_changed` and publishes nothing. Using a stale or detached ref on the tab where the broker minted it returns `stale_ref`. An unknown ref returns `not_found`. A ref minted by another workspace or for another tab is also indistinguishable from an unknown ref and returns `not_found`; error details do not reveal foreign workspace, tab, or ref identifiers.

## Semantic lookup output

`page.find_role` finds elements by accessibility role and an optional accessible name. `page.find_label` finds controls by associated label, and `page.find_text` finds elements by literal text. Each accepts a positive `limit`, which defaults to 100. `full` and `limit` are mutually exclusive. For a bounded query, the engine asks the adapter for one extra addressable match. The adapter may stop collection there while retaining targetless candidates observed before that stop. Results preserve document order across frames.

```json
{"matches":[{"ref":"@e4","role":"button","name":"Save"},{"ref":"@e5","role":"separator","name":null}],"has_more":true}
```

Each match has a public `ref`, its accessibility `role`, and a string or null `name`. An observed candidate without a retained exact target is omitted by the engine. The adapter and engine never recover a candidate by role, name, ordinal, or selector. A bounded result adds `has_more: true` only when the engine observed another addressable match beyond the selected limit. Complete and empty results omit `has_more`. Find results never include exact item totals, byte totals, generic truncation metadata, recovery commands, or offset cursors.

`page.find_role` accepts `with_url: true` only when `role` is `link`. Each returned row then includes `url`, which is an absolute string resolved from that exact native link in its own document or frame, or null when it has no native destination. URL projection is opt-in. Other find operations and roles reject it. URLs count toward the 16 MiB hard output ceiling and the final protocol-frame limit. The broker does not redact projected URLs or write them to operational journals or diagnostics.

Without URL projection, plain rows remain the ref and role separated by a tab, followed by the JSON-quoted name after another tab when present. With URL projection, every row has four tab-separated columns: ref, role, JSON name or `null`, and JSON URL or `null`. Plain mode writes `more matches available` to standard error when `has_more` is true and emits no recovery command.

A successful lookup replaces the target tab's active ref set with the returned matches. This includes an empty result, which makes the previous set stale. Matches omitted by the selected limit are not active. `--full` returns and activates all matches unless the 16 MiB ceiling rejects the operation. URL projection, hard-output validation, lifecycle checks, and final frame encoding finish before ref publication. A failure preserves the previous active set, while any reserved ref numbers remain consumed. Lookup refs use the same workspace-wide counter, tab scoping, stale-ref behavior, and non-enumeration rules as snapshot refs.

Navigation, actions, waits, and later observations remain separate requests. Shell composition such as `live-web open URL --json && live-web wait --url 'URL*' --json` emits one terminal JSON envelope per invocation. The protocol defines no compound browser operation.

## Element actions

`page.click`, `page.hover`, `page.check`, `page.uncheck`, `page.fill`, `page.type`, `page.press`, and `page.select` require an active broker ref. The broker resolves the ref to its exact private driver target. It never accepts a selector or inline locator. `page.scroll` may target an active ref or the page and accepts `up`, `down`, `left`, or `right` with a positive CSS-pixel count.

The driver waits for the action's required actionability state before sending input. It marks the visible-input boundary immediately before it may send input. Fill replaces the control value, type appends text, press sends one named key, and select chooses the requested value. Page scroll searches light DOM and open shadow roots for a viewport point whose wheel route reaches the document scroller. If no such point exists, the driver cannot deliver the page wheel and fails before the boundary with `browser_crashed`. This code reports a driver delivery failure and does not imply that the browser process exited. After sending a page wheel, the driver verifies that a document with room in the requested direction moved. Failure at this check returns `unknown_outcome`; this covers routes hidden inside closed shadow roots and routes changed after preflight. A document already at its directional limit remains a successful no-op.

The broker invokes the driver once and does not replay an action after a failure. An untyped driver failure before the boundary returns `browser_crashed`, which tells the caller that visible input did not start. An untyped failure after the boundary returns `unknown_outcome` with a generic detail instead of exposing driver diagnostics.

Successful actions return `{}`. Plain CLI mode writes no success output. JSON mode wraps that empty result in the normal request acknowledgment. Actions do not take a snapshot, mint refs, or change the active ref set. A detached target returns `stale_ref` and expires only that ref.

## Waits and inspection

`page.wait_ref` waits for an active ref to become `visible` or `hidden`; omitted state defaults to `visible`. `page.wait_url` matches the complete current URL against a case-sensitive shell-style glob. `*` and `?` may match URL separators, and bracket expressions use their usual shell meaning. `page.wait_text` looks for a literal substring in rendered page text, so glob and regular-expression characters have no special meaning. Each wait defaults to 30 seconds and accepts `timeout_ms`. A condition that remains unmet returns `wait_timeout`.

Fixed sleep, JavaScript predicates, and network-idle waits are not operations in protocol v1. Waits use no browser-input lane. They do not change the current tab, activate a headed browser window, or replace refs.

Inspection results have these shapes:

```json
{"title":"Example"}
{"content":"Rendered element text"}
{"value":"current control or attribute value"}
```

`page.get_title` returns the current title. `page.get_text` reads rendered text from the exact element under the supplied ref and applies the content bounds below. `page.get_value` reads the current control value. `page.get_attribute` reads the named attribute and returns `not_found` when that attribute does not exist. The plain CLI writes the selected string. JSON mode uses `title`, `content`, or `value` as shown above. `page.get_url` continues to return `{"url":"..."}`.

The broker rejects every inspection of an `input[type=hidden]` with `sensitive_input`. It also rejects `page.get_value` for an `input[type=password]`. The driver reports the input type and requested property in one private operation, and the broker checks the type before returning any property value or reporting a missing attribute. A driver inspection exception or invalid result returns `browser_crashed`. This can trigger automatic recovery, which replaces tabs and invalidates refs. Inspection failures with another code do not change tabs, headed-browser focus, or active refs. A detached target returns `stale_ref` and expires only that ref.

## Bounded output

`page.read` returns all currently rendered text in the main document and attached child frames. `read @REF` instead returns rendered text from the exact connected element stored under that ref. The driver does not scroll or fabricate lazy and virtualized content. Child frames appear at their document positions between `[frame N]` and `[/frame N]` lines. An attached frame that cannot be read appears as `[frame N unavailable]`; the rest of the read still succeeds.

The broker converts CRLF and CR line endings in rendered reads to LF and removes NUL characters. It preserves all other text. Reads and snapshots use this result shape:

```json
{"content":"model-facing text"}
```

Content defaults to 16,384 UTF-8 bytes. When truncation is needed, snapshots stop after the last complete line within the allowance. If the first snapshot line does not fit, snapshot content is empty. Reads stop after the last complete line when one fits; otherwise they stop at a valid Unicode boundary. A truncated result adds `truncated`, `returned_bytes`, `total_bytes`, and a `recovery` array of registry-valid commands. Byte counts cover the complete content. Metadata and recovery commands do not consume the content allowance.

Commands declared with a generic list output bound return at most 100 complete items by default. A truncated generic list adds `truncated`, `returned_items`, `total_items`, `returned_bytes`, `total_bytes`, and `recovery` beside its existing list field. List byte counts measure the compact JSON encoding of the list field. Semantic finds use the separate limit and `has_more` contract above.

`--full` removes the 16,384-byte or 100-item presentation bound. Complete full output remains capped at 16 MiB. Semantic find output also uses this hard ceiling when an explicit limit is present. Output above that ceiling fails with `output_too_large`; the broker sends no partial content or list.

A default bounded list may exceed 16 MiB. If any complete encoded terminal result exceeds 64 MiB, the broker returns `output_too_large` with no partial output and records the request as failed. Observation refs publish only after this final frame check, so an unreturned result activates no refs. The broker returns warnings from an unframeable result on the workspace's next command.

In plain mode, content and list data go to standard output. A truncation notice, byte counts, and recovery commands go to standard error. JSON mode puts the result and truncation metadata in one standard-output document and writes no truncation notice to standard error. File and pipe redirection do not change these rules.

## Compatibility within major 1

- Minor releases are additive. A broker accepts clients that negotiate any retained minor of its major.
- Both directions ignore unknown optional fields. A newer peer may send fields an older implementation has never heard of.
- An operation the negotiated minor does not know fails with `unsupported_operation` instead of surfacing as malformed output.

Incompatible semantic changes require protocol major 2 and a new negotiation.

## Stable v1 error codes

These codes are stable across v1.x and every one has a retained fixture:

| Code | Meaning |
| --- | --- |
| `queue_timeout` | The request waited past the queue deadline without starting. |
| `wait_timeout` | An observation or page condition did not complete before its execution timeout. |
| `journal_failed` | The operational journal failed. Repair storage and restart the broker. |
| `sensitive_input` | Inspection would expose a hidden input or password value. |
| `browser_state_changed` | Browser state changed under the request; re-observe before acting. |
| `not_running` | The browser is stopped. |
| `browser_crashed` | The browser transport or accessibility capture failed before an action was known to start, including a driver delivery failure. The broker may recover under its bounded policy. |
| `observation_failed` | Captured observation data could not be represented safely. The page and prior refs remain active, and the broker does not recover. |
| `unknown_outcome` | The action may have started; inspect state instead of replaying it. |
| `stale_ref` | The referenced element no longer exists. |
| `not_found` | Unknown or foreign identifier. |
| `tab_limit_reached` | A workspace already owns eight tabs. |
| `output_too_large` | Full output exceeds 16 MiB, or an encoded terminal result exceeds the 64 MiB frame limit; narrow the request. |
| `unsupported_operation` | The operation does not exist in the negotiated minor. |
| `incompatible_protocol` | Major mismatch or empty minor intersection. |
| `identity_incompatible` | An installation directory, identity, administrator credential, or administrator authority record is missing, corrupt, has unsafe permissions, or uses an unsupported version. |
| `profile_in_use` | Another process owns the profile, or a native or broker authority lock cannot be classified safely. |
| `import_recovery_required` | Cookie-import rollback could not be verified. |

Errors for accepted operations are delivered in a failed terminal result. A `journal_failed` admission error may appear in a pre-acceptance connection error frame as described under Command request lifecycle. The error fixtures pin the typed connection-error shape `{"type":"error","error":{"code":...,"detail":...}}`.

## Fixtures

`fixtures/protocol/v1/` holds the retained, language-neutral fixtures, one directory per shipped minor plus `manifest.json`. The manifest pins the major, the retained minors, the frame limit, the stable error codes, and the fixture index. Each fixture records a `kind`:

- `handshake`: a valid `hello` or `welcome` message with its exact frame bytes (`bytes_hex`, hex-encoded).
- `malformed-frame`: bytes that a receiver must reject, with the violation reason.
- `negotiation`: a client range and a broker range with the selected version or the expected `incompatible_protocol` failure. Broker ranges in these vectors describe the ranges being negotiated, not today's shipped minor set.
- `error-code`: one stable code with an example typed error frame.
- `operation`: an operation name and negotiated minor with `available` or `unsupported_operation`.
- `request-lifecycle`: one valid request, acceptance, succeeded result, or failed result with exact frame bytes. The manifest also pins the request-ID byte limit.
- `request-rejection`: one malformed request and its pre-acceptance `protocol_violation` response with exact frame bytes.

Replay means: decode `bytes_hex` and compare against the recorded message, or assert the rejection. The retained set must keep replaying against every future v1.x implementation.

## The Python seam

`live_web.protocol` implements this contract with `encode_frame`, `decode_frame`, `FrameDecoder`, `Handshake`, `HandshakeResult`, `Request`, `Acceptance`, `TerminalResult`, `negotiate`, `ensure_operation_available`, `ProtocolError`, and `ProtocolViolation`. `MAX_REQUEST_ID_BYTES` exposes the request-ID limit to protocol tests and adapters. The seam exists for the broker, the CLI, and protocol tests; it is not a public SDK.
