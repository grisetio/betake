# Ideas: identity (L1) and attestation (L5)

Date: 2026-10-30. Evidence and recommendations, not requirements.

Part of the October 2026 vision ideas round. Theme: the device and browser identity live-web presents (L1), and the strategy for attestation and device binding (L5), which no input technique can beat. Ideas are ranked by chance of success: coverage today, durability over the next 12–24 months, then runtime cost and risk. Implementation time is ignored, and simplicity only breaks ties.

Builds on [#222](https://github.com/grisetio/live-web/pull/222) (reach), [#225](https://github.com/grisetio/live-web/pull/225) and [#229](https://github.com/grisetio/live-web/pull/229) (credentials), [#232](https://github.com/grisetio/live-web/pull/232) (detection and declared agents), [#234](https://github.com/grisetio/live-web/pull/234) (web stack), [#241](https://github.com/grisetio/live-web/pull/241) (offline detectors), [#239](https://github.com/grisetio/live-web/pull/239) (Juggler probe) and [#240](https://github.com/grisetio/live-web/issues/240) (window position). Their policy conclusions are not treated as accepted.

## Answer in brief

1. **The parity target decides L5.** The target is the user's everyday Firefox on this Mac and this connection. Firefox has no Private Access Tokens, no Device Bound Session Credentials and no Private State Tokens. Where the user's own browser lacks an attestation, live-web lacks nothing. Where an attestation needs the user's phone or a platform authenticator, a person is needed anyway, and the shipped handoff is the path. No technique should forge or transplant attestations.
2. **For L1, the most durable identity is one with nothing to catch.** Today live-web presents a generated device through Camoufox's spoofing layer. On the pinned build that device has four incoherences measured here, beyond the known Juggler tell. The highest-chance end state is an engine that reports the user's real Mac and real Firefox because it *is* that Firefox: a release build of the user's Firefox version, driven without Juggler, Marionette or CDP, with headless fidelity limited to the display.
3. **Driving is now the leading L1 discriminator, not the fingerprint.** A third-party report (camoufox#955) finds a DataDome device check that blocks every Camoufox and Playwright-Firefox configuration, the Juggler fix included. A stock Firefox driven only by a WebExtension passes 4/4 through the same egress. This is the strongest single argument for the engine change below.
4. **The digital twin and the consistency solver are the measuring stick, not the destination.** A one-time capture of the user's real Firefox from a loopback page gives the reference that every engine tier is diffed against. A solver that derives the identity from constants measured per build fixes what config can fix. That includes #240 on beta.36, but only by placing the window at (4, 3) under an auto-hidden menu bar.
5. **The signed lane stays a dormant, per-site option.** Signing reaches the welcomed lane and payment networks. An unregistered signature is classed as an unverified agent or an impostor, and a registered Agent signature is blocked by default on every Cloudflare domain migrated from "Block AI". Anonymous Bot Authentication and Privacy Pass ARC are the only designs that fit a per-user tool, and neither is deployed.

Recommended stack: see the [end of this report](#recommended-stack).

## Conditions

| Item | Identifier |
| --- | --- |
| live-web | `d54bf0a`; no `src` change |
| Camoufox browser | pinned `156.0.1-beta.36` from the user's Camoufox cache (`official/156.0.1-beta.36-0ad5663e`) |
| Python camoufox / Playwright | 0.5.8 / 1.62.0, through `devenv shell -- uv run --extra camoufox` |
| Host | macOS 26 (Darwin 25.5.0), Apple M4 Pro, 12 cores, built-in Liquid Retina XDR 3024×1964 (1512×982 at 2x) |
| Targets | One loopback page on `127.0.0.1`. Temp profiles, add-ons disabled, headless, production launch path (`AsyncCamoufoxTransport` with a fresh `new_identity`) |
| Web | IETF Datatracker, HN Algolia, GitHub and MDN browser-compat-data APIs with `curl`/`gh`. `live-web fetch --private` for mjtsai.com, scotthelme.co.uk, developer.apple.com, developers.cloudflare.com and chromestatus.com. No search engine, no #102 target, and no page of DataDome, Akamai, HUMAN or Kasada |
| Not touched | The user's Firefox, its profile, the user's broker and profile, and any signed-in session |

The agent shell's timer throttling (#85) held rAF at 9–12 Hz in every arm. That is an artefact of the shell, not a finding.

## Measured today: what config can and cannot make coherent

A loopback probe read screen, window, media-query, worker, WebGL, WebGPU and Juggler fields. Three trusted Playwright clicks recorded each event's `screenX − clientX` and `screenY − clientY`. Each arm was one fresh launch from the same generated identity, with one change.

| Arm | Change | `window.screenX/Y` | `mozInnerScreenX/Y` = event offsets | Other result |
| --- | --- | --- | --- | --- |
| prod (×2) | none | 240, 90 | 4, 89 | `colorDepth` 24, `(color: 8)`; `navigator.gpu` absent; Juggler worker constructs and then errors |
| pos-0-25 | `screenX/Y` 0, 25 | 0, 25 | 4, 89 | — |
| pos-4-3 | `screenX/Y` 4, 3 | 4, 3 | 4, 89 | Positions agree; the window top sits under the 25 px menu bar |
| chrome-64 | `innerHeight` = outer − 64 | 4, 25 | 4, 89 | `outerHeight` rewritten to inner + 86 by `camoufox/coherence.py` |
| host-true | 1512×982, `devicePixelRatio` 2 by config key | 0, 33 | 4, 89 | `(resolution: 2dppx)` **false**: the key spoofs the ratio but not media queries |
| host-true + pref | as above, plus `layout.css.devPixelsPerPx=2.0` | 0, 33 | 2, 86.5 | Resolution query agrees. The half-pixel inner offset cannot be met by an integer `screenY` plus the fixed 86 px chrome |
| cd30 | `screen.colorDepth` and `pixelDepth` 30 | — | — | `(color: 10)` agrees. `color-gamut: p3` and `dynamic-range: high` stay false |
| prod + `dom.webgpu.enabled` | WebGPU on | — | — | `navigator.gpu` present, `requestAdapter()` null |

Every arm agreed between worker and main thread on UA, platform, cores, languages and time zone. Request headers matched Firefox's.

Readings:

- **The event offsets are a constant of the build's headless widget.** No identity key moves them. On beta.36 the only config-only answer to #240 is to move the *reported* window to them: (4, 3), with the 86 px chrome that Camoufox enforces, under a screen whose `availTop` is at most 3. That means a menu bar set to hide automatically. It is coherent, but it describes a constructed device, not the user's. Beta.40 changes `availHeight` (per #239), so the constants must be re-measured per build rather than hand-set.
- **`colorDepth` 24 contradicts Camoufox's own ground truth.** `camoufox/coherence.py` records 30 for an Apple-silicon Mac, measured on stock Firefox 152 and the macOS default. The identity's WebGL renderer, "Apple M1, or similar", says Apple silicon. The headless screen hard-codes 24. The `screen.colorDepth` key fixes it coherently (cd30 arm).
- **WebGPU is absent where a real Mac has it.** MDN's compatibility data says Firefox exposes WebGPU on Apple-silicon macOS since 145 (Tahoe) and 147 (older macOS). The identity sets `dom.webgpu.enabled=false`, so a Firefox 156 that claims Apple silicon has no `navigator.gpu`. Turning it on gives a null adapter in headless. Neither state matches a real Apple-silicon Firefox; only a GPU-backed headless or a headed browser does.
- **Audio has a per-identity seed.** The identity sets `audio:seed`. Camoufox's maintainers closed camoufox#889 by removing audio noise, because stock Firefox's audio probe depends only on CPU architecture, so "a unique hash is something no stock Firefox has".
- **Version lag is a population signal.** Camoufox ships 156 and 158 while Firefox 159 shipped on 2026-10-27 (MDN data). Raising the UA version above the engine with `ff_version`, as camoufox#955's reporter did, makes a claim that feature detection can contradict.

## Ideas for L1

### L1-a. Fix the generated device's measured incoherences (Camoufox, config only)

- **Covers.** The four items above, plus the Juggler tell once the pin moves (#239). That is every static L1 tell measured locally so far.
- **Durability: low to medium.** Each fix makes a spoofed value agree with the others. Detectors keep adding cross-checks, such as the Worker-constructor probe that first exposed Juggler. #222 cites arXiv 2606.30119: "stealth and anti-detection mechanisms often increase detectability". This tier fixes what has already been found, not the next probe.
- **Mechanism.** `screen.colorDepth` 30. No `audio:seed`. Window geometry solved from the build's measured widget constants (L1-b). A deliberate WebGPU choice, recorded as a known residual.
- **Runtime cost.** None.
- **Risks.** Each fix is one more device change for signed-in accounts, so the fixes should ship together as one identity version, as #240 already requires.
- **Validation.** The probe above as a deterministic pinned-Camoufox test, asserting the invariants in L1-c.

### L1-b. Consistency solver with per-build constants

- **Covers.** Every value derived from another one, such as screen to avail area to window to inner viewport to event offsets, ratio to resolution query, depth to colour query, renderer to cores, GPU to WebGPU, and engine version to feature set.
- **Durability: medium.** Durable for relations, which do not change. Not durable against a new probe of something the engine cannot change, such as the inner-screen offset.
- **Mechanism.** Camoufox already ships a solver (`coherence.py`: rules with a check and an optional repair, cited to measured ground truth). It does not model the headless widget, which is why it enforces 86 px of chrome while the events say otherwise. live-web would add a qualification step: at each pin move, measure the build's fixed outputs (inner-screen offset, chrome height, colour depth, WebGPU adapter), then solve the identity's free values around them.
- **Runtime cost.** None at action time; one launch per build qualification.
- **Risks.** The solver can only move the reported device toward a constructed one. On beta.36 it must claim an auto-hidden menu bar.
- **Validation.** Re-run the probe on beta.40 or beta.41 and check that the solved identity passes every invariant.

### L1-c. L1 regression suite

- **Covers.** Measurement for every tier, which is what keeps them honest. It is not coverage by itself.
- **Durability: high.** It grows with each new probe.
- **Mechanism.** Four layers, all on loopback:
  1. **Invariants.** The cross-API relations from this report's probe, extended with Juggler, Marionette and remote-agent Worker probes, focus and visibility across two tabs, and fonts, voices and media devices.
  2. **Twin diff.** Every field compared against the captured reference from L1-d, with classes for identical, mode-constant, per-launch and timing fields, as in the [headless study](../headless-detection-2026-10.md#field-classification).
  3. **Open detectors.** Botscent and Double Agent, already bundled in #241. CreepJS is open source and can be served from loopback.
  4. **Stability.** Two launches across a restart, so that nothing is per-launch random.

  Public pages such as fingerprint-scan and CreepJS's hosted copy stay explicit and opt-in.
- **Runtime cost.** CI time only, about one minute per arm.
- **Risks.** Passing open detectors does not predict commercial ones (#241's limits).
- **Validation.** The suite is its own validation. Seed it with the two contradictions found here, which today's deterministic suite does not assert.

### L1-d. Digital twin: capture the user's real Firefox once and mirror it

- **Covers.** It defines the target exactly and finds every field the engine gets wrong. Mirroring covers whatever the engine can set.
- **Durability.** The capture is high, because it is ground truth. The mirror depends on the engine (see L1-e). Through Camoufox, the mirror is spoofing with true values: it inherits the spoofing layer's fragility, and some fields cannot be reached at all. Unreachable on beta.36: inner-screen offsets, colour gamut, HDR, a WebGPU adapter, canvas and WebGL readback, and the Firefox version.
- **Mechanism (design only; not run).**
  1. The broker serves a capture page on loopback, with the same token, Host and Origin rules as the handoff page.
  2. The user opens it once in their everyday Firefox and clicks once, which also yields real event offsets.
  3. The page collects the probe set: screen and avail area, ratio, depth, gamut, HDR, window geometry and chrome height, fonts from the probe list, voices, WebGL parameters, WebGPU adapter limits, cores, languages, time zone, colour scheme and motion preferences, Firefox version, and canvas and audio hashes for checking only. It posts them to the broker.
  4. The broker stores them owner-only, never in the journal.
  5. A re-capture is offered when the version in the installed Firefox's `Info.plist` changes. Reading an app bundle is not reading the profile.
- **What it buys beyond fidelity.** Device-intelligence products key accounts to devices; F5's persistent device IDs, for example, reach limited availability in Q4 2026 (#232). A twin is recognised as the user's known device rather than a new one. This is good faith in the literal sense: it is the same machine.
- **Runtime cost.** None after capture.
- **Risks.**
  - The agent's misbehaviour lands on the user's own device reputation. Pacing must stay stricter than the user's.
  - The capture is a full device fingerprint and is sensitive data.
  - Private tabs become linkable to the user's device. The decisions already accept the shared device.
  - This changes the accepted "one common device" decision to "the user's device", and the user must accept that change in `docs/decisions.md`.
- **Validation.** #222's E1: the user opens the capture page, and the diff against beta.36 and against each candidate engine is the result. It is cheap and decisive for choosing the engine.

### L1-e. Engine choice

| Option | L1 coverage today | Durability | Runtime | Main risks |
| --- | --- | --- | --- | --- |
| **Camoufox (status quo)** | Good on open detectors (#241). Juggler tell until beta.38+. The four incoherences above. Blocked by the #955 device check | Low to medium: a spoofing layer plus a Playwright driver; detectors probe both | Baseline | Version lags release by 1–3 majors. Upstream is the only source of driver fixes, and the decisions forbid patching it |
| **Honest Firefox**: a Firefox release of the user's version, driven by a privileged WebExtension over native messaging, headless | Real values everywhere except the headless display: screen size and ratio come from env and prefs, while depth, gamut, HDR, inner offset and WebGPU stay wrong. No Juggler, Marionette, remote agent or `navigator.webdriver`. Genuine TLS and HTTP. Passes the #955 check (third-party, Linux, residential proxy) | **High**: no spoofing to catch, version in step with release, and the driver lives in the WebExtension world, which every real user also has | About Camoufox's: one Firefox process tree, with native messaging at about 1 ms per message | Firefox has no WebExtension API for trusted input. It needs an experiment API (a parent-process actor calling the widget's synthesized mouse and key events), which release builds load only unsigned on **unbranded** builds, and pinned Camoufox refused one (#225). It must be verified that experiment input reaches pages as trusted and that the add-on leaves nothing page-visible |
| **Honest Firefox + headless-fidelity patches**: the same, built by live-web from the release tag | Adds depth 30, gamut, HDR and an inner offset consistent with the window. WebGPU is possible if the GPU process can run in headless | **Highest of the headless options**: the patches only make headless report the real display | Same; a build every 4 weeks plus dot releases | A build pipeline. It conflicts with the decisions' "first engine change switches to Chromium", which needs the user's decision |
| **Patched Chromium** (fingerprint-chromium or own) | Second device family for a Firefox user. CDP signals remain beyond `Runtime.enable` (#222). No macOS fingerprint-chromium build since 148 | Low to medium. Adds an L5 incoherence: Chrome on macOS is getting DBSC backed by the Secure Enclave, which a self-built, unentitled binary cannot use, so a "Chrome" that never binds sessions becomes visible as DBSC rolls out | Higher memory than Firefox | Right only for a user whose everyday browser is Chrome. There the honest analogue is again the user's own Chrome release |
| **The user's real everyday browser**, through an extension and native messaging | Perfect L1, being the user's own browser, cookies included | High for L1 | Shares the user's browser | Headed: tabs appear in the user's windows and compete with them. Trusted input in release Firefox would need OS events that take the user's cursor and focus. Prompt injection reaches every live session. Agent traffic taints the user's own sessions. **Reject for the core.** Keep only as the hybrid L5 destination below |

**Ranking.** The honest Firefox with fidelity patches has the highest chance of success. Without patches it is the decisive first step. Camoufox with L1-a and L1-b is the fallback and the measurement baseline. Chromium only follows a Chrome-using user.

**Decisive validation (loopback, before any protected load):**

1. Download Mozilla's unbranded release build of the user's Firefox version into its own empty directory, with a temp profile.
2. Load an unsigned experiment add-on that opens a tab, reads the DOM in an isolated world, and clicks and types through a parent-to-content actor.
3. On the probe and #241's fixture, assert:
   - `isTrusted` on every event, with real pointer, mouse and click sequences;
   - `navigator.webdriver` false, and every `chrome://juggler`, `remote` and `marionette` Worker probe throwing `SecurityError`;
   - no page-visible add-on resource;
   - Double Agent and Botscent results using #241's candidate input.
4. Diff the fields against stock Firefox in the same mode.

This run uses a browser other than the pinned Camoufox, so it needs the user's go-ahead. Only after it passes: #955's A/B on one DataDome target from the user's egress, after the quiet window, with the user's consent.

## L5: attestation and device binding

None of these can be beaten by input technique. The question is whether a legitimate path exists for a local agent on the user's own device.

| Mechanism | What it proves | Where live-web meets it | Does the user's Firefox have it? | Legitimate local path | Verdict |
| --- | --- | --- | --- | --- | --- |
| **Private Access Tokens** (Privacy Pass, Apple attester) | A genuine Apple device with an account in good standing, rate-limited per origin | Cloudflare challenge pages (Vinted, Stack Overflow, Indeed). A token only removes challenge steps; "the visitor still encounters the Challenge Page" (Cloudflare docs) | No. Safari and Apple's networking stack only | A native helper on the Mac could fetch a token through Apple's stack (not verified today), but presenting it from a Firefox UA would be a combination no real client sends | **Parity already holds. Do not transplant.** It becomes relevant only if the engine were WebKit |
| **Privacy Pass ARC and batched tokens** (`draft-ietf-privacypass-arc-protocol-01`, 2026-09; `-batched-tokens-09`, 2026-10-29) | Anonymous, rate-limited credentials | Not deployed on our sites | No | It could become the substrate for Anonymous Bot Authentication, or for a browser-neutral attester | Track |
| **Chrome DBSC** | The session cookie is refreshed only by the Secure Enclave or TPM key that started it | Google accounts in Chrome. Windows since Chrome 146, macOS "upcoming" | No. Mozilla's last position is from 2023; sites fall back silently | For a Firefox engine nothing is needed. Never import cookies (#225) | **Parity holds.** A hazard for any Chromium engine (L1-e) |
| **Private State Tokens** (Chrome) | Issuer-vouched trust, carried across sites | Chrome-only issuers | No | — | Parity holds |
| **Google's QR challenge** (Fraud Defense) | The user's phone verifies in its secure hardware, through Play services or an App Clip | Sites that adopt Google's policy engine | Nobody's browser can answer it; it moves to the phone | The handoff streams the tab, so the user can see the QR code and scan it | **Handoff-only.** It already works with the shipped handoff |
| **WebAuthn and passkeys** | Possession of a key bound to the site. Consumer passkeys carry `none` attestation: "attestation isn't supported on the web for mass market, consumer authentication" (Apple's Ricky Mondello, quoted by mjtsai 2026-10-15) | Google, Amazon, GitHub and banks for sign-in and step-up | Yes. Firefox holds Apple's browser entitlement for iCloud passkeys | live-web's own passkey per site, which the user enrols as an extra authenticator (#225: register in 8 ms, sign in in 4 ms, headless). It is honest because it is a separate authenticator the user approved. The residual is Firefox's fixed virtual-token AAGUID, which sites that allowlist AAGUIDs can reject | **Own an enrolled passkey; never claim the user's.** Watch for consumer sites requiring attestation, which Apple and passkey managers oppose |
| **Attested payment passkeys** (Visa Payment Passkey) | A device-bound key with attestation on the consumer's device | Agentic checkout | No (it is the user's device, not the browser) | A person on their own device | Handoff or phone |
| **Apple App Attest and DeviceCheck** | An unmodified app on genuine Apple hardware. Coming to macOS 27 (WWDC26 session 201) | Native apps only. It reaches the web indirectly through PAT | Not applicable | When a flow demands the site's app, the person uses it | Out of scope for a browser agent |
| **Android Play Integrity** | An unmodified app on certified Android with hardware attestation, increasingly required (GrapheneOS, via mjtsai 2026-10-15) | Banking apps, the EU age-verification wallet, Google's QR challenge | Not applicable | The user's phone | Handoff to the phone |
| **Device-bound clearance** (`cf_clearance`) | The device it was issued to (#222) | Cloudflare sites | Yes, per browser | live-web earns its own clearance and keeps it in its profile | Already handled |

**Trend, 12–24 months.** Hardware attestation is spreading from apps to the web through tokens: PAT now, and Google's intended web route is reported but unverified. The platforms continue to refuse it for consumer passkeys. Sites can require it only where every customer's device can supply it. For a Firefox user that is nowhere today. The durable strategy is to have every L5 step that a Firefox user's browser cannot answer end at the user's own device through a handoff, and never to emulate an attester.

### Hybrid execution: the user's real browser for L5 steps

- **Covers.** Platform passkeys from iCloud Keychain with Touch ID, plus any check that only the user's real browser passes.
- **Mechanism.** The handoff opens the step in the user's everyday Firefox rather than streaming the headless tab. The resulting session must then reach live-web's profile.
- **Risks.** Moving a session between two cookie jars is a cookie transplant. Under refresh-token rotation, both holders refreshing triggers reuse detection, which revokes the whole token family: a security event on the user's account. The decisions and #225 already reject cookie import.
- **Verdict.** Reject the session move. Use the real browser for steps whose result is not a session in live-web, such as approving a payment on the merchant's page. For sign-in, the user enrols live-web's own passkey once.

## Signed identity

| Mechanism | Accepted where | Reach cost for live-web | Fit |
| --- | --- | --- | --- |
| **Web Bot Auth** (`draft-ietf-webbotauth-httpsig-protocol-01`, 2026-10-29, WG document) with a self-hosted key directory | Verified by Cloudflare (only after a BotBase registration), AWS WAF (verified tier), Google Fraud Defense (verified agent), and Akamai (S, a competitor's claim). DataDome rates it a high-strength identifier (#222) | Unregistered: classed as an "unverified" or "suspected" agent, and Fastly advises blocking such claims (#232). Registered as Agent: blocked on ad pages on every Cloudflare domain migrated from the legacy Block AI setting. Undeclared and coherent: treated like the user's browser | Dormant per-site option (#222 Path B). A Firefox add-on can still sign with blocking `webRequest`, with keys held by the broker |
| **Cloudflare signed agents**, now Verified bots with a Direct or Intermediary label | Cloudflare zones | Operator-level vetting and trust bands. One install's abuse sinks every install if the project is the operator | Not as the project. Possible for one user as a Direct operator |
| **Agent registries** (`draft-meunier-webbotauth-registry-04`), payment-network agent programmes | Visa TAP and Mastercard Agent Pay, for registered agents only | Registration per operator | Out of reach for a per-user tool |
| **Anonymous Bot Authentication** (`draft-rescorla-anonymous-webbotauth-01`, 2026-07) | Nowhere yet | Would be close to zero: vetted but unlinkable, so no single install can be singled out | The only design that fits live-web. It needs an Anchor and a deployment. Track it, with Privacy Pass ARC underneath |
| **Proof-of-Agentness** (arXiv 2610.35288) | Proposal only | Would make undisclosed agents provable as agents | Watch; it would make the undeclared lane harder |

## Burning the ocean

### Dedicated hardware the user owns

A Mac mini on the user's LAN and egress runs the honest Firefox **headed** on a real or dummy display. The broker drives it over the LAN, and handoff is screen sharing or the existing viewer.

- **Covers.** Everything about L1 that headless cannot be: a real compositor, GPU, WebGPU adapter, HDR, colour gamut, window server, frame timing, inner offsets and rAF at the display rate. Input is real OS events through `CGEventPost`, which carry no synthetic marks, without competing with the user's screen.
- **L5.** A genuine Apple device: PAT in Safari, and platform passkeys if the user adds the mini to their Apple account. It is still a second device for the user's accounts, a single device change, as the decisions already accept.
- **Durability.** The highest of all options, because nothing is emulated.
- **Runtime cost.** About 5–7 W idle, LAN latency around 1 ms, and the hardware cost. The user's Mac is unloaded.
- **Risks.** Physical upkeep. A second machine signed in to the user's accounts is a second attack surface.
- **Fit.** Headless exists so that no window ever reaches the user's screen, and a separate machine meets that goal by construction.
- **Validation.** The same twin capture and suite run on the mini. The pass bar is zero differing fields besides the device itself.

A macOS virtual machine is a cheaper variant, but its paravirtual GPU and hardware model are a device no consumer owns. Reject. Headed windows on a virtual display in the user's own session take app activation and the cursor. Reject.

## Ranking

| Idea | L1 today | L1 durability | L5 | Runtime | Risk to accounts | Rank |
| --- | --- | --- | --- | --- | --- | --- |
| Dedicated Mac running the honest Firefox headed | Highest | Highest | Same as the user's Firefox | Hardware | Low; one device change | 1 for users who opt in |
| Honest Firefox, headless, with fidelity patches, solved from the twin | Very high | High | Parity | Same as today | Low; one device change, to the user's device | **1 for the default** |
| Honest Firefox without patches | High; display gaps | High | Parity | Same | Low | 2: first step and gate |
| Twin capture plus L1 suite | Measurement | High | — | CI only | None | Required by every tier |
| Camoufox with L1-a and L1-b | Medium | Low to medium | Parity | Baseline | Medium (#955) | Fallback and baseline |
| Own enrolled passkey per site | — | — | Covers sign-in without the user | ms | Low; AAGUID residual | Ship (#225) |
| Handoff for QR, phone and app attestation | — | — | Covers what no software can | User time | None | Already shipped |
| Signed lane, per site | — | — | Welcomed lane only | One header | Medium if mis-scoped | Dormant option |
| Anonymous Bot Authentication | — | — | Ideal fit | — | — | Track |
| Patched Chromium | Medium | Low to medium (DBSC hazard) | Worse | Higher | Medium | Only for Chrome users |
| User's real browser for the core | Perfect | High | Perfect | Shared | High | Reject |
| Transplanting PATs or cookies | — | — | Incoherent | — | High | Reject |

## Recommended stack

1. **Ships (target): honest Firefox.** The user's Firefox release, as an unbranded build of the same version, followed every release. It is driven by a privileged WebExtension over native messaging, with no Juggler, Marionette, CDP or remote agent. It runs headless, with a small live-web patch set that makes the headless display report the user's real display, and the twin supplies the window values the engine cannot discover itself.
2. **Opt-in top tier:** the same engine headed on a dedicated Mac the user owns.
3. **Fallback and baseline:** Camoufox at beta.40 or later, with the four incoherences fixed and #240 solved from measured per-build constants.
4. **Always on:** the twin capture as the reference, and the L1 suite (invariants, twin diff, CreepJS, Botscent, Double Agent, stability) as the gate for every build of every tier.
5. **L5:** stay at parity with the user's own Firefox. Use a passkey the user enrols for live-web for sign-ins. Use the handoff for QR, phone, payment-passkey and app-attestation steps. Never transplant tokens or sessions.
6. **Declared lane:** a dormant, per-site Web Bot Auth signer under a key directory the user owns. Track Anonymous Bot Authentication and ARC as the per-user future.

**Decisions this needs from the user.** In `docs/decisions.md`, it replaces "a common device" with "the user's device" and "next engine is Chromium" with "next engine is the user's browser family, honestly driven". It also requires agreeing to download and run Mozilla's unbranded build for the first validation.

## Next validations, in order

| # | Settles | Steps | Cost |
| --- | --- | --- | --- |
| V1 | Whether the honest Firefox can drive with trusted input and leave nothing page-visible | The loopback run described under L1-e | No outside traffic; needs the user's go-ahead for a non-pinned browser |
| V2 | How far each tier is from the user's device | The user opens the twin capture page in their Firefox once. Diff it against beta.36, beta.40 and V1's engine | No outside traffic; one click from the user |
| V3 | Whether config alone makes Camoufox coherent on the current pin | Re-run this report's probe on beta.40 or beta.41 with the four fixes and the solved window | Loopback |
| V4 | Whether the #955 discriminator holds from the user's egress | One DataDome target: Camoufox against V1's engine, alternating, after #102's quiet window, at #222's pacing | Two to six protected loads; needs the user's consent |
| V5 | What the patch set must contain | V2's residual fields after V1. Patch only the fields that differ | Build time only |

## Limits

- Loopback only, one host, one build (beta.36), and one launch per arm. Beta.40 and beta.41 were not measured.
- The #955 evidence is a third-party report on Linux through residential proxies, not this user's egress or Mac. The issue was closed without a maintainer's explanation.
- Not verified today:
  - that a Firefox experiment add-on's synthesized input reaches pages as trusted in headless, with no page-visible trace;
  - whether Mozilla's unbranded release builds differ from branded builds in anything a page can see;
  - whether non-Safari macOS apps obtain PATs through Apple's networking stack;
  - whether Google's web route for hardware attestation exists beyond GrapheneOS's statement;
  - DBSC's macOS ship date. The chromestatus page needed a sign-in and was not read.
- The twin capture was designed, not run. The user's Firefox was not opened, and nothing of its profile was read.
- The user's Firefox version is assumed current (159, released 2026-10-27 according to MDN's data).
