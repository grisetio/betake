# Automation ceiling for challenges and sign-in

Date: 2026-10-29. Evidence, not requirements.

Issues: [#92](https://github.com/grisetio/live-web/issues/92), [#177](https://github.com/grisetio/live-web/issues/177)–[#183](https://github.com/grisetio/live-web/issues/183)

## Question

Which challenges and sign-in steps does live-web clear with no human today, and which stop for one? The answer decides whether #92, which hands a tab to the human, is needed and what it must cover.

## Conditions

| Component | Identifier |
| --- | --- |
| live-web | `3bc6644` (main, deployed), isolated broker from the worktree |
| Camoufox browser | 156.0.1-beta.36 (pinned Nix store build) |
| Add-ons | uBlock Origin 1.75.0, Consent-O-Matic 1.1.5 |
| Profile | Fresh and temporary, signed in to nothing, deleted afterwards |
| Mode | Headless, as shipped |
| Host and egress | macOS arm64; the user's French residential egress, the same as in the [engine matrix](engine-matrix-2026-10.md#ip-effect) |
| Window | 2026-10-29 04:06–04:39 UTC |

The user's broker, socket and profile were not used. No real account was signed in. The five #102 targets (Yelp, Zillow, Glassdoor, Best Buy, Reddit) were not visited.

## Method

- Every step was a live-web CLI command against the isolated broker, as an agent would issue it. There was no page JS eval and no reading of answers from the DOM or network.
- Puzzles were attempted only on vendor demo pages and testing aggregators (demo.omocaptcha.com, accounts.hcaptcha.com/demo, Google's reCAPTCHA demo, geetest.com's demo). No puzzle guarding a real sign-in, sign-up or checkout was touched.
- Puzzle images were read by the agent from `look` and `look @ref`. Nothing was sent to a solver or any third party.
- Sign-in used published demo credentials: the-internet.herokuapp.com, authenticationtest.com, webauthn.io, and the FirebaseUI demo.
- Single-click handling with a known outcome was checked on loopback fixtures that load a vendor's widget with its official test sitekey.
- Calls are live-web commands. Seconds are wall-clock time from the first to the last command of an attempt. They include the agent's reasoning between calls; the tool's own time per command was 0.1–2.7 s, apart from the 20 s challenge wait.

### Protected loads

A protected load is a top-level load of a page that phones a protection vendor. 23 were logged and 22 were made; the reCAPTCHA fixture was refused locally by the loopback cooldown before any request. Clicks inside a demo that fetched a new challenge from the same vendor were not counted as separate loads.

| UTC | Vendor | Target |
| --- | --- | --- |
| 04:06:56 | Google reCAPTCHA | recaptcha-demo.appspot.com v3 scores |
| 04:07:07 | Cloudflare | demo.turnstile.workers.dev |
| 04:09:12 | Cloudflare | scrapingcourse.com/cloudflare-challenge |
| 04:10:01 | Google reCAPTCHA | google.com/recaptcha/api2/demo |
| 04:10:54 | hCaptcha | accounts.hcaptcha.com/demo |
| 04:12:08 | GeeTest | geetest.com adaptive captcha demo |
| 04:16:11 | Arkose | demo.arkoselabs.com |
| 04:18:51 | Arkose | demo.omocaptcha.com FunCaptcha |
| 04:23:07 | AWS WAF | demo.omocaptcha.com AWS example (not attempted: it frames a retailer) |
| 04:23:23 | Anubis | anubis.techaro.lol |
| 04:23:38 | Google reCAPTCHA | google.com/recaptcha/api2/demo, second attempt |
| 04:25:51 | AWS WAF | demo.omocaptcha.com AWS amazonaws example |
| 04:26:02 | Cloudflare | demo.omocaptcha.com Turnstile |
| 04:28:31 | AWS WAF | demo.omocaptcha.com AWS wslab example |
| 04:28:58 | hCaptcha | demo.omocaptcha.com hCaptcha |
| 04:31:02 | GeeTest | demo.omocaptcha.com GeeTest v4 |
| 04:33:42 | GeeTest | demo.omocaptcha.com GeeTest v4 nine-image |
| 04:35:31 | Cloudflare | loopback Turnstile gate, test sitekey |
| 04:36:22 | Google reCAPTCHA | loopback reCAPTCHA gate (refused locally, never loaded) |
| 04:36:29 | DataDome | leboncoin.fr |
| 04:36:37 | Akamai | airfrance.fr |
| 04:36:46 | PerimeterX/HUMAN | walmart.com |
| **04:39:09** | DataDome | lacentrale.fr, **IP-level block; study stopped** |

The last protected load was at **2026-10-29T04:39:09Z**. Any #102 quiet window starts from there.

Spacing slip: the two Cloudflare loads at 04:07:07 and 04:09:12 were 125 s apart, below the 150 s minimum. From then on a wrapper enforced 160 s per vendor.

## Matrix

Outcomes:

- **auto**: passed with no action.
- **click**: passed through the tool's single-click handling.
- **agent**: passed with agent actions.
- **human**: stopped and classified as needing a human.
- **silent**: failed silently or misclassified.

### Automatic checks

| Item | Target | Outcome | Evidence | Calls | Seconds |
| --- | --- | --- | --- | --- | --- |
| Cloudflare managed challenge | scrapingcourse.com/cloudflare-challenge | auto, then **silent** | `open` cleared it in 2.5 s and returned the protected page. The journal then recorded the load as `blocked` (`cloudflare_cookie_forbidden`, 403) and cooled the site down for 10 minutes, so the next `open` 26 s later failed with `site_cooling_down`. [#177](https://github.com/grisetio/live-web/issues/177) | 2 | 2.5 |
| Non-interactive Turnstile | demo.turnstile.workers.dev | auto, but uninformative | The page uses a test sitekey, which always passes | 3 | 7 |
| Turnstile | demo.omocaptcha.com | not measurable | The widget answered "Unable to connect to website" (sitekey or domain error on the demo) | 10 | 34 |
| reCAPTCHA v3 | recaptcha-demo.appspot.com | auto | Score 0.9 on the fresh profile | 2 | 6 |
| Anubis proof of work | anubis.techaro.lol | auto | Classified `anubis_pow` and cleared during `tab new` | 3 | 3.7 |
| DataDome | leboncoin.fr | auto | Admitted on the first load as `ok` | 2 | 0.5 |
| DataDome | lacentrale.fr | **silent**, IP-level block | HTTP 403. A DataDome frame read "Access is temporarily restricted … Automated (bot) activity on your network", naming this network's IP. Journaled `blocked` (`datadome_cookie_forbidden`) with a 10-minute cooldown, but `open` exited 0 with the title "lacentrale.fr" and no signal to the agent. [#180](https://github.com/grisetio/live-web/issues/180) | 4 | 10 |
| Akamai | airfrance.fr | auto | Admitted as `ok`. Bot Manager's presence was not verifiable without reading cookies | 2 | 0.8 |
| PerimeterX/HUMAN | walmart.com | auto | Admitted as `ok` | 2 | 1.0 |
| AWS WAF | omocaptcha wslab and amazonaws examples | not measurable | One admitted with no captcha shown; the other answered "Server Not Found" | 10 | 31 |

The La Centrale block matches the [engine matrix](engine-matrix-2026-10.md#ip-effect): from this egress, DataDome admitted the first request after a long pause and challenged or blocked requests that followed within minutes. Leboncoin, a DataDome site, had been loaded 160 s earlier. Unlike the engine matrix's challenges, this time DataDome served a block page with no puzzle, so no human could have cleared it either.

### Single-click checks

| Item | Target | Outcome | Evidence | Calls | Seconds |
| --- | --- | --- | --- | --- | --- |
| Turnstile, interaction required | Loopback gate with Cloudflare's always-interactive test sitekey | **human**, wrongly | Classified as a Cloudflare checkbox. The handler found no checkbox to click (Turnstile's box is in a closed shadow root that `find_checkbox_box` cannot reach and `snapshot -i` does not list). `open` failed with `challenge_needs_human` after 20.2 s and cooled loopback down. The agent's `look` then `click --at 25,67` passed at once. [#178](https://github.com/grisetio/live-web/issues/178) | 5 | 42 |
| reCAPTCHA v2 checkbox | google.com/recaptcha/api2/demo | agent click, then puzzle | `read` listed no ref for the checkbox, while `snapshot -i` did. [#182](https://github.com/grisetio/live-web/issues/182) Clicking it served an image grid both times; the click alone never passed | 3–5 | — |
| hCaptcha checkbox | accounts.hcaptcha.com/demo, demo.omocaptcha.com | agent click, then puzzle | Clicking the checkbox served an image puzzle each time | 2 | — |
| reCAPTCHA and hCaptcha through the handler | Loopback fixtures | not run | The loopback cooldown left by the Turnstile gate refused the reCAPTCHA fixture. The hCaptcha fixture was not run after the IP-level block. From the code: the rule `hcaptcha_challenge` matches the `newassets.hcaptcha.com` frame with kind `PUZZLE`, so a short gate page that shows only hCaptcha's checkbox frame would likely be treated as a puzzle and never clicked. Unverified | — | — |

The tool's single-click handling never ran on a public target here. On every public page tested, the checkbox was embedded in a longer page that the classifier does not inspect, as it intends, and the handler runs only after navigation.

### Puzzles

No account was signed in, and every target was a demo.

| Type | Target | Attempts | Solved | Calls / seconds per attempt | Vendor escalation | live-web limit met |
| --- | --- | --- | --- | --- | --- | --- |
| reCAPTCHA v2 image grid | Google demo | 2 | 2 | 17 / 49; 12 / 56 (image part of a 28-call, 119 s attempt that first probed audio) | Second attempt, after the audio probe, served 4×4 instead of 3×3 | Tile clicks reported "no interactive changes" [#183](https://github.com/grisetio/live-web/issues/183) |
| reCAPTCHA v2 audio | Google demo | 0 | — | 4 to reach the MP3 | — | The agent cannot hear. The MP3 opened as a media tab with no refs, and `save` cannot target it. Uploading audio was out of bounds |
| hCaptcha image | accounts.hcaptcha.com/demo | 1 | 1 | 22 / 69 (two pages) | None seen. `siteverify` returned success | Clicks reported "no interactive changes" |
| hCaptcha image, "Difficult" | demo.omocaptcha.com | 2 | 1 | about 11 / 46; about 10 / 40 | The failure silently served a fresh challenge | Nothing reported the reset ([#183](https://github.com/grisetio/live-web/issues/183)); found only by `look` |
| GeeTest v4 slide | geetest.com, "Bind to button" | 2 | 2 | 7 / 34; 6 / 24 including a deliberately short drag | None. A deliberately short drag left the puzzle open for a retry | None |
| GeeTest v4 slide | geetest.com, default Float | 0 | — | — | — | Every observing command auto-dismissed the puzzle dialog. Nobody could solve it through live-web. [#179](https://github.com/grisetio/live-web/issues/179) |
| GeeTest v4 slide | demo.omocaptcha.com (Float, in an iframe) | 1 | 1 | 13 / 78 | None | `drag` reported "the gesture had no effect: nothing moved" while the slider moved and passed ([#183](https://github.com/grisetio/live-web/issues/183)) |
| GeeTest v4 icon order | geetest.com | 1 | 1 | 10 / 41 | None | OK button had no ref, so `click --at` |
| GeeTest v4 gobang | geetest.com | 1 | 1 | 8 / 28 | None | `drag` had no effect; two clicks worked |
| GeeTest v4 IconCrush | geetest.com | 1 | 1 | 6 / 17 | None | None |
| GeeTest v4 nine-image | demo.omocaptcha.com | 0 | — | 12 / 68 trying to see it | — | The float rendered as a band of about 133 px, and the prompt never became visible. Whether the site or headless nested-frame rendering caused it was not determined |
| Arkose FunCaptcha | demo.omocaptcha.com | 1, plus one abandoned | 0 | about 45 / 260 | The retry went from 2 to 3 rounds and added chromatic noise | Frame clipped to about 133 px. `look @ref` upscaled a 178 px image 3.2× into blur, partly covered by page buttons. `save` refused the canvas ("no source"). The UI was in Finnish, not one of the identity's languages |
| Arkose | demo.arkoselabs.com | 0 | — | 7 | — | A black, empty document. Not attemptable |
| Self-hosted text OCR | authenticationtest.com | 1 | 1 | 8 / 11 | — | The captcha image had no ref |

Totals:

| Family | Solved / attempted |
| --- | --- |
| reCAPTCHA image | 2/2 |
| hCaptcha | 2/3 |
| GeeTest v4, all four types reached | 6/6 |
| Arkose | 0/1 |
| Text OCR | 1/1 |

Three types were never attemptable: reCAPTCHA audio, GeeTest nine-image, and the Arkose demo. The samples are one or two attempts per type, from one fresh profile, on demo pages, within one half hour.

### Sign-in

| Step | Target | Outcome | Calls | Seconds | Notes |
| --- | --- | --- | --- | --- | --- |
| Username and password | the-internet.herokuapp.com | agent | 5 | 5 | |
| Multi-step, email then password | authenticationtest.com | agent | 11 | 12 | |
| TOTP | authenticationtest.com | agent | 8 | 9 | The agent computed the code locally from the demo's published seed. A wrong code was refused, as a control |
| Pop-up window login | authenticationtest.com | agent | 20 | 23 | The pop-up became a new tab. After `reload`, the opener showed the signed-in state. `tab list` kept stale URLs and titles. [#181](https://github.com/grisetio/live-web/issues/181) |
| OAuth pop-up | FirebaseUI demo, GitHub | reached the provider's form; stopped by rule | 12 | 38 | No account was used. A Google One Tap frame was also present |
| Passkey (WebAuthn) registration | webauthn.io | **silent** | 9 | 66 | After Register, nothing changed, and no report, error or success appeared for 50 s. The passkey prompt belongs to browser or OS chrome, which live-web cannot see. Whether a macOS sheet appeared on the user's screen is unknown |
| Emailed code | — | not tested | — | — | Needs a mailbox. No demo offers one without an account |
| SMS code | — | not tested | — | — | Needs the user's phone |

Passwords passed through CLI argv and the agent's context. The journal did not record them.

## Readings

### What passes fully automated

On these targets, at these times, from this egress:

- Cloudflare's managed challenge, Anubis, and reCAPTCHA v3 at 0.9 cleared or scored without any action. #177 then misrecorded the cleared Cloudflare load as a block.
- DataDome on Leboncoin, Akamai on airfrance.fr, and PerimeterX on walmart.com admitted the first load.
- Username and password, multi-step and pop-up sign-ins worked through ordinary agent commands.
- TOTP worked whenever the agent could compute the code.

### Where the ceiling is

- **Single-click checks are below where `docs/decisions.md` places them.** The handler could not click Turnstile (#178), so a check that one click passes ends in `challenge_needs_human` and a cooldown. reCAPTCHA v2 and hCaptcha checkboxes escalated to puzzles on click from this fresh profile on their demos. Whether they escalate on real sites with an aged profile is not measured here.
- **Puzzles** stop the tool by design. The agent solved the image-grid and GeeTest types it could see at high rates on demos. It failed Arkose, and could not reach audio, nine-image, or GeeTest in Float mode (#179).
- **Passkeys** have no path at all today. They hang silently.
- **Emailed and SMS codes** need a channel live-web does not have.
- **IP-level blocks** such as La Centrale's are beyond any handoff: no puzzle is offered, and only time or another egress helps. live-web reported success to the agent (#180).

## Recommendation for #92

#92 is needed, but for sign-in more than for puzzles. Its scope can be narrower than its title.

| Kind | Handoff needed? | Why |
| --- | --- | --- |
| Automatic checks | No | They cleared without action, or were blocks a human cannot clear |
| Turnstile and other single-click checks | No; fix #178 | A coordinate click passed. The tool should do it |
| Passkey or WebAuthn prompts | **Yes** | No automated path. The prompt is outside the page. A handoff must also show browser-chrome prompts, not only the page |
| Emailed or SMS codes | **Yes**, unless the agent can read the code (see below) | The code is outside the browser |
| First sign-in to the user's real accounts | **Yes** | Credentials the agent should not hold, and the step where an account is most exposed to a failed puzzle |
| Puzzles on sites where the user is signed in | **Yes** | `docs/decisions.md` keeps these for the human, and nothing measured here argues otherwise |
| Puzzles with no signed-in account | Optional | See [Policy](#policy) |
| IP-level blocks | No | Nothing to solve. Report and cool down (#180) |

How often would it trigger? In this study, the six sites loaded to observe protection rather than to fetch a puzzle (scrapingcourse.com, Anubis, Leboncoin, airfrance.fr, walmart.com, La Centrale) showed no puzzle: two challenges cleared automatically, three sites admitted the first load, and one was a hard block. Puzzles appeared only on demo pages that serve them on purpose. Passkey and code prompts occur at sign-in. The persistent profile keeps the session afterwards, so they recur roughly once per account per session expiry. That makes the handoff a rare, sign-in-time event, not a per-browse one. Real-use frequency should come from the detection report of the user's broker, which this study did not read.

#179 also blocks #92 itself: a puzzle that every observation closes cannot be handed to anyone.

## Raising the ceiling without a human

| Means | Measured | Fits `docs/decisions.md`? |
| --- | --- | --- |
| Fix the Turnstile click (#178) | A coordinate click passed the interactive test key | Yes. It is the single-click handling the decision already assigns to the tool |
| User-provided TOTP secret | Computing the code from the seed signed in | Partly. The decisions say nothing about holding secrets. The agent can already compute a code from a secret it can read, just as it uploads only files it can read. A broker-side secret store would need its own decision on where the seed lives, and on keeping it out of the journal and the agent's context |
| Emailed code read from the user's webmail in the same profile | Not tested | It is ordinary browsing, so it fits the human-capability floor. It exposes the user's mailbox to the agent, which needs the user's explicit consent per account, and it is a sign-in by the agent to the user's real account |
| Passkeys through a virtual authenticator | Not tested | No. It would create credentials bound to a fake device, contrary to presenting one consistent device. Camoufox's Juggler exposes no virtual authenticator, so it would also need the Chromium switch |
| Agent-solved puzzles | See below | Not under the current decision |

## Policy

The decision says the agent does not solve puzzles, because failed or unusual attempts escalate and put accounts at risk. What this study measured, on demo pages with no account:

| Type | Solve rate | Escalation seen |
| --- | --- | --- |
| GeeTest v4 slide, icon, gobang, IconCrush | 6/6 | None. A wrong slide left the puzzle open |
| reCAPTCHA v2 image grid | 2/2 | 3×3 → 4×4 on the second attempt |
| hCaptcha image | 2/3 | A failure silently served a new challenge |
| Arkose | 0/1 | The retry added a round and visual noise |
| reCAPTCHA audio, GeeTest nine-image | Not attemptable | — |

The evidence does not support changing the decision for signed-in use. Demo pages measure whether the agent can read and click a puzzle, not whether a real site flags the account after a failure, and that is the risk the decision guards against. Escalation was visible within two attempts on reCAPTCHA, hCaptcha and Arkose even here.

It would support, at most, a narrow future change: the agent may make one attempt at a high-solve-rate type (GeeTest, reCAPTCHA image grid) only when no account is signed in to the site, falling back to the human on any failure. live-web cannot tell today whether a site holds an account in its single signed-in profile. Private tabs (#176) would give that condition a clean meaning. This needs measurement on real sites before it becomes a decision.

For agent attempts to be practical, live-web would need:

- puzzle dialogs that stay open (#179)
- action reports that see changes inside frames (#183)
- refs for controls and images inside challenge frames (#182)
- `look @ref` zoom at the source resolution, and `save` for a frame's canvas
- full rendering of nested challenge frames (the 133 px band on OmoCaptcha's GeeTest nine-image and Arkose, cause undetermined)

Audio stays out of reach without sending it somewhere, which is excluded.

## Defects filed

| Issue | Defect |
| --- | --- |
| [#177](https://github.com/grisetio/live-web/issues/177) | A cleared challenge is journaled as a block and cools the site down |
| [#178](https://github.com/grisetio/live-web/issues/178) | The challenge handler cannot click Turnstile |
| [#179](https://github.com/grisetio/live-web/issues/179) | Observing commands dismiss captcha puzzle dialogs |
| [#180](https://github.com/grisetio/live-web/issues/180) | `open` reports success on a blocked page |
| [#181](https://github.com/grisetio/live-web/issues/181) | `tab list` keeps stale URLs and titles after click navigation |
| [#182](https://github.com/grisetio/live-web/issues/182) | `read` omits checkboxes inside cross-origin frames |
| [#183](https://github.com/grisetio/live-web/issues/183) | Action reports miss changes inside frames |

Not filed, because no failure was observed:

- The challenge handler runs only after navigating commands, so a click that lands on a challenge page is not settled.
- An hCaptcha checkbox frame alone would classify as a puzzle.
- The passkey hang has no failure live-web could detect; it is listed under #92 instead.

## Limits

- One egress, one fresh profile, and one half hour. The study ended early on the La Centrale block, so the loopback reCAPTCHA and hCaptcha handler checks were not run.
- One to three attempts per puzzle type. Rates describe these demos only.
- A fresh, unsigned profile probably escalates more readily than the user's aged profile, so the checkbox results may understate passes in real use.
- The Turnstile demos were uninformative (test key; misconfigured demo), so real non-interactive Turnstile on a protected site was not measured.
- Detection outcomes describe these targets at these times only.
