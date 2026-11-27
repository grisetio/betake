# Direction

The direction the user set on 2026-11-15. Its order and progress are tracked in #539.

## One browser for agents (2026-11-15, user)

Betake becomes the one browser an agent needs, covering what Playwright MCP, Chrome DevTools MCP and T3's preview do. The limit is anything that would make betake look like a bot when it browses as the user.

## Signed-in and lab tabs are separate kinds (2026-11-15, user)

The broker enforces the kind of a tab, and the registry declares which kinds each command runs on, so the generated skill and help tell the agent before it calls. Lab commands open their own tab. A call aimed at the wrong kind is refused before it touches the page, naming the command that works. The agent must never discover the split by failing, because every failed call costs a turn ([Agent experience](../../AGENTS.md#agent-experience)). The split is structural rather than guidance, because a page can talk an agent into a call that the skill advises against.

## What each kind may do (2026-11-15, user)

- Added: a list of network requests, console errors, read-only style inspection (computed style, box, font and colour for a ref), and light or dark appearance and desktop-range window sizes set when a tab opens. A page cannot observe the first three. The last two are states a person on this machine can produce, and setting them at open avoids a change mid-page.
- Refused on signed-in tabs: arbitrary JavaScript evaluation, because it puts agent-written code inside a signed-in origin; user-agent emulation, because betake never claims a device it is not; and throttling.
- Throttling is allowed on lab tabs.
- Lighthouse runs only on the Chrome lab engine, because its scores are defined on Chrome.

## Lab engines (2026-11-15, 2026-11-20, user)

Chrome for Testing comes first, stock and pinned; WebKit, in Playwright's build, follows behind the same seams. A lab engine never has a profile or accounts and loads only the user's own targets. The signed-in browser runs no remote protocol so that it stays undetected; a lab engine has nothing to hide, so a remote protocol may drive it. Signed-in browsing stays on patched Firefox ([Browser](browser.md#patched-firefox-for-the-users-accounts-not-chromium-or-chrome-2026-10-31)).

Driven from Rust (2026-11-20, user): Chrome is driven over CDP, and WebKit over the protocol of Playwright's WebKit build, each through a client written in Rust rather than through Playwright, so that every adapter is in one language behind the same wire seam.

Rejected:

- Patching Chrome, because a lab engine should show what visitors see.
- Installed Google Chrome, because its version cannot be pinned.
- Edge and Brave, because they share Chrome's engine and add no coverage.
- Playwright as the lab driver (2026-11-20, user), because it would keep a second language and runtime behind the adapter seam.

## The lab network is default-deny (2026-11-15, user)

A lab engine's whole process tree runs in an OS sandbox whose only network route is a proxy the broker owns, and the proxy admits only the user's targets. Everything else fails: embeds, WebSockets, WebRTC, DNS, updates and telemetry. The command's result lists the blocked hosts. Only the user can allow an extra host, in configuration, so an agent a page manipulates cannot widen it. The user requires this to be airtight: a lab page that embeds a CAPTCHA or a third-party sign-in must not expose the user's address to that vendor, and a list of vendors to block can never be complete.

On macOS the user accepted one exception on 2026-11-26 (user): Seatbelt cannot keep the proxy port to loopback, so a program on the Mac that listens on that port at another of its addresses is reachable too. Nothing the engine sends leaves the Mac. [Lab](lab.md#macos-the-proxy-port-is-open-on-every-address-of-the-mac-and-the-user-accepts-it-2026-11-26-user) records the constraint.

## Design sessions (2026-11-15, user)

On request, lab tabs show in real windows on the same machine, at full frame rate and with the browser's own DevTools. The stream stays for remote use. Visual tools, such as an element picker, live in each engine's adapter, so they work on a window or a stream.

A timeline gives the agent the user's actions as steps, with their consequences and stills at key moments, because the agent needs what happened rather than a video. It is compact by default and expandable on demand. It covers lab tabs only, is held in session memory only, and never records password fields.

Both amend earlier rules, and the exceptions are recorded with them: [windows](browser.md#headless-2026-10-26) and [typed text](records.md#what-pages-and-the-user-say-is-not-recorded-2026-10-31).

## Architecture (2026-11-15, 2026-11-20, user)

The core moves to Rust one component at a time, behind behaviour tests at the CLI and protocol boundary and a driver interface that is a wire protocol with one process per engine. Tests that reach into Python internals cannot follow a rewrite, and the knowledge of which behaviour is right lives in the tests. In Rust, tab kinds, capabilities and the session state machines become types the compiler enforces.

The rewrite has started (2026-11-20, user, #552). Everything moves to Rust, and the work goes in this order:

1. CLI boundary tests that run against the binary BETAKE_BIN names, passing on Python first, because they are the only check that a Rust component behaves as the Python one did.
2. A Rust CLI, because it is the smallest component with the whole boundary in front of it, and it talks to the Python broker over the frame protocol that `betake-protocol` ports.
3. A driver adapter protocol, a fake adapter and a controllable clock, so that the broker can be tested without a browser or waits on the wall clock.
4. A Rust broker driving Firefox through the Python Firefox adapter, so that the broker changes language while the browser code stays as the live gate proved it.
5. A Rust Firefox adapter, last, because every change to it needs the live gate.

Python feature work is frozen. New features, including #540, #541 and the lab work from #544 on, are built in Rust only, and Python gets bug fixes until its component is replaced.

These stay in another language:

- The Firefox extension and the viewer's JavaScript, because they run inside the browser.
- The Go tailnet helper, because tsnet and pion are Go-only.
- The build scripts in `engine/`.
- The Python test suites, as the parity oracle until the port is done, because porting the tests together with the code would leave no independent check.

Rejected:

- Zig, because it is before 1.0 and leaves memory safety to the programmer.
- Go for the core, because it has no exhaustive variant types.
- TypeScript, because a long-running daemon holding the user's signed-in browser benefits from one static binary and stricter guarantees.
- Rewriting the engine, for identity, web compatibility and security response: a new engine is a crowd of one, the web is tested against three engines, and nobody would issue its security fixes.
- Stripping Firefox, because removals conflict with every release and change what pages can observe.
- Porting without boundary tests (2026-11-20, user), because they are the only parity oracle.
- clap (2026-11-20, user), because its help and error text cannot match the text the registry generates.
- A rust-toolchain.toml (2026-11-20, user), because devenv.lock already pins the toolchain, and a second pin would drift from it.
- A nixpkgs input or a lock file for `flake.nix` (2026-11-20, #620), for the same reason: the flake fetches the nixpkgs that `devenv.lock` pins, so the compiler the checks run is the compiler that builds what ships. It imports the nixpkgs that devenv-nixpkgs pins with devenv-nixpkgs' overlays and without its patches (2026-11-25, #677), because applying patches is import-from-derivation, which the Oracle check refuses; a patch that reaches the Rust toolchain would part the two compilers.
- crane or a vendored crate directory for the Nix package (2026-11-20, #620), because `Cargo.lock` already carries each crate's checksum and `deny.toml` forbids the git dependencies that would need a hash kept by hand.
- Fully static Linux binaries as the default package (2026-11-20, #620), because static means musl, whose allocator is slower where the broker measures images and whose compiler nixpkgs does not always cache, and because under Nix a binary's closure is exact either way. The default package links the C library and nothing else, which is the one rule macOS can also keep, and a static output stays buildable so that the cost can be measured.

## Performance (2026-11-15, user)

Performance comes from small gated patches that skip work nobody observes, ranked by a profile of memory and CPU across 20 tabs, each paired with a check that nothing a page can read changed. Replacing Firefox's desktop interface with a minimal shell around the same engine needs a spike before it is a plan.

## Not decided (2026-11-15, user)

- Session recording, which conflicts with [What pages and the user say is not recorded](records.md#what-pages-and-the-user-say-is-not-recorded-2026-10-31).
- Lab engines on public sites, which conflicts with [Private is not anonymous](interface.md#private-is-not-anonymous-2026-10-29): a second device seen from the user's address is itself a detection signal.
- iPhone Safari through the iOS Simulator, which conflicts with [Headless](browser.md#headless-2026-10-26): the Simulator draws its own window on the user's screen.
