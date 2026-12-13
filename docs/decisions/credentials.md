# Credentials

How the agent signs in with the user's vault without seeing a secret. latch owns the vault, its approvals and its policy; betake asks it for one fill at a time over its broker socket.

## The agent asks for a fill, never for a value (2026-12-11, orchestrator for the user)

An agent that reads a password can leak it into any later output, so `betake fill @REF --secret KIND` reports the outcome without revealing the value. The broker checks the origins the browser reports before it asks latch, and latch checks them again, so a page that lies to one still meets the other.

Rejected: a command that prints a secret for the agent to type, and letting the agent name the origin, because a prompt-injected page could then ask for any site's login.

## The agent drives the sign-in one field at a time (2026-12-12, orchestrator for the user)

The agent finds the fields, fills each with `betake fill @REF --secret KIND`, and submits the form itself, as it does any other step, so a sign-in with an extra step, such as an account picker, a code field or a consent page, needs no special support. betake no longer guesses a page's sign-in form, submits it, waits for the result or clears fields after a failed submit.

Rejected: a login command that found and submitted the form and presented passkeys. It guessed wrong on sign-ins with more than one step, reported a failed submit where the agent could have gone on, and kept page-specific form rules and a virtual authenticator in every engine that only it used.

Accepted risk: a failed sign-in can leave a filled password in the page. The broker still masks that field in every read and look, and scrubs the value from every result.

## Only a completed fill lets a chained submit run (2026-12-13, orchestrator for the user)

`betake fill @REF --secret KIND` exits nonzero for every status except `filled`. A submit chained with && cannot send an empty form while approval is pending, the item is ambiguous or the fill is refused. Plain text and `--json` keep the full result on stdout so the agent can decide what to do next.

## An ambiguous item lists what distinguishes each candidate (2026-12-13, orchestrator for the user)

Names alone may leave the agent unable to choose with `--item`. Alongside each candidate's shortest unique id prefix and sanitized name, `ambiguous_item` can show validated metadata without field values (`fields`, `match_kind`, `saved_host`, `revision_date`, `has_passkey` and `requires_approval`). The broker drops arbitrary vault messages.

We accept that a name can say more than the user meant an agent to see, such as the name of their bank.

## Filled fields stay masked even when the value scrubber forgets a code (2026-12-13, orchestrator for the user)

The broker masks every filled input for the life of its document, including username fields, each box in a split code and any replacement nodes. A page can copy a secret into a title or URL, so the broker also scrubs common encodings of the value from results, warnings and diagnostics.

The global scrubber skips usernames because removing an email address or handle corrupts unrelated pages. It forgets TOTP codes after 120 seconds so old six-digit numbers do not hide unrelated text indefinitely.

We accept that a page can expose an expired code by echoing it outside a masked field. The broker keeps longer-lived secrets in memory until it stops. An encoding it does not recognize, such as a hash or a value split across two strings, passes through.

## latch reads cookies on a socket of its own, not through the agent socket (2026-12-11, orchestrator for the user)

latch renews its cookie sessions from the signed-in browser, so a broker launched with a cookie domain list and a cookie socket path answers latch's `read_domain_cookies` lines there, only for listed domains and named cookies. The agent socket has no role or command that reads cookies, so an agent that can run any betake command still cannot read an allowlisted httpOnly cookie, and the cookie socket speaks latch's own NDJSON instead of the agent protocol.

Rejected: a vault role on the agent socket, because every agent already holds a connection to that socket and one role check would be all that stands between it and the session cookies.

Accepted risk: any process of the user can connect to the cookie socket and read the listed cookies. It could read the browser profile directly anyway.

## latch sees the session value the client sent, not betake's hashed session id (2026-12-11, orchestrator for the user)

latch ties an approval to the agent session that asked, and T3 Code matches that session to its thread and revokes a thread's approvals by the thread id. So the broker sends the session value from the client's hello, such as `T3CODE_THREAD_ID`, as `session_id` in `list_for_origin` and `resolve_fill`, and sends `session-default` only when the client sent none. The value is already checked at hello to be at most 256 bytes of printable characters. Tabs, the journal, files and the nonce held across an approval stay keyed by the hashed session id, so a retry after approval reuses its nonce whatever latch is told.

Rejected: sending the hashed id and having latch or T3 Code hash thread ids to match it, because that ties both to betake's hash.
