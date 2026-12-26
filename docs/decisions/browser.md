# Browser

## Patched Firefox for the user's accounts, not Chromium or Chrome (2026-10-31)

The browser that carries the user's accounts is Firefox with a small set of betake patches. It replaced Camoufox in November 2026 once it passed the same tests. Since 2026-11-15, the direction is for lab tabs, which never carry accounts, to run other engines ([lab engines](direction.md#lab-engines-2026-11-15-2026-11-20-user)). The October engine experiments, research pull requests #262 to #275, weighed the alternatives:

- Patched Chromium used less memory, 1640 against 2090 MiB for 20 tabs at a pixel ratio of 2, and streamed the handoff faster. Without Google's Widevine licence it can honestly present only as Chromium, which loses Chrome's larger crowd of real visitors, and its driver protocol is the surface detection research studies most.
- Unpatched Google Chrome holds gigabytes of graphics memory for windows opened during a session and needs a patch to keep its headless label out of workers.
- Firefox reached a steady 120 Hz with one small patch, builds in about an hour, and matches the Firefox family the user already browses with.

Memory, speed and fidelity are improved by patching Firefox, not by changing engine. Each patch stays independent so that it can be rebased every release or dropped. Proprietary builds whose licences forbid modification, such as CloakBrowser, are excluded (2026-10-03).

## No stand-in build, and a seven-day tolerance (2026-10-31, updated 2026-11-24, user)

No other build stands in for the patched one, because a different build presents a different device to the user's accounts and address. A Firefox security release the patched build has not caught up with is tolerated for seven days, because many people run a browser a few days old. Once seven days pass or Mozilla reports an exploited-in-the-wild flaw in a newer release, browsing emits a `security_update_pending` warning instead of locking or stopping the browser (2026-11-24, user). Accepted risk: signed-in tabs keep browsing on the older release until the patched build is updated.

## Rapid release, not ESR (2026-11-08)

The rapid line shows the version most Firefox users run, receives each security fix first, and needs one patch series. ESR runs a few percent lighter, which does not outweigh presenting a version few people use ([release-line study](../research/esr-or-rapid-2026-11.md)).

## No DRM (2026-11-08)

No published term lets a modified build run Google's Widevine module, and the module would run unverified, which licence servers can tell apart from Mozilla's build ([Widevine study](../research/widevine-licence-2026-11.md)). EME stays off through a setting any Firefox user can choose.

## The phishing list ships inside uBlock Origin (2026-11-09)

uBlock Origin holds every page load until its lists are loaded, so a slow list server would stall the agent's first tabs if a fresh profile had to fetch the Phishing URL Blocklist (#381).

## No Safe Browsing (2026-11-20, user)

The patched build goes without a Google Safe Browsing key (#343). uBlock Origin's phishing list already blocks known phishing URLs (#394), a key would tie the build to the user's Google Cloud project and Google's terms and send partial hashes of visited URLs to Google, and pages cannot see the difference. Accepted risk: no malware or unwanted-download warnings, partly offset because downloads stay in betake's storage.

## Headless (2026-10-26)

A headed browser opens windows that take focus and compete with the user's screen, and hidden headed windows stall pointer input. A person who must finish a step does so through a handoff instead.

Exception for design sessions (2026-11-15, user): on the user's request, a lab tab shows in a real window on the same machine, because a window gives full frame rate and the browser's own DevTools where a stream cannot. Signed-in tabs stay headless ([design sessions](direction.md#design-sessions-2026-11-15-user)).

## A tab nobody watches skips only work it would discard (2026-11-29, user)

An animating tab with no viewer took about half a core, most of it software WebRender copying tiles into a framebuffer that the headless widget throws away (#392). The cut skips that copy and nothing else, so the page keeps its full frame rate and cannot tell it apart from a watched tab. Rejected: Firefox's background-tab and occluded-window throttling, because the tab an agent works in would then run below the 120 Hz the identity claims, and a page can measure its own frame rate.

## WebGL on Linux through surfaceless EGL (2026-11-20, user)

Direction not yet built (#453): headless Firefox on Linux gets WebGL from a gated patch that creates GL contexts on Mesa's surfaceless EGL platform, or GBM on a render node. A Linux host running a betake broker browses with its own measured identity as a Linux desktop, and a desktop Firefox without WebGL is a detection signal, while maps and some puzzle widgets fail without it. One headless path keeps every headless patch applying. Rejected: Xvfb, which risks leaving headless mode and losing the input, screen and frame patches; and no WebGL.

## Clipboard reads are never granted (2026-10-29)

The browser's clipboard can hold what another site copied, so betake grants no page's clipboard read, and it fakes no refusal Firefox would not produce itself. Accepted risk: a page could notice input arriving while its read waits, where a person's click would have dismissed Firefox's paste button (#207).

## The user's own machine is the device (2026-10-26, 2026-10-30, 2026-11-10)

Sites bind logged-in accounts to the device they observe, and betake acts as the user from the user's own machine, so it presents that machine. The browser may be any real release of what it claims to be, because one person often runs several. The identity is never changed to get past a block. Moving to it was accepted as a single device change for the user's accounts.

## A Linux host without a desktop session presents the built-in display (2026-12-25, orchestrator under #931)

A server can have a television or monitor plugged in while its broker runs as a service, with neither `DISPLAY` nor `WAYLAND_DISPLAY` set. It browses with betake's built-in display, where it used to refuse as a machine that cannot be measured. No desktop draws on that screen, so no browser on the machine shows a page there. When either variable is set a desktop is running, and one that cannot be measured still refuses.

Rejected: the size from the kernel's list of modes for the plugged-in screen. The list names no refresh rate, scale or usable area, and the device the user's accounts see would change whenever the screen is plugged in or unplugged.

Accepted risk: a broker started on a desktop machine without the session's environment presents the built-in display instead of the user's own. `betake machine identity` then says that no display reaches the broker, and the browser's next start warns of the change.

## Recovery needs proof (2026-10-25, 2026-10-28)

A restart discards every session's tabs and refs, so it needs proof that the browser is gone, and a frozen browser can still own its profile. A browser that fails to launch several times in a row usually has a fault in its host, such as a read-only or full disk, that no retry fixes, so agents are told to stop. A leftover browser is terminated only when it is provably this installation's, because a wrong signal costs more than a delayed start.

Setup faults (2026-11-20, user): a fault in machine setup reports `identity_incompatible`, not `browser_cannot_start`, because retrying cannot fix an identity that cannot be applied (#536).
