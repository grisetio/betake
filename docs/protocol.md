# Protocol v1 contract

This page is the language-neutral reference for protocol v1.x over the broker's private Unix socket. Client authors need only this page and the fixtures; Python module paths are private. The package semantic version and the protocol version are separate: package 0.1.0 speaks protocol 1.0.

Protocol v1.x is one of the two supported public interfaces, next to the CLI contract. Request lifecycle, deduplication, events, and the broker behavior around them land under the same major in later work; this page covers framing, decoding, roles, handshake, negotiation, errors, and compatibility, which are settled now.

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

On rejection the connection sends one typed error frame and closes. The connection-level code is `protocol_violation`, which is deliberately not one of the stable operation error codes:

```json
{"type":"error","error":{"code":"protocol_violation","detail":"invalid_utf8: payload is not valid UTF-8"}}
```

The `detail` starts with one of these violation reasons: `invalid_utf8`, `duplicate_key`, `non_finite_number`, `malformed_json`, `malformed_frame`, `not_an_object`, `frame_too_large`, `invalid_handshake`. `malformed_frame` covers an incomplete prefix or a byte-count mismatch. Reasons are diagnostic text, not a stable contract; parse the `code`.

## Connection roles

A connection declares exactly one role in its handshake: `command` or `events`. Command connections carry request lifecycles; event connections carry one scoped subscription. The roles are separate connections and a handshake cannot claim both.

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

## Negotiation

The broker selects the highest minor that both sides support under one shared major. A major mismatch or an empty minor intersection fails with a typed `incompatible_protocol` error before any request executes. Negotiation happens once, during the handshake.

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
| `browser_state_changed` | Browser state changed under the request; re-observe before acting. |
| `not_running` | The browser is stopped. |
| `browser_crashed` | The browser process crashed during the request. |
| `unknown_outcome` | The action may have started; inspect state instead of replaying it. |
| `stale_ref` | The referenced element no longer exists. |
| `not_found` | Unknown or foreign identifier. |
| `output_too_large` | Full output exceeds the ceiling; narrow the request. |
| `unsupported_operation` | The operation does not exist in the negotiated minor. |
| `incompatible_protocol` | Major mismatch or empty minor intersection. |
| `identity_incompatible` | The identity record is missing, corrupt, or incompatible. |
| `profile_in_use` | The profile lock is unusable. |
| `import_recovery_required` | Cookie-import rollback could not be verified. |

Operation errors are delivered with the request lifecycle, which later work defines; the fixtures pin the typed error shape `{"type":"error","error":{"code":...,"detail":...}}` at the connection level.

## Fixtures

`fixtures/protocol/v1/` holds the retained, language-neutral fixtures, one directory per shipped minor plus `manifest.json`. The manifest pins the major, the retained minors, the frame limit, the stable error codes, and the fixture index. Each fixture records a `kind`:

- `handshake`: a valid `hello` or `welcome` message with its exact frame bytes (`bytes_hex`, hex-encoded).
- `malformed-frame`: bytes that a receiver must reject, with the violation reason.
- `negotiation`: a client range and a broker range with the selected version or the expected `incompatible_protocol` failure. Broker ranges in these vectors describe the ranges being negotiated, not today's shipped minor set.
- `error-code`: one stable code with an example typed error frame.
- `operation`: an operation name and negotiated minor with `available` or `unsupported_operation`.

Replay means: decode `bytes_hex` and compare against the recorded message, or assert the rejection. The retained set must keep replaying against every future v1.x implementation.

## The Python seam

`live_web.protocol` implements this contract with `encode_frame`, `decode_frame`, `FrameDecoder`, `Handshake`, `HandshakeResult`, `negotiate`, `ensure_operation_available`, `ProtocolError`, and `ProtocolViolation`. The seam exists for the broker, the CLI, and protocol tests; it is not a public SDK.
