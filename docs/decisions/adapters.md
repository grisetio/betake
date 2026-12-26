# Adapters

The driver seam as a wire protocol, one process per engine, toward the [architecture direction](direction.md). The schema in [schema/adapter.json](../../schema/adapter.json) states the rules; these entries hold why.

## One ordered stream, events before the result they belong to (2026-11-20)

An adapter writes events and results on one stream, in the order they happened, and writes the events a request caused before its result. A broker that reads up to a result therefore holds everything that happened before it, and the `sync` request gives the same point on demand. A second connection for events was rejected because nothing would then order an event against a reply, and the broker reads what a take call returns right after the call that caused it. Polling with take requests was rejected because each poll costs a round trip on every agent command.

## Synchronous driver members are answered from events (2026-11-20)

The take calls, `open_dialog`, `held_pointer`, `requests_in_flight`, `page_load_tab_ids` and `launch_configuration` were synchronous in the Python driver interface, so a round trip cannot answer them. The broker keeps them from events. The accepted cost is two events for each network request, which `requests_in_flight` needs to count.

## Bytes travel as raw attachment frames (2026-11-20)

The adapter protocol keeps the client frame codec and adds raw frames after a message, which its JSON names by index. Base64 inside the JSON was rejected because it grows a frame by a third and copies it again, at 60 frames a second. CBOR and protobuf were rejected because they need a second codec next to the client one, and JSON with frames is readable in a test failure.

## Snapshots are flat lists (2026-11-20)

A snapshot travels as entries with their depth, not as a nested tree. serde_json refuses nesting deeper than 128 by default and Python recurses about 1000 deep, and page trees exceed both.

## The schema is its own small format (2026-11-20)

JSON Schema describes documents but has no requests, events or capabilities, and protobuf brings the codec rejected above. A small format let one test compare the schema with the Python driver interface and lets the Rust side generate its types from the same file.

## Guarded secret fills require adapter protocol 5.0 (2026-12-25, #925)

Version 4 adapters report GET whether the page omitted the method or specified it. They make no promise to block native submission before input. A minor update could pair a broker that relies on that protection with an adapter that does not provide it. Refuse the connection instead.

## Deadlines travel with each request (2026-11-20)

A driver inside the broker could read its deadline from the broker's own state. An adapter process cannot see it, so each request carries the milliseconds left. The adapter enforces waits it is asked for; the broker owns the overall deadline and cancels when it passes, because only the broker knows how long the agent's command has.

## A stream open that succeeds across the broker's cancel is not a violation (2026-11-21, orchestrator under #552)

A `cancel` and the successful result of a stream open can cross on the wire: the adapter finished the open before the cancel reached it, and it ignores a cancel for a finished request. Neither side broke a rule. The broker therefore does not answer with `violation`, which would close the connection for a race no adapter can avoid. It reports the request as cancelled, since it had stopped waiting for the result, and sends `stream_close` itself, because it is the only side that knows the stream is unwanted. A cancelled stream open then still leaves no stream behind. Found in the review of #635.

## Values keep to portable domains, and the sender replaces lone surrogates (2026-11-20, orchestrator)

Integers are signed 64-bit, floats finite doubles, and strings Unicode scalar values, everywhere in a message, json values and object keys included, and a decoder refuses a message outside them. Python's JSON holds unbounded integers and lone surrogates, Rust's standard JSON and string types hold neither, and leaving the domains open would make Python's behaviour the contract. Pages can hold lone surrogates, and a page must not be able to make a command fail, so the sending side replaces each with U+FFFD rather than refusing to encode.

## A request may carry no deadline (2026-11-20, #543)

The broker calls the driver outside any agent command, to start the browser, probe it and stream to a person, and the driver then gives each engine call its own limit rather than one budget for the whole call. A null `deadline_ms` keeps that: a launch that takes most of a minute still leaves its startup report a full limit. Sending the unbound limit as a number was rejected because the adapter would spend it across every engine call of the request.

## Navigation and document change are two events (2026-11-20, #543)

The driver calls the navigation and document-changed handlers separately: it repeats a navigation alone for a page it opened while the broker was still handling that page's opening. One event for both would make the broker either drop that repeat or invalidate the tab's targets a second time.

## The broker takes the input lock, so no deadline pauses in an adapter (2026-11-20, #543, accepted by the orchestrator)

The Firefox driver pauses a command's deadline while its input waits for another input to release the pointer, so a click queued behind a person's input does not expire. Across the protocol that pause would need a message the broker obeys in the middle of a request. Instead the broker holds one input lock for each jar around every input request, and pauses the deadline while it waits for that lock, so an input request reaches the adapter only when no other input is in flight in its jar. The cost is timing: a second input request now waits for the whole of the first request, its settling included, not only for the moment its input is dispatched. A pause event was rejected because the broker would then pause on the adapter's word, and a Rust broker would need a deadline that an event can stop.

The broker takes the lock only for an adapter that declares `serial_input` in its welcome (2026-11-21). Serial input is a fact of the engine: the Firefox adapter declares it, because the patched Firefox has one pointer for each jar. An adapter that does not declare it receives input for different tabs at once. A lock for every adapter was rejected because it would make one workspace's click wait for another's on an engine that has no reason to serialize them.

## The adapter prepares its own launch (2026-11-20, #543, accepted by the orchestrator)

Checking the build, creating the profile directories and applying the machine identity run inside the adapter's `start` and `recover`, because they are facts of one engine's installation and the broker should not know a profile path. The broker keeps what is its own: the security hold, for the version the adapter's welcome names, which the Python broker already knows from the release it configures the adapter with, and the journal and notices for machine identity changes, which arrive as `machine_report` events before the result. A machine identity failure arrives as `machine_setup_failed`, so the broker can still tell the person to act on it. Preparing in the broker was rejected because every engine would then need broker code.

## One adapter process for each engine for the broker's life (2026-11-20, #543, accepted by the orchestrator)

The broker starts an engine's adapter when it first needs it and keeps it until the broker closes. Start, stop and recover are requests, and the broker spawns the adapter again only when the process dies, before the next start or recover. A process for each browser run was rejected because launch failures would then come from process exits rather than from results with their cause, and a respawn would cost an interpreter start on every recover.

## Private browsing is a jar inside the adapter (2026-11-20, #543, accepted by the orchestrator)

The adapter serves private browsing behind the `private_jars` capability, with the same tab numbering as its other tabs. A second adapter process for private browsing was rejected because the broker would need states for two processes of one engine, and would rename tabs to keep their identifiers apart.

## A protocol violation fails the browser, not a new journal event (2026-11-20, #543, accepted by the orchestrator)

When an adapter breaks the protocol, the broker closes the link and fails each call in flight, and each later call until the next start, with `browser_crashed` and a fixed text, as for a dead browser. The agent recovers from it the same way. The journal records it as the request's failure and the browser's transitions; the violation's own text goes to the broker's stderr, since it can hold page data. A new error code was rejected because the agent can do nothing different with it.

## An adapter's stderr is the broker's stderr (2026-11-20, #543, accepted by the orchestrator)

The adapter inherits the broker's stderr, so its log lands where the broker's does, and its stdout carries only frames. A separate log file per adapter was rejected because nothing reads it apart from a person already reading the broker's log.

## The adapter command is a launch variable (2026-11-20, #543, accepted by the orchestrator)

`BETAKE_ADAPTER_COMMAND` holds the adapter command as a JSON array of strings, and the broker appends `--config` and the path of a file it writes, owner-only, in its runtime directory. Both brokers honour it, and the live cases name the adapter under test with it. A JSON array was chosen over a shell string so that no quoting rules travel between the two brokers. The configuration travels as a file rather than as arguments or the environment because it holds paths and preferences that outgrow a command line and would leak into a process listing.

## The clock waits on sync, not on outstanding calls (2026-11-20, #543, accepted by the orchestrator)

The controllable clock counts an adapter call as busy, but a call such as `settle` waits on time, so advance cannot wait for every call to finish. The broker is idle when nothing is runnable and each adapter has answered a `sync` sent after the broker's last write to it: an adapter answers `sync` only after it has written everything earlier requests caused, so at that point any further event waits on time.

## An unavailable browser crosses the adapter protocol as an unexpected failure (2026-11-25, #543)

The adapter protocol (`schema/adapter.json`) has no `browser_unavailable` entry in `ErrorCode`. Early versions (1.0 and 2.0, when nullable `deadline_ms` and `machine_setup_failed` were added) left it out to avoid changing an existing type, and later majors kept that choice. The Firefox adapter therefore still sends an unavailable private browser as `unexpected` with `browser_unavailable` as its detail (`crates/betake-firefox-adapter/src/failure.rs`). Historically, the former Python broker mapped that detail back to `browser_unavailable` with fixed retry text; the Rust broker treats `unexpected` as an unexpected engine failure until a dedicated error code is added.

## What covers a ref crosses the seam as data, and the broker words it (2026-12-25, #928)

Only the broker holds refs, so an adapter that wrote the refusal could not name the control to click, and it had to tell the agent to wait when waiting could not help. The adapter now sends what its hit test found in the page, and the broker looks up the refs, hides secrets and picks the way out. This changed `AdapterError` in `schema/adapter.json`, so the protocol took a new major. A second request that asks what covers the ref was rejected because the page can change between the refusal and the question.
