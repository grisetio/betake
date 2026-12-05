# Handoff

## The person takes only the steps that are theirs (2026-10-29)

Some steps need the person: a sign-in, a code sent to their phone or mailbox, or a puzzle the tool must not attempt. A page that starts to look ordinary again ends nothing, because a sign-in often passes through several ordinary-looking pages. A handoff never lifts or shortens a site's cooldown, because the person is solving a step, not vouching for more automated traffic. After the tab returns, an action that names no ref waits until the agent has seen the whole page again, because the person may have left it anywhere (2026-11-12).

## Endings and history are the user's choice (2026-11-14, user)

Only the agent taking the tab back, a timeout or the tab closing ends a handoff; the view has no control that ends it. The viewing browser's own Back and Forward step the tab's history.

## Served on the tailnet, or on loopback without Tailscale (2026-11-18, 2026-12-05, user)

The view for a remote person is served only by betake's own tailnet node, because the agent cannot know which device the person will open the link on. A person who has not set up Tailscale can set `BETAKE_SERVE_VIEW_ON_LOOPBACK` to take handoffs in a browser on the same machine; a finished tailnet setup still serves the view.

## No second factor on the view (2026-11-12, user)

The agent can already act on the page through betake, so a passkey gate against it protected little and made the person verify at every handoff. Accepted risk: an agent holding the link could drive a tab whose site betake has paused.

## Why the view checks Host and Origin, and what listens on loopback (2026-10-29, 2026-10-31, 2026-12-05, user)

The Host check keeps a rebound DNS name from reaching the view, and the Origin check keeps another site the user visits from hijacking its stream. Every local process can reach a loopback port, so no browser driver listens on one outside the live test suite, and the view listens on one only when the person chose loopback handoff. Accepted risk: on that setup, a local process that learns the link can reach the view.

## The node's name stays neutral (2026-11-09)

The node's certificate publishes its name in Certificate Transparency logs, so the name must not identify the user or betake.

## The window fits the viewer (2026-11-12, user)

At the normal desktop size a phone showed links a few pixels tall. A resize is something a person does to a desktop window, and most sites answer it with their own narrow layout. Sizes stay ones a desktop window plausibly has, rounded to common steps, because a viewer's exact and rare size repeated across handoffs would help link sessions.

## Logins and pastes from the viewing device (2026-11-14, 2026-11-16, 2026-11-17, user)

A password manager on the viewing device fills the tab's login form; the person picks the entry there, because the manager sees only the view's address. A login field in a frame from another site takes no fill, because the person picks the entry by the tab's site. A paste made with the paste chord reaches the page as the viewing browser's own paste chord.

## Directions not yet built (2026-10-29, 2026-11-09)

The person chooses the stream's quality and rate. The first version leaves out a site's own passkeys, which need the platform authenticator; UI the browser draws itself, such as page dialogs, dropdown lists, date pickers, permission prompts and sign-in prompts; and native windows.
