# Adapters

The driver seam as a wire protocol, one process per engine, toward the [architecture direction](direction.md). The schema in [schema/adapter.json](../../schema/adapter.json) states the rules; these entries hold why.

## One ordered stream, events before the result they belong to (2026-11-20)

An adapter writes events and results on one stream, in the order they happened, and writes the events a request caused before its result. A broker that reads up to a result therefore holds everything that happened before it, and the `sync` request gives the same point on demand. A second connection for events was rejected because nothing would then order an event against a reply, and the broker reads what a take call returns right after the call that caused it. Polling with take requests was rejected because each poll costs a round trip on every agent command.

## Synchronous driver members are answered from events (2026-11-20)

The take calls, `open_dialog`, `held_pointer`, `requests_in_flight`, `page_load_tab_ids` and `launch_configuration` are synchronous in `SemanticDriver`, so a round trip cannot answer them. The broker keeps them from events. The accepted cost is two events for each network request, which `requests_in_flight` needs to count.

## Bytes travel as raw attachment frames (2026-11-20)

The adapter protocol keeps the client frame codec and adds raw frames after a message, which its JSON names by index. Base64 inside the JSON was rejected because it grows a frame by a third and copies it again, at 60 frames a second. CBOR and protobuf were rejected because they need a second codec next to the client one, and JSON with frames is readable in a test failure.

## Snapshots are flat lists (2026-11-20)

A snapshot travels as entries with their depth, not as a nested tree. serde_json refuses nesting deeper than 128 by default and Python recurses about 1000 deep, and page trees exceed both.

## The schema is its own small format (2026-11-20)

JSON Schema describes documents but has no requests, events or capabilities, and protobuf brings the codec rejected above. A small format lets one test compare the schema with `SemanticDriver` and lets the Rust side generate its types from the same file.

## Deadlines travel with each request (2026-11-20)

The Python driver reads its deadline from a context variable the broker sets. An adapter process cannot see it, so each request carries the milliseconds left. The adapter enforces waits it is asked for; the broker owns the overall deadline and cancels when it passes, because only the broker knows how long the agent's command has.

## A stream open that succeeds across the broker's cancel is not a violation (2026-11-21, orchestrator under #552)

A `cancel` and the successful result of a stream open can cross on the wire: the adapter finished the open before the cancel reached it, and it ignores a cancel for a finished request. Neither side broke a rule. The broker therefore does not answer with `violation`, which would close the connection for a race no adapter can avoid. It reports the request as cancelled, since it had stopped waiting for the result, and sends `stream_close` itself, because it is the only side that knows the stream is unwanted. A cancelled stream open then still leaves no stream behind. Found in the review of #635.

## Values keep to portable domains, and the sender replaces lone surrogates (2026-11-20, orchestrator)

Integers are signed 64-bit, floats finite doubles, and strings Unicode scalar values, everywhere in a message, json values and object keys included, and a decoder refuses a message outside them. Python's JSON holds unbounded integers and lone surrogates, Rust's standard JSON and string types hold neither, and leaving the domains open would make Python's behaviour the contract. Pages can hold lone surrogates, and a page must not be able to make a command fail, so the sending side replaces each with U+FFFD rather than refusing to encode.
