# Credentials

How the agent signs in with the user's vault without seeing a secret. latch owns the vault, its approvals and its policy; betake asks it for one fill at a time over its broker socket.

## The agent asks for a fill, never for a value (2026-12-11, orchestrator for the user)

An agent that reads a password can leak it into any later output, so `betake fill @REF --secret KIND` reports the outcome without revealing the value. The broker checks the origins the browser reports before it asks latch, and latch checks them again, so a page that lies to one still meets the other.

Rejected: a command that prints a secret for the agent to type, and letting the agent name the origin, because a prompt-injected page could then ask for any site's login.

## The agent drives the sign-in one field at a time (2026-12-12, orchestrator for the user)

The agent finds the fields, fills each with `betake fill @REF --secret KIND`, and submits the form itself, as it does any other step, so a sign-in with an extra step, such as an account picker, a code field or a consent page, needs no special support. betake no longer guesses a page's sign-in form, submits it, waits for the result or clears fields after a failed submit.

Rejected: a login command that found and submitted the form and presented passkeys. It guessed wrong on sign-ins with more than one step, reported a failed submit where the agent could have gone on, and kept page-specific form rules and a virtual authenticator in every engine that only it used.

Accepted risk: a failed sign-in can leave a filled password in the page. The broker still masks that field in every read and look, and scrubs the value from every result.

## Trust scripted sign-in, not its native fallback (2026-12-25)

An omitted method is common on sign-in forms whose script sends a request body. It is not evidence that the site meant to send credentials in a URL. An explicit GET, including a submit button's override, is different. Refuse it as an unsafe form, not a vault or origin mismatch.

For an omitted method, require the browser to block native form submissions before entering any secret. A document policy survives removal of the policy element and replacement of the form. It leaves submit handlers and scripted requests available. A submit listener can miss a direct programmatic submission. Guessing whether a handler will cancel the event fails if the handler throws. Changing GET to POST alone risks sending credentials to an unintended endpoint.

Firefox checks the policy before it encodes the query. In the Chrome lab, the blocked URL in a policy violation event already had a query. There the browser also needs a body encoding behind the policy, and a way to discard form data if the form reverts to GET. Discarding all form data would also empty the scripted request.

Removing the submit button immediately after requesting submission let an empty GET through in Chrome. Cancel the event as it bubbles to the root, before the browser starts a native submission. Cancelling during capture makes site handlers that skip already cancelled events ignore the sign-in. Keep the policy and the encoding guard because direct submissions and events that stop propagating can bypass the listener.

Accepted cost: the policy blocks other native forms in the same document, including POST, until a fresh navigation or reload. In Chrome, scripts see a POST method on the guarded form and listeners that run after the guard see a cancelled event. Scripts that ask for data from other GET forms in the same tree receive no entries. Limiting that protection to the original form exposed a query when a replacement form took over the filled input.

The approved origin must still be trusted with the value. Script that reads it can construct its own URL or send it elsewhere, just as on a POST form.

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

latch renews its cookie sessions from the signed-in browser, so a broker launched with a cookie domain list and a cookie socket path answers latch's `session.read_cookies` lines there, only for listed domains and named cookies. It also accepts the legacy name `read_domain_cookies`, which latch's daemon still sends. The agent socket has no role or command that reads cookies, so an agent that can run any betake command still cannot read an allowlisted httpOnly cookie, and the cookie socket speaks latch's own NDJSON instead of the agent protocol.

Rejected: a vault role on the agent socket, because every agent already holds a connection to that socket and one role check would be all that stands between it and the session cookies.

Accepted risk: any process of the user can connect to the cookie socket and read the listed cookies. It could read the browser profile directly anyway.

## latch sees the session value the client sent, not betake's hashed session id (2026-12-11, updated 2026-12-13, orchestrator for the user)

latch ties an approval or captured secret to the agent session that asked, and T3 Code matches that session to its thread and revokes a thread's approvals and captures by the thread id. For blind capture (and for `betake fill @REF --secret KIND` when `LATCH_SESSION_ID` is set), the client sends a per-request `vault_session` in `hello` resolved with latch's own precedence: `LATCH_SESSION_ID`, then `T3CODE_THREAD_ID`, then `T3_THREAD_ID`, else `cli-session`. `BETAKE_SESSION` continues to isolate betake tabs without overriding latch's session identity. When no `vault_session` is sent by a raw client, the broker falls back to `hello.session` or `session-default`. Tabs, the journal, files and nonces stay keyed by betake's hashed session id (with `vault_session` included in nonce keys when present).

Rejected: sending the hashed id and having latch or T3 Code hash thread ids to match it, because that ties both to betake's hash; and folding `LATCH_SESSION_ID` into `BETAKE_SESSION`, which would break tab isolation.

## Blind secret capture hides the tab before an irreversible reveal (2026-12-13, orchestrator for the user)

One-time API tokens shown on creation screens (such as Cloudflare's token confirmation screen, which displays both the raw token and a `curl` command containing it) cannot be observed with an ordinary `click` and `read` without leaking the token into model context. `betake capture reveal` preflights `capture.check` against latch (refusing when locked, unreachable, cross-origin, or at zero `available_slots`) before clicking, enters a tab-scoped blind mode that suppresses `ActionChanges`, screenshots, raw text, `betake tab list` titles and queries, dialog text, and diagnostics snapshots, and returns only value-free candidate metadata and refs. `betake capture @REF` reads DOM values or triggers a headless-only Firefox `Services.clipboard` copy click under the input lock, learns any candidate of at least 8 bytes into `Secrets` before submitting `capture.submit`, and holds a valid unsubmitted value in a zeroizing per-tab slot for retry if latch is temporarily locked or full. `look` remains blocked on a document that revealed a secret even after `betake capture end` until navigation or tab close.

Rejected: an atomic click-and-auto-capture command without candidate selection, which guesses wrong on screens with multiple code blocks or confirmation modals; and page-world JavaScript clipboard hooks, which are detectable and unnecessary in headless Firefox where `Services.clipboard` uses Firefox's in-process headless clipboard.

Accepted risk: clipboard capture relies on exclusive input serialization and origin checks in headless Firefox rather than a Firefox C++ clipboard-writer patch; a background page timer from another tab writing to the clipboard during the capture window could race it. Non-headless Firefox and lab engines refuse clipboard capture.
