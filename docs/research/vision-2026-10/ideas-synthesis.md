# Ideas round: synthesis

Date: 2026-10-30. Evidence and recommendations, not requirements. Nothing in this round is accepted.

This report brings together the six reports of the October 2026 ideas round:

| PR | Report | Theme |
| --- | --- | --- |
| [#244](https://github.com/grisetio/live-web/pull/244) | `ideas-threat-model.md` | Detection levels L1–L5, today and in 12–24 months; journal exposure |
| [#248](https://github.com/grisetio/live-web/pull/248) | `ideas-input-generation.md` | L2 and L3 |
| [#243](https://github.com/grisetio/live-web/pull/243) | `ideas-pacing.md` | L4 |
| [#245](https://github.com/grisetio/live-web/pull/245) | `ideas-self-improvement.md` | Classifier, regressions, mining |
| [#247](https://github.com/grisetio/live-web/pull/247) | `ideas-perception-puzzles.md` | Perception and puzzles |
| [#246](https://github.com/grisetio/live-web/pull/246) | `ideas-identity-attestation.md` | L1 and L5 |

The round's criterion was chance of success: how much of each detection level an idea covers today, and how durably. Runtime cost and detection risk count too. Simplicity only breaks ties. Tiers stack: the strongest ships, and the simpler tiers stay as fallback and measurement baseline.

## Summary

1. **Today's losses come from L1 and L4, decided on first contact.** 37 of 83 challenged or blocked loads, all 9 vendor blocks among them, happened on a site's first load, before any input. 95% of journaled loads sent no input at all. L1 therefore carries the uncertain, high-value decisions and needs the experiments. L2 is less uncertain: its fix is measured on loopback and can ship behind a gate while the L1 experiments run.
2. **The engine direction is open, and the evidence for it is thinner than #246 presents.** The case for an "honest Firefox" rests on one outside report, camoufox#955. Its reporter closed it without a maintainer's reply. It ran on Linux behind residential proxies, with 4 passes. Its "stock Firefox via Playwright" control reported `navigator.webdriver = true` on Firefox 132, so the report does not separate Juggler from Camoufox's spoofing layer. Separately, no one has shown that release Firefox can produce trusted, residue-free input without Juggler. That is #246's untested V1, and it gates everything else.
3. **The coalescing tell probably does not justify a switch to Chromium.** Juggler's source in the pinned build dispatches every synthesized mouse event from the parent process and waits for the renderer to acknowledge it. Gecko's `dom.events.coalesce.mousemove` pref is present in the binary. A driver that serialises every move cannot be coalesced, whatever the engine does. So `getCoalescedEvents() == 1` is plausibly a property of the driver, not of Firefox. This is unverified, and V1 can test it.
4. **The classifier comes first.** Every label consumer depends on it: breakers, the pacing belief, hazard analysis and the learned veto. Fix wording-only matches and add vendor presence on every load before any model reads challenge labels.
5. **Pacing:** adopt #243's stack and reject the 20-per-minute egress cap.
6. **Speed:** #248's default of a fast person's pace rests on imitation and precaution, not on a measured signal. Its own figure of 100–120 ms per character is also slower than its measured fast-person arm (70–80 ms). Let an offline discriminator set the default, and use #248's `mj-fast` point only until it reports.
7. **Puzzles:** the solvers work on loopback, but no vendor has accepted a single answer from them. Acceptance is decided by L1–L3, so solvers rank below avoidance. They need an owned site with real keys before they attempt anything live.

## Evidence marks

| Mark | Meaning |
| --- | --- |
| **F** | Measured in the user's own journal (field). One user, one residential egress, 3–4 days |
| **P** | A primary source: vendor documentation, a patent, or a merged upstream fix with a test |
| **L** | Measured on loopback against fixtures or open detectors. It says nothing about acceptance by a vendor |
| **S1** | A single outside report, not reproduced here |
| **E** | An estimate, from literature or by reasoning |

A recommendation that rests only on **S1** or only on **L** is flagged in its row.

## Checks made for this synthesis

- **camoufox#955, read through the GitHub API.**
  - The reporter filed and closed it, as completed, within one day. There was no maintainer comment.
  - The reporter's follow-up says beta.38 removes the `chrome://juggler` Worker tell and still blocks 6/6.
  - The "stock Firefox via Playwright" arm was Playwright's bundled Firefox 132 with `navigator.webdriver = true`, which the reporter flags as "not a clean isolation". The claim that the cause is "not camoufox's patches" therefore rests on a confounded arm.
  - The reporter's candidate causes include Juggler's focus override, camoufox#855, which is still open on every build.
- **The Juggler dispatch path in the pinned `156.0.1-beta.36`**, read in `omni.ja`.
  - `MouseDispatch.js` is "the one place in the parent process that dispatches synthesized mouse input". It calls the Playwright-patched `windowUtils.jugglerSendMouseEvent` with `isDOMEventSynthesized = true`. Each event waits for a renderer acknowledgement.
  - `CursorTrajectory.js` states that "Gecko coalesces moves to the refresh rate before a page sees them" and samples at 60 Hz.
  - The XUL binary contains the pref name `dom.events.coalesce.mousemove`. Its default value was not read.
- **Releases:** beta.36 is the newest non-prerelease. beta.37–41 are prereleases, and beta.41 was published 2026-10-29. #239 qualified beta.40 with two failures, both from `screen.availHeight` changing from 1055 to 1004.

No browser was started, no page was loaded and no `live-web search` was run. Scratch files lived under `.work/` and were removed.

## The six cross-report questions

### 1. Where failures happen: L1 identity against L2 input

- **Evidence.** #244 and #243 agree, from the same journal (**F**):
  - first loads were challenged or blocked 4.6% of the time, and later loads 0.2–1.3%;
  - every DataDome, Akamai and Cloudflare block happened on a first load;
  - all 85 challenges and blocks came from `fetch` and `search`, which send no input.
- **What it does not show.**
  - "First load of a site" is not "first contact with a vendor". DataDome and Akamai keep device and IP history across their customers. Conduct on one customer's site, including L2 and L3 behaviour, can feed the L4 score that blocks the first load of another. #244's claim that "L2 and L3 cannot have caused them" holds for the page in question, not for the vendor.
  - First-load outcomes mix L1 with L4. The engine matrix found that DataDome's response followed the egress. The journal cannot split the two, because every load used one engine and one egress.
  - The 4.6% is inflated by selection: a site is attributed to a vendor only once it challenges, and agents abandon challenged sites (#243).
- **Recommendation.**
  - Put the experiments on L1. Its tells are binary, its fixes are uncertain, and it decides today's measured outcomes.
  - Ship L2's parametric input model behind its gate now, without waiting for field evidence. It is cheap, and it removes measured tells: `element.click()` scores 0.962 agent on Double Agent (**L**).
  - Interactive work is only about 5% of loads, but it happens on signed-in accounts, where the decisions put the highest cost. Cloudflare's Precursor reaching general availability (**P**, "later this year") turns L2 into a session-wide score on exactly those pages.
  - Weighed by consequence rather than by load count, L2 is not secondary. It is simply better understood.

### 2. Engine direction

- **#246's claim:** an honest Firefox, meaning a release build driven by a privileged WebExtension, has the highest chance of success at L1.
- **What supports it:**
  - camoufox#955 (**S1**);
  - the general finding that spoofing raises detectability (arXiv 2606.30119, **P**, abstract);
  - #246's four loopback incoherences in Camoufox's generated device (**L**).
- **What it has not shown:**
  - **Trusted input.** A WebExtension's injected events have `isTrusted = false`. The only in-browser route to trusted events is privileged chrome code that calls the window-utils synthesis functions. That is an experiment API, or AutoConfig, the privileged script hook that Camoufox itself uses through `camoufox.cfg`. Experiment APIs load unsigned only on unbranded, Nightly or Developer Edition builds. AutoConfig's ability to run unsandboxed in a branded release build is from memory, unverified, and worth checking as an alternative in V1.
  - **Residue.** Privileged synthesis is exactly what Juggler does, minus the Playwright Gecko patches. Once the honest Firefox sends input, it is no longer the #955 control. That control probably only navigated: #955 does not say what input it sent.
  - **Native messaging cannot help headless.** A native host could post OS-level events, but a headless window has no OS window to receive them, and a headed one takes the user's cursor.
  - **Capability parity.** Several decided capabilities ride on Juggler or on Playwright's Gecko patches today:
    - the handoff's engine screencast;
    - the 2 ms region capture that #247's perception stack rests on;
    - dialog interception;
    - file-chooser interception;
    - response bodies for `data`;
    - focus emulation for parallel tabs;
    - the native-window guarantees.

    Each has a plausible privileged-extension path, for example `filterResponseData` for bodies and `tabs.captureTab` for frames. None is measured. #246 lists none of them.
  - **Its patch tier is no longer "honest".** #246's highest-ranked variant adds live-web's own headless-fidelity patches to Firefox. That is a patched build with release lag, and the decisions currently allow engine patches only on an open Chromium.
- **#247's question.** Should real-mouse-like input, meaning coalesced and frame-aligned moves, trigger a switch to Chromium? Not on current evidence:
  1. Neither report recorded real hardware. Both cite Camoufox's source comment.
  2. The serialised-ack dispatch above suggests the tell comes from the driver, which a different Firefox driver could avoid.
  3. Whether CDP's `Input.dispatchMouseEvent` coalesces is equally unverified (#248).
  4. Chromium adds a device-family change for a Firefox user, and a DBSC incoherence as DBSC reaches macOS (#246, **P** for DBSC on Windows, macOS "upcoming").
- **Recommendation.** No engine decision yet. Run, in order:
  1. the user's one-sitting capture (E3);
  2. V1 on loopback, extended with an unacknowledged parent-dispatch coalescing check and the capability-parity checklist (E5);
  3. a first-load factorial from the user's egress after the quiet window (E7).

  Camoufox stays the engine and the baseline meanwhile, moved to a prerelease with #852 once qualified.

### 3. Classifier false positives

- **Evidence.**
  - #245: 600 of 756 synthetic mention pages are misclassified as non-ok (**L**, synthetic, so the field rate is lower).
  - #243: two field false positives on search opened both engines' breakers within one second and failed 23 searches over 15 minutes (**F**).
  - #243's hazard models already learn the wrong sign from confounded labels.
- **Dependency order:**
  1. **Evidence-typed rules with the mention corpus as a generated gate** (#245 1.1, 1.2). A wording-only match becomes *suspected* and opens no breaker until structure or an artefact confirms it.
  2. **Vendor presence on every load.** Cookie names and vendor script origins from received responses (#243 measurement 1, #244 open question 2). This is the same data as #245's artefact evidence, so build it once. It also gives every per-vendor rate a denominator and shows which vendors silently score ok pages.
  3. **Server signals and attribution fields:** status, `Retry-After`, RateLimit, request class, the budget that held the load, and the build stamp.
  4. **Only then** the consumers that read labels:
     - #243's per-vendor belief and admission control;
     - hazard analysis as an analysis tool;
     - #245's calibrated veto model, run in shadow;
     - any challenger experiment on pacing.

### 4. Pacing

- **Adopt #243's rejection of #226's egress cap.** The replay is open-loop and overstates delay. Even so, 69% of loads delayed by a mean of 9.6 minutes is decisive (**F**, replay). Neither report found an egress-rate effect, and #243's site-fixed-effects model is flat (**F**, small n).
- **#244's "under 2 s is three times worse" does not contradict this.** That table is raw and confounded with parallel `fetch` on one site. It does not justify slowing either.
- **Recommended:** #243's tiers 0–3 (see [L4](#l4-reputation)), with #243's tier 4 challengers limited to the search engines.

### 5. Speed

- **What #248 measured** (**L**):
  - Double Agent is clean at about 0.2 s per click and 45 ms per character (`mj-floor`).
  - `mj-fast`, at 0.34–0.44 s per click and 70–80 ms per character, is labelled "a fast person" in #248's own table.
- **What #248 recommends:** a default of 0.3–0.5 s per click and 100–120 ms per character. Its justification is that "no evidence today shows that commercial L3 ignores Fitts conformance".
- **The justification inverts the vision's burden.** The vision slows down only where a measured signal shows that speed costs reach. Absence of evidence for safety is not a measured signal. It is imitation by precaution, and the decisions already say "capability, not imitation".
- **The figure is also internally inconsistent.** 100–120 ms per character is slower than #248's own fast-person arm.
- **There is a real argument for some caution.** Fitts conformance is a property any defender can compute from published physics without training on live-web. And a speed limit cannot be found live without crossing it on the user's address. Both point to measuring offline, not to guessing.
- **Recommendation.**
  - The default is the fastest point of #248's speed vector that passes:
    - (a) no signal in Double Agent's full signal list;
    - (b) no rule in the published-tells file;
    - (c) own-discriminator AUC ≤ 0.65 against held-out human traces, with Fitts features included.

    This is E2 below: offline, about a day, with no reputation spent.
  - Until E2 reports, ship `mj-fast`, not 100–120 ms per character.
  - Slow further only on an owned-site commercial score (E8) or a per-site journal signal.
  - The larger savings are elsewhere, as #248 itself says:
    - `fill` instead of `type`;
    - removing dead settle time;
    - the 1.6 s `fill`, whose cost was never profiled.
  - At 0.3–1 s of CLI overhead per command and multi-second model turns, the gap between 0.2 s and 0.4 s per click is an estimated 10–20% of command time and a few percent of task time (**E**).

### 6. Puzzles

- **Measured on loopback only (L):**
  - motion composites read a fixture simpler than MVCAP;
  - slider gap localisation was 300/300 on synthetic jigsaws with a known shading model;
  - Whisper-small transcribed 15/20 synthetic noisy digit clips.
- **No vendor accepted or rejected anything.** Acceptance is decided by process and session (#247's own conclusion; HLL, SolveBind, camoufox#847).
- **Recommendation.**
  - Ship the non-adversarial perception primitives for capability: region capture, trust lines, zoom, change journal, audio from received bodies.
  - Ship the router fail-closed to handoff.
  - Keep every solver behind owned-site acceptance (E8).
  - QR challenges, Arkose games, unknown types and any escalation go to handoff, as #247 says.
  - Tool-side solving also changes an accepted decision (see [Decisions](#decisions-only-the-user-can-make)).

## Recommended stack per level

Each table lists, per tier, the evidence and its strength, the chance-of-success reasoning, and the runtime cost.

### L1a: driver residue

| Tier | Recommendation | Evidence | Chance of success | Runtime cost |
| --- | --- | --- | --- | --- |
| Ships now | Move the pin to the newest prerelease with #852 (beta.41) once it passes the deterministic suite and #239's Juggler probe. Ship it as one identity version together with the L1b fixes | **P**: camoufox#847, with hCaptcha rejecting every token from beta.36, human-solved ones included. #239 (**L**): the probe passes on beta.40 | Certain for the `chrome://juggler` tell. It does nothing for #955 or for focus emulation (#855, open) | None |
| Ships now | Keep request interception off. Add the #855 iframe-blur sequence and the Marionette, remote-agent and Juggler Worker probes to the L1 suite as known residuals | **S** camoufox#271 and #855 | Measurement only | CI only |
| Target, conditional | Honest Firefox, a release build driven by privileged extension code with no Juggler, Marionette or CDP. It ships only if E5 and E7 pass | **S1** camoufox#955; **E** for trusted input and capability parity. **[one outside report]** | High *if* E5 finds no residue and E7 reproduces #955 from this egress. Unknown otherwise | Estimated similar to Camoufox. Unmeasured |
| Fallback and baseline | Camoufox, the current pin, then beta.41 | — | — | — |
| Not recommended on current evidence | Chromium as the next engine *for this user*, although the decisions name it until decision 1 below is made. It stays the right family for a user whose own browser is Chrome | **P** DBSC; #246 | Adds a device-family change and a growing L5 incoherence | Higher memory |

### L1b: device coherence

| Tier | Recommendation | Evidence | Chance of success | Runtime cost |
| --- | --- | --- | --- | --- |
| Ships now | Fix the four measured incoherences: `colorDepth` 30, no `audio:seed`, window geometry solved from per-build constants (#240), and a deliberate WebGPU state recorded as a residual | **L** #246, one launch per arm on beta.36 | Removes every static tell found so far. Medium durability, because new cross-checks keep coming. **[loopback only]** | None |
| Ships now | A per-build qualification that measures the build's fixed outputs and solves the identity around them. beta.40 already moved `availHeight` (#239) | **L** #239, #246 | Prevents per-pin regressions | One launch per pin |
| Ships now | A stability check across two launches. #244 says fonts, voices and canvas are drawn per launch. #246 found the values constant within a launch but did not test across launches | **S** camoufox#729; untested here | Settles an open contradiction (E4) | CI only |
| Target | The twin: one capture of the user's own Firefox, as the reference every engine is diffed against, and mirrored where the engine allows | **E**: designed, not run | High as measurement. As a mirror, only as good as the engine. It also couples the agent's conduct to the user's real device reputation | None after capture |
| Open | GPU frame timing and rAF rate under headless. The user's built-in display is likely a 120 Hz ProMotion panel, while the identity runs `layout.frame_rate` 60. No report lists this as a possible incoherence | **P** arXiv 2607.23389, one GPU, Chromium | Unknown. The twin capture measures the real rate | — |

### L1c: network

| Tier | Recommendation | Evidence | Chance of success | Runtime cost |
| --- | --- | --- | --- | --- |
| Ships now | Keep stock-Firefox TLS and HTTP/2 for the claimed version. Add a loopback JA4 and HTTP/2-settings check to the L1 suite, so that a pin move cannot change it silently | **S1** #955 reports bit-exact JA4 for 0.5.8. Not measured here | High while the engine is a real Gecko | CI only |
| Target | An honest Firefox gets this for free, and stays in step with release versions. Camoufox lags release by 1–3 majors (**P**, MDN data via #246) | — | — | — |

### L2: event heuristics

| Tier | Recommendation | Evidence | Chance of success | Runtime cost |
| --- | --- | --- | --- | --- |
| Ships | One parametric motor model for every pointer and key action, ref clicks included: Fitts timing, minimum-jerk submovements on a fixed sample clock, Gaussian aim, log-normal holds, cursor continuity, a glide to scroll points, and key events with per-digraph timing. `fill` stays paste-like, as accepted in #238 | **L** #248: removes every Double Agent signal. One open detector, 1–4 runs per arm, a throttled shell, and the harness bypassed the broker. **[loopback only]** | High against rule-based L2, because the rules are physics and change slowly. Moderate against learned L3 (see below) | 0.34–0.44 s per click at `mj-fast`. Generator cost is microseconds. One move call per 8 ms |
| Ships | Device constants that match the claimed device: pointer pressure and size, the wheel delta quantum, and trackpad-like momentum for a Mac identity. Taken from the user's one-minute recording (E3) | **E** until E3 | High once measured, because these values are binary | None |
| Engine requirement | Coalesced, frame-aligned moves. Test the un-serialised parent dispatch in E5 before any engine argument uses this | Inferred from Juggler's source. Unverified | Unknown whether any vendor scores it. Double Agent counts coalescing only as human evidence | None |
| Fallback and baseline | Today's `glide`, measured as the baseline | — | — | — |
| Rejected | Cursory, Camoufox's replay of recorded paths, as the generator. #247 recommends it | A fixed public bank, shared by every Camoufox user who enables it, so a defender can label it. #248's own argument against fixed generators applies. It also disappears with any engine change | Keep it as a comparison arm in E2 | — |

### L3: behavioural ML

| Tier | Recommendation | Evidence | Chance of success | Runtime cost |
| --- | --- | --- | --- | --- |
| Ships | Fit the parametric distributions to public data: SapiMouse (Apache-2.0) for mouse, and Aalto for keys once its terms are verified | **E**, from literature | Moderate. Published classifiers separate a known generator once they have labelled samples, and live-web is open source | None |
| Gate | Be your own detector (#248 idea 4). It sets the default speed (E2) | Not yet run | Decides the tier above | 1–3 min CI, plus nightly training |
| Conditional | Idle micro-movement during agent think time, only if Double Agent's `think_then_act` fires in the gate on broker-driven runs. Ship no reading time and no hesitation | **L**: `think_then_act` fired on the raw-Playwright arm | Removes one measured signal at zero time cost. Adds a background input source per tab | Zero wall time; a few moves per gap |
| Later, opt-in | A model fitted to the user's own input, derived during handoffs. It needs a decision change | **E** | Highest durability at L3, because the trace comes from the account's real owner | None at action time |
| Later | A learned trajectory bank, only if E2 shows the parametric model is separable | **E** | — | About 0 ms with the bank variant |
| Open | Zero-input page views on scored sessions: pages loaded and left with no pointer, scroll or key event while visible and focused. Measure on the owned site (E8). Imitating reading spends machine speed with no measured gain | **E** | — | — |

### L4: reputation

This is #243's stack, which the synthesis adopts with one change: tier 4 is limited to the search engines.

| Tier | Recommendation | Evidence | Chance of success | Runtime cost |
| --- | --- | --- | --- | --- |
| 0, fallback and baseline | The per-site token bucket, breaker and account tier, unchanged | **F** replay: 0.2% of loads delayed more than 1 s | — | Negligible |
| 1 | Honour `Retry-After` and the RateLimit fields on 429 and 503. Do this after the classifier's evidence typing, so that breakers stop trusting wording | **P** RFC 9110; Google's crawler documentation. **F**: 7 × 429 met a generic 10-minute cooldown | High: standards-based, and the site states its own limit | Negligible |
| 2 | Deficit round-robin across sessions with priority classes, a wait estimate on every reply, search as a shared long-window budget across engines and sessions, over-budget spill to the second engine, an in-memory results cache, and an egress safety ceiling of 120 per minute | **F**: search caused 77% of pacing wait. The ceiling costs nothing on the replay | High for throughput. It is not a reputation tool | Small; the cache saves loads |
| 3 | Passive vendor detection on every load, including the names of cookies the profile already holds. A Beta-Binomial belief per vendor and egress, with decay. Admission by a bound on P(challenge): a predicted block becomes a typed refusal and a handoff offer, not a burned load | **F**: would have refused the second DataDome load had the vendor been known. With a vendor map learned only from loads, it prevents nothing on this journal | Moderate. Its value is on repeat visits to a vendor's sites, and it needs vendor presence first | Negligible |
| 4 | Conservative or constrained Thompson-sampling challengers that loosen limits, with propensity logging and doubly robust evaluation before promotion. Search engines only | **E** | The only safe route to faster limits. It needs about 1,500 loads per arm | Small |
| Rejected | #226's 20-per-minute egress cap; AIMD or BBR-style upward probing; Cloudflare-wide cooldown sharing; hazard models as controllers; offline RL | **F** replay, and structural arguments | — | — |

### L5: attestation

| Tier | Recommendation | Evidence | Chance of success |
| --- | --- | --- | --- |
| Ships | Stay at parity with the user's own Firefox, which has no PAT, DBSC or Private State Tokens. Never transplant tokens or sessions | **P** | Parity holds wherever the user's browser has no attestation either |
| Ships | Handoff for Google's QR challenge, phone and app attestation, and payment passkeys | **P**; handoff already shipped | The only path, by construction |
| Ships, after a decision | A passkey the user enrols for live-web per site, as an extra authenticator (#225: 8 ms to register, 4 ms to sign in) | **L** #225 | High. Residual risk: sites that allowlist authenticator models (AAGUIDs) |
| Dormant | A per-site Web Bot Auth signer under a key directory the user owns. Track Anonymous Bot Authentication and Privacy Pass ARC | **P** drafts | Low reach cost only where a site welcomes signed agents. Today an unregistered signature is classed as unverified |
| Opt-in top tier, deferred | A dedicated Mac the user owns, running the honest Firefox headed | **E** | Highest L1 fidelity. Defer until headless residuals are shown to matter |

### Cross-cutting: perception and puzzles

| Tier | Recommendation | Evidence | Runtime cost |
| --- | --- | --- | --- |
| Ships | Perception primitives: region capture, trust lines, zoom with an upscale note, and a per-tab change journal. These are capability, not evasion | **L** #247: capture in 2 ms, no page-observable jitter at 60 Hz. **[loopback only]** | 2 ms per capture; bursts bounded and region-sized |
| Ships | A router per vendor and type that fails closed to handoff, with an attempt budget and an escalation detector on every row | Design | None |
| Ships | Audio perception from received bodies with local Whisper-small, for content | **L** | 0.16–0.5 s per clip; 1.3 GB while loaded |
| Gated on E8 | Tool-side solvers: slider CV, motion composites, grid labels with broker-owned order and dwell. Audio only as a fallback | **L**, synthetic. **[loopback only]** | Under 10 ms of compute plus input time |
| Always | Handoff for QR challenges, Arkose games, unknown types and any escalation | — | User time |
| Deferred | Synthetic training of solvers (B1) and a local VLM as verifier | **E**; licensing and DMCA §1201 questions | 4.4 GB while loaded |

### Cross-cutting: classifier

The order is set out in question 3:

1. Evidence-typed rules and the mention gate.
2. Vendor presence on every load.
3. Content-free structural features in the journal, in shadow.
4. A calibrated veto model, which may only downgrade a wording-only suspect and never overrides an artefact rule.

Text-reading local models stay offline auditors.

- **Evidence:** **L** (756 synthetic pages) and **F** (#230, #243's two false positives).
- **Runtime cost:** one DOM count inside the existing 0.25 s classification budget.

### Cross-cutting: regression gate

| Gate | What it catches | Runs | Evidence |
| --- | --- | --- | --- |
| The mention corpus and real-challenge fixtures | Classifier precision and recall | Every rule change | **L** |
| The L1 suite: invariants, twin diff, open detectors, stability across launches, JA4 | L1 tells and per-pin drift | Every pin move and every identity change | **L** |
| The input gate: Double Agent's full signal list, never its verdict, plus the published-tells rules; the discriminator nightly | L2 and L3 drift | Every input change | **L**. The hidden-signal finding comes from #248 |
| Oracle-path replay without a model (#224, #245 3.3) | Tool regressions, bisectable | Every change | **E**; needs #224's oracle paths |
| A build stamp, a daily rollup and a change-point report | Field regressions | Daily, as an operator report | **F**: retrospectively caught the October click episode on day one |
| Browser builds: gated offline, switched once, rolled back only for a severe regression, because every switch is a device change | Device flip-flops | Every pin move | Follows the decisions |

### Cross-cutting: journal fields

All of these are within today's journal rule: no URLs, titles or page text, and domains stay local. They should still be recorded when accepted.

| Field | Record | Purpose | Source |
| --- | --- | --- | --- |
| Vendor presence: cookie names and vendor script origins | Page load, every class | Per-vendor denominators, silent scoring, artefact evidence | #243, #244, #245 |
| HTTP status, `Retry-After`, RateLimit values | Page load | Server signals | #243 |
| Request class: interactive, bulk, search or restore | Page load | Scheduler analysis | #243 |
| The budget that held the load, and for how long | Page load | Pacing attribution | #243 |
| Evidence type, and a `disputed` state | Page load | Classifier audit | #245 |
| Content-free structure: counts of links, controls, frames, text blocks and main-content characters, in log buckets, plus a rule bitmap | Page load | The veto model's features | #245 |
| Propensity of each pacing decision | Page load, only while challengers run | Off-policy evaluation | #243 |
| live-web commit, skill hash, harness name | Broker start | Regression attribution | #245 |
| Vendor, type, solver tier, outcome, escalation and seconds | Puzzle attempt and handoff | Router truth and human baselines | #247 |
| Not journaled | — | Query text: count normalised-query hashes in memory only. Handoff input features go, if ever opted in, to a separate owner-only profile | #243, #248 |

**Open:** how to notice silent responses, such as poisoned content, decoy pages or artificial queues (#244). No report proposes a mechanism. A content-integrity check is unaddressed.

## Decisive experiments, in dependency order

Experiments without a consent need can start at once and run in parallel. E5 and E7 gate the engine choice.

| # | Experiment | Depends on | Needs | Result that changes a choice |
| --- | --- | --- | --- | --- |
| **E1** | Evidence-typed rules against the generated mention corpus and the real-challenge fixtures (#245 1.1, 1.2) | — | Offline | **0 of 756 at full fixture recall:** ship it, and every label consumer may proceed. **Recall falls:** some vendors lack artefact rules, so build vendor presence (E6) before any downgrade, and bring the learned veto forward |
| **E2** | Input discriminator: SapiMouse and Aalto human traces against `glide`, `mj-floor`, `mj-fast`, `mj-human` and Cursory, with Fitts features, plus the speed sweep (#248 ideas 4, 5) | — | Offline, about a day | **`mj-floor` not separable (AUC ≤ 0.65):** machine-speed default, and #248's fast-person default is dropped. **Only `mj-fast` passes:** it becomes the default. **Cursory passes and parametric fails:** revisit the generator choice. **All separable:** build the learned bank tier |
| **E3** | One sitting in the user's own Firefox: the twin capture (#246 V2) and one minute of real mouse, trackpad, wheel and keys on the loopback fixture (#248 idea 2, #247 Z9) | — | One page and one minute of the user's time; no outside traffic | **Real Firefox shows coalesced samples or frame-aligned dispatch:** dispatch path becomes an engine requirement. **It does not, or rAF runs at 120 Hz:** coalescing drops out of engine choice and frame rate joins L1b. The field diff sizes every engine's L1b gap. The wheel and pointer constants land in L2 |
| **E4** | Qualify beta.41: the deterministic suite, #239's probe, the four L1b fixes with the solved window (#246 V3), stability across launches, JA4 | — | Loopback | **Passes:** move the pin and the identity version together. **Prerelease regressions:** hold beta.36 and accept losing hCaptcha sites, handoffs included |
| **E5** | Honest Firefox feasibility (#246 V1), extended. Unbranded release with an experiment add-on, and branded release with AutoConfig as a second arm. Assert: `isTrusted` and real event sequences; no Juggler, Marionette, remote-agent or `moz-extension` residue; Double Agent with the E2-chosen input; coalescing under un-serialised parent dispatch; and a capability-parity checklist covering handoff frames, region capture, dialog and file-chooser interception, response bodies, downloads, focus across parallel tabs, and native windows | E3, for the reference | The user's go-ahead for a non-pinned browser; loopback only | **Trusted input fails or leaves residue:** the honest Firefox cannot be the one device. Camoufox stays, and E7 is still worth running for diagnosis. **Coalescing appears:** the Chromium argument from #247 is retired. **A parity item is unreachable:** it becomes a named blocker for the decision change |
| **E6** | Vendor presence, server signals, build stamp and request class logged for two weeks, then #243's replays: DRR against FIFO, a search quota of 450 or 300 per hour with spill, and a prequential score of the belief | E1 | Passive | **Belief does not beat a constant rate:** keep the breaker and skip tier 3. Per-vendor first-touch rates set ε. **Many ok pages carry HUMAN, Kasada or AWS with no challenge:** their L1 checks pass today, which lowers the engine change's urgency for them |
| **E7** | First-load factorial from the user's egress after 2026-10-31 17:45 UTC. Arms: Camoufox beta.41 with the fixed identity; E5's engine navigating only; optionally Playwright's bundled Firefox, to separate spoofing from Juggler. One private-mode load per arm per target, on the DataDome and Akamai sites that blocked a first load in the journal, spaced at least 35 minutes, and coordinated with #102 step 1 | E4, and E5's residue checks (not its input) | The user's consent; 2–6 protected loads | **E5's engine passes where Camoufox fails, at least 2 of 2 against 0 of 2:** #955 reproduces here, and the honest Firefox becomes the proposed engine. **Both fail:** egress reputation dominates, so L1 engine work stops for these vendors and admission control plus handoff carry them. **Both pass:** #955 does not hold here, and Camoufox stays primary. With n this small, the result is directional only |
| **E8** | An owned site with real Turnstile, reCAPTCHA v3 and hCaptcha keys, and Precursor in Monitor mode. Score each engine and each input speed. Measure zero-input page views. Attempt the slider and grid solvers there only | E2, E4 | A domain; consent to send traces to Cloudflare | The first commercial, measured signal for speed and L3. **A score drops with speed:** slow by exactly that much. **Solvers are accepted:** they enter the router with a one-attempt budget. **They are not:** handoff only |
| **E9** | Fix the retry after `site_cooling_down` and measure the following week's retry rate (#245 2.1) | — | Passive | Confirms journal mining as an interface-improvement loop |

**The first three** are E1, E3 and E5. E2 and E4 run in parallel because nothing waits on them. E1 unblocks every label consumer. E3 gives the reference and settles whether the coalescing tell exists on real hardware. E5 decides whether the honest Firefox is a candidate at all. E7 then spends reputation only on an engine that could ship.

## Decisions only the user can make

Deduplicated across the six reports. Each has a one-line recommendation. Items marked † propose a change to `docs/decisions.md`, which this report does not edit.

| # | Decision | Raised by | Recommendation |
| --- | --- | --- | --- |
| 1 | † **Engine direction.** Replace "the first engine change starts the switch to Chromium" with "the next engine follows the user's browser family, honestly driven" | #246, #247 | Do not change it yet. Authorise E5 and E7, and decide on their results. Meanwhile record that coalescing alone does not trigger Chromium |
| 2 | Run a non-pinned browser, Mozilla's unbranded release or a branded release with AutoConfig, for E5 on loopback | #246 | Yes. Loopback only, in its own directory, with a temporary profile |
| 3 | † **"One common device" becomes "the user's device"**, mirrored from a twin capture of their Firefox | #246 | Accept the capture as measurement now. Decide on mirroring after E3's diff, knowing that the agent's conduct then lands on the user's real device reputation |
| 4 | Open the twin-capture page once in your Firefox and drive the input fixture for one minute (E3). The capture is stored owner-only and is a full device fingerprint | #246, #247, #248 | Yes |
| 5 | Move the pin to a Camoufox prerelease (beta.41) before any engine switch | #244, #246, #247 | Yes, after E4 passes, shipped with the L1b fixes as one identity version |
| 6 | Allow 2–6 protected first loads for E7 after the quiet window | #246 | Yes. One private-mode load per arm per target, spaced, coordinated with #102 |
| 7 | † Opt-in capture of derived input timing during handoffs. This changes "the journal records … never page content or input" | #248 | Not yet. Decide after E2 and E3 show whether a model fitted to the user is closer to chance than the public fit |
| 8 | † **Default input speed:** a fast person's pace (#248) against the fastest point the gate passes | #248 | The gate-derived floor (E2); `mj-fast` until then. Record that speed slows only on a measured signal |
| 9 | † Wording-only challenge matches become *suspected* and open no breaker until confirmed. This refines "any block, and any challenge the tool could not clear" | #245 | Accept |
| 10 | † **Pacing extends from site to vendor:** honour `Retry-After` and RateLimit, a shared search budget and cache across sessions, and admission control that refuses a load predicted to block, with a handoff offer | #243 | Accept |
| 11 | ε, the share of a vendor's reach agents may spend before admission control refuses | #243, #226 | Start at 20% per vendor and egress over 24 hours |
| 12 | † Randomised, propensity-logged challengers to loosen limits. This refines "limits loosen only when the detection report shows a site stays clean" | #243 | Accept for the search engines only, never for shared-reputation vendors |
| 13 | † **Tool-side puzzle solving.** Today "the tool … answers single-click checks" and puzzles go to the human | #247 | Not yet. Allow only per type, after E8 shows acceptance, with a one-attempt budget, and never on a signed-in step without opt-in |
| 14 | Audio challenges: fallback only, journaled, with a budget that shrinks with use | #247 | Yes, if item 13 is accepted |
| 15 | Register an owned domain with real vendor keys, and send Precursor traces to Cloudflare in Monitor mode (E8) | #244, #247 | Yes. It is the only commercial measurement that spends no third party's reputation |
| 16 | Ship trained captcha solvers in a public release, given the DMCA §1201 exposure raised in #232 | #247 | No, until legal advice says otherwise. Local use only |
| 17 | † Enrol a live-web passkey per site as an extra authenticator on the user's accounts | #246, #225 | Yes, for sign-in, as an authenticator the user approves |
| 18 | Web Bot Auth: a dormant per-site signer under a key directory the user owns | #246 | Keep it dormant. Register nothing |
| 19 | A dedicated Mac for a headed honest Firefox | #246 | Defer until headless residuals are shown to matter |
| 20 | † New journal fields: vendor presence, server signals, request class, budget held, structural counts, build stamp, puzzle-attempt metadata | #243, #245, #247 | Accept. They fit the current rule. Record them under detection measurement |
| 21 | Opt-in federated aggregates (DAP or Prio), which send vendor counters off the machine | #243, #245 | Defer until there are other users. Keep the counters vendor-level |

## Contradictions and overreach

| # | Where | Issue | Resolution |
| --- | --- | --- | --- |
| 1 | #244, #246 | "Only a browser with no automation channel inside the engine is durable" and "driving is now the leading L1 discriminator" both rest on camoufox#955. That is **S1**: reporter-closed, Linux, 4 passes, and a confounded Playwright control | Treat it as a hypothesis. E7 tests it from this egress |
| 2 | #246 | The honest Firefox is credited with the #955 control's pass. But the control probably sent no input, while the honest Firefox would use privileged synthesis, which is Juggler's mechanism without Playwright's patches | E5 asserts residue under input, not only under navigation |
| 3 | #246 | Ranked "high" without a capability inventory. Handoff screencast, region capture, dialogs, file chooser, response bodies and focus emulation ride on Juggler and Playwright patches today | They are on E5's parity checklist |
| 4 | #246 | Its top tier, "honest Firefox + patches", is a patched build. It reintroduces release lag, and the decisions allow engine patches only on an open Chromium | Rank the unpatched honest Firefox first. Patches become a separate decision after E3 sizes the residual |
| 5 | #247 against #246 | #247 makes coalesced input a reason for Chromium. #246 calls Chromium wrong for a Firefox user. Neither measured real hardware or the alternative dispatch | Juggler's serialised-ack dispatch is a plausible cause. E3 and E5 settle it |
| 6 | #247 against #248 | #247 recommends Cursory paths now. #248 recommends its own parametric model, and its argument against fixed generators applies to Cursory's shared public bank | Use the parametric model. Cursory becomes an E2 arm |
| 7 | #248 | The default speed is justified by absence of evidence, which is imitation and contradicts the decisions' "capability, not imitation". 100–120 ms per character is slower than its own fast-person arm | Gate-derived default (E2), `mj-fast` meanwhile |
| 8 | #248 | "L2, fully and durably" rests on one open detector, 1–4 runs, a throttled shell, and a harness outside the broker | It ships behind the input gate. Durability is unproven |
| 9 | #244 | "L2 and L3 cannot have caused" first-load blocks ignores cross-customer reputation built on other sites of the same vendor | True per page, not per vendor |
| 10 | #244 against #243 | #244 reads same-site loads under 2 s as about three times riskier. #243's within-site model finds no spacing effect | #244's table is raw and confounded with parallel `fetch`. Neither result justifies slowing |
| 11 | #244 against #246 | #244 says fonts, voices and canvas are drawn per launch. #246 and the journal's constant identity digest suggest one device | The stability check across two launches settles it, in E4 |
| 12 | #245 | Readers may take 79% as a field rate. It is synthetic, and the field rate is unknown. The two field false positives in #243 are real | The gate is right whatever the rate |
| 13 | #243 | Tier 3 admission control prevented nothing on this journal when the vendor is learned from loads. Its demonstrated value rests on vendor presence existing first | It stays at tier 3, after E6 |
| 14 | #247 | Solver results are on its own synthetic fixtures. The motion fixture is simpler than MVCAP, the jigsaws have a known shading model, and the audio is synthetic speech | Flagged **[loopback only]**. Gated on E8 |
| 15 | #246, V4 | Alternating Camoufox and the honest Firefox against one target from the user's egress shows two devices from one address. The decisions call that a signal in itself | Private mode, one load per arm per target, spaced, and only after E5 |
| 16 | #244 | "Precursor GA later this year" and the silent-response roadmap are vendor statements of intent. The patents show intent, not deployment | Plan for them, but do not slow down on them |

## Limits

- This synthesis adds no field measurement. Its numbers come from the six reports and their stated conditions: one user, one residential egress, 3–4 days of page-load classes, loopback fixtures and a timer-throttled shell.
- The Juggler and coalescing inference rests on the pinned build's source comments and a pref name found in the binary. The pref's default value and Gecko's coalescing conditions for synthesized events were not checked.
- AutoConfig on branded release Firefox is from memory and unverified.
- No vendor page, #102 target, DataDome, Akamai, HUMAN or Kasada page was loaded. The only outside reads were GitHub API calls for camoufox#955, #855 and the release list.
