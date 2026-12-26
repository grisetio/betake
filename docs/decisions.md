# Decisions

Why betake is built as it is, where code and tests cannot say: reasons, rejected alternatives, accepted risks, outside constraints, and directions not yet built.

- [Goal](decisions/goal.md): the long-term goal, and what it takes to change a decision.
- [Direction](decisions/direction.md): the 2026-11-15 direction: one browser for agents, signed-in and lab tabs, lab engines, design sessions, architecture, and the Rust rewrite, from 2026-11-20 to 2026-11-28.
- [Rewrite](decisions/rewrite.md): how the Rust rewrite is carried out: the order of the ports, which component owns what, what a port keeps, packaging, the switch and the way back.
- [Lab](decisions/lab.md): lab targets, the proxy and what it can see, the sandbox on each platform, their accepted risks, and the lab engines' builds.
- [Browser](decisions/browser.md): the engine and its release line, DRM, Safe Browsing, headless, unwatched tabs, WebGL on Linux, the presented device, recovery.
- [Interface](decisions/interface.md): looks, dialogs, uploads, page data and media, waiting for a page, search results, sessions, private tabs, matching names, acting by role and name, image addresses.
- [Pacing](decisions/pacing.md): site limits, how one fetch shares them, puzzle solvers, detection measurement, which challenges pause a site.
- [Handoff](decisions/handoff.md): handing a tab to the person, and where the view is served.
- [Records](decisions/records.md): what is recorded, and the terms for sending usage rollups.
- [Credentials](decisions/credentials.md): signing in with the user's vault without the agent seeing a secret, the agent driving each sign-in, naming ambiguous items, hiding filled values, and latch's cookie reads.
- [Adapters](decisions/adapters.md): the driver seam as a wire protocol: ordering, mirrored state, bytes, snapshots, deadlines.
- [Testing](decisions/testing.md): quarantining live cases that fail under load, when a change is done, and the test-only clock and harness roles.
