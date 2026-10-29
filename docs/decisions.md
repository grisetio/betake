# Product direction

## Long-term goal

live-web should give agents every capability of human web browsing while being fast and efficient for both the computer and the agent. On the computer, that means low CPU and memory use. For the agent, it means efficient context, tool calls, and tokens. It should match or beat standard search and fetch APIs while offering human-quality browsing in parallel through subagents.

Human capability is the floor, not the ceiling. Agent web tools fail when they limit what agents can do, so any task a person can do on the web should be doable through live-web, and where a machine can do it better, live-web does it the machine's way: reading the data behind a rendered page, keeping media in its original form, and creating through exact inputs where a person would drag by eye.

Human-quality browsing means capability, not imitation. live-web does not need to behave like a person. It must browse without triggering protection mechanisms that hinder browsing or lead to restrictions or bans on logged-in accounts. This constraint holds while everything else is optimized. An efficiency gain that increases challenges, blocks, or account risk does not advance the goal. Detection outcomes are measured and reported by target, never claimed universally.

## Choosing the means

The model-facing interface, backend, and browser engine are chosen by how well they serve this goal and how much room they leave for optimization. The CLI may give way to MCP or another interface if evidence shows that it is more efficient for agents.

Camoufox remains the short-term engine while live-web validates the broker, ownership, takeover, and observation stack around it. Keep it as an unchanged dependency. The first requirement that needs browser-engine changes starts the switch to an open, patchable Chromium build, such as fingerprint-chromium, driven by a minimal CDP driver that live-web owns. Do not patch Camoufox. Proprietary builds whose licenses forbid modification, such as CloakBrowser, are excluded.

The [October 3 engine assessment](research/engine-matrix-2026-10.md#engine-assessment) supports this choice. On the targets that separated engines, Camoufox tied the best Chromium configurations. No engine passed DataDome reliably from the tested egress. Chromium leaves more room when live-web needs engine changes, but the measurements do not justify switching today.

## Rendering mode

The browser runs headless. A headed browser opens windows that take focus and compete with the user's screen, which makes it unusable as a background service. Hidden headed windows also stall pointer input. Human takeover, which needs a visible browser, is deferred and will need its own design.

The [headless detectability study](research/headless-detection-2026-10.md) found no headless label exposed to pages. Headless still changes the display the browser reports, so the identity must present one consistent device. Sites bind logged-in accounts to the device they observe, so the browser presents one common device that never changes between launches, and moving to it is a single device change for those accounts. Challenge rates are measured per site in real use rather than assumed.

## Model-facing interface

The agent states what it wants and live-web decides how. Work with one right answer belongs to deterministic code: sessions, tabs, popups, consent banners, waiting for pages to settle, re-finding elements after re-renders, pacing, and recovery. The agent spends context only on decisions that need judgment, receives guidance only when it needs it, and never spends a call working around the tool.

Most agent browsing is search then read, so both are single calls, and reads can run in parallel within one call. Reading a page marks its links, buttons, and form controls, and the media it can save, with the refs that act on them, so acting on a page needs no separate observation; controls keep the bounded ref budget before media. Actions report what they changed, so an agent does not re-observe the page after each step. Interactive commands remain for work that needs them. Interface changes are judged by measured tool calls, tokens, and task success on a benchmark of real tasks. The guidance agents load is generated from the same registry as the CLI help, so it can never describe a command the CLI lacks, and the benchmark measures exactly what agents receive.

When meaning is visual, the agent sees the page as a person would: an unaltered image, with its refs listed beside it as boxes in that image's pixels. Nothing is drawn over the page, because labels on the image hid the small targets agents most needed to see and gave no benefit in the October 2026 benchmark. Points and drags use the pixels of the image the agent last saw, and an element keeps its ref however many times it is looked at.

Confirming a deletion or answering a prompt is the agent's decision, so a dialog its action opens stays open and comes back in that action's report. A dialog that has only one answer, such as an alert, is dismissed and reported at once. An open dialog blocks every read of its page, so a dialog that no command answers is dismissed when the session next uses the browser. The report that leaves a dialog open warns of this, and the command that dismisses it says so, because an agent that misses either answers a dialog that is already gone.

The agent's own CLI reads any file it gives to a page, with the agent's permissions, so an agent can upload only what it could already read and a sandbox around it still holds. The broker never opens a path an agent names. It refuses files inside live-web's own state, such as the profile, journal, captures and credentials, so that neither a page nor a slip can send them out. It keeps file contents out of the journal and every other record.

A file a page downloads is kept, as it would be for a person, and the report says where. live-web stores it owner-only with its other captures, under the same size limit and expiry, and cancels a download that outgrows the limit while it runs. A download is page data: its contents and name stay out of the journal and every other record, and as part of live-web's state it cannot be uploaded back out until the agent copies it somewhere of its own.

The data behind a page is read from what its tab already holds: the JSON responses it received and the data its markup embeds. live-web sends no request and runs no code in the page to get it, so reading data adds no load and nothing the page can observe. A request the page has in flight may still return data, so reading waits briefly for it and says how many are still loading rather than reporting data the tab has not yet received as absent. Received bodies stay in broker memory, bounded per tab, and leave with the document that received them. Tokens, cookies, passwords, and similar secrets are blanked before anything is kept, and page data stays out of the journal and every other record.

Media a page shows is saved in its original form, not as a screenshot of it: an image at the largest source the page offers, and a canvas as the browser drew it. live-web reuses the bytes the tab already received. A source the page never loaded is loaded in the page the way the page would load an image, at the address the page wrote and with the site's pacing, because a separate client would look unlike the browser and a page's service worker sees the address of every image its page loads. When the browser answers that load from its image memory cache, or the site only confirms that the browser's cached copy is unchanged, the browser does not expose those bytes, and `save` says so rather than reading them with a request unlike the page's or saving a screenshot. A canvas is captured from the screen rather than by script, so the page cannot observe it and nothing can refuse it. Saved media is kept like a download.

## Sessions

Every agent session gets its own browsing space just by using live-web. The harness identifies the session through the environment; the agent never creates, names, or passes it, and a caller without a session identity shares one default session. Sessions keep agents from colliding, not from a hostile local process, because every caller already runs as the same user, so agent commands need no credential. Operator commands keep theirs, and agents are never given it.

A session sees and acts only on its own tabs, and another session's tabs and refs are unknown to it. Sessions run concurrently and wait on each other only where the browser cannot run two operations at once. A session holds at most 8 tabs. After 30 idle minutes its tabs close and release their memory, and its next command continues it. After 24 idle hours the broker forgets the session entirely, and its next command starts a fresh one. The browser itself starts when an agent first needs it and stops once every session is idle, so it costs nothing while unused; only an operator stop keeps it down.

A session can also browse privately, for a page that should not see the user's accounts or another session's sign-ins. Private tabs run in a second browser without a persistent profile, so they cannot read the profile and nothing they do is written to it. Each session's private tabs share one cookie jar, which no other session and no signed-in tab can see. The jar is discarded when the session's last private tab closes, or when the session is reclaimed or forgotten, so a private tab that reopens after reclamation or a restart starts empty at its last URL. A tab stays private for life and is never handed to another session. Private is not anonymous: the second browser presents the same device, add-ons, prefs and pacing as the signed-in one, because a second device seen from the same address is itself a detection signal. Sites still see the user's address and device and can link the visit to the user. The second browser starts with the first private request and stops shortly after the last private tab closes. Its failure drops only private tabs and never restarts the signed-in browser. It starts with a fresh profile each time, so cookie-banner rules and the content blocker load cold. Private page loads reach the journal only as any page load does. The temporary profile carries no mark of this installation, so a leftover from a broker that died is left alone rather than terminated on a guess.

## Site pacing and challenges

Agents gain speed from parallel work across sites, never from pushing one site harder. Each site and each logged-in account has fixed limits, stricter for accounts, because the detection threshold is invisible and finding it live means crossing it from the user's own address. Any block, and any challenge the tool could not clear, pauses automated traffic to that site for a growing cooldown, and the agent is told when the site is available again. Limits loosen only when the detection report shows a site stays clean.

The tool handles challenges before anyone else: it waits out automatic checks and answers single-click checks with realistic input. The agent does not solve puzzles, because failed or unusual attempts escalate and put accounts at risk. Puzzles that cannot be avoided go to the human as the last resort.

## Detection measurement

Challenge and block rates are measured per site from real use, because no lab target predicts them. The local journal records the registrable domain and a challenge classification for each page load. It never records full URLs, titles, or page text; the classifier reads them only in memory. Domains stay on this machine: they appear in the local journal and in administrator reports, never in exported logs.

## Browser failure and recovery

Recovery discards every session's open tabs and refs, so it needs proof that the browser is gone. A failed request is attributed to the page, the target, the deadline, or the transport, and each has its own stable error. Only a failed liveness probe turns a suspect failure into a browser restart. Otherwise the typed error returns and the browser, tabs, and refs stay as they were.

The broker owns restarts. A browser that is not healthy is never reported as running, requests fail fast with retry guidance instead of queueing behind a restart, and repeated failures back off without ever giving up. A crash loop costs a bounded restart rate rather than a permanently dead browser that only an operator can revive, and agents never need an administrator command to continue a browser that crashed. A browser that fails to launch several times in a row usually has a fault in its host, such as a read-only or full disk, that no retry will fix. Agents then get a stable error saying that the operator must act, with no retry hint, so they stop looping. Supervision keeps retrying, and the first launch that succeeds ends the error. The operator sees the last failure's class, time, and count in status, as a fixed class that never carries messages, paths, or page data. An operator stop is an instruction that supervision must not undo.

A frozen browser can still own its profile, so live-web releases a profile only after the browser's process tree is confirmed gone, escalating from a graceful close to termination when it hangs. A restart that cannot confirm the exit counts as failed and never launches a second browser on the same profile.

A browser restart or idle reclamation closes a session's tabs but keeps its place: each tab reopens at its last URL with the same ID when the session next uses it. Last URLs live only in broker memory, so a broker restart starts sessions fresh. Refs do not survive, so the first response a session receives afterwards says once that its earlier refs are gone, and repeated restarts before that response collapse into one notice. The notice names tabs by ID only and never carries page data.

The broker is the browser's owner, so a broker shutdown ends the browser with the same confirmed exit, within the same bounds. A broker that died without cleaning up can still leave a browser holding the profile. The next broker terminates such a leftover only when it is provably this installation's browser on this profile, orphaned, and the broker holds the profile lock. Anything less certain fails the start as a profile in use and leaves the process alone, because a wrong signal costs more than a delayed start and supervision retries anyway.

## Changing direction

A requirement needs an observed failure, a real consumer, or a measured cost. Architectural completeness alone is not evidence.

These decisions may change when evidence shows that the change moves live-web closer to the long-term goal. Record the replacing decision here. Research recommendations do not become requirements merely because they appear in a report.
