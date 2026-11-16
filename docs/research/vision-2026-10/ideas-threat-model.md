# Ideas round: the detection threat model

Date: 2026-10-30. Evidence and recommendations, not requirements.

One of six research reports in the October 2026 ideas round. It states how bot detection works today at each level of the working ladder, where it is heading in the next 12–24 months, how often the user's agents meet it, and what each level needs. The candidate implementations themselves belong to the other reports. This one supplies the yardstick they are judged by.

## Method

- **Earlier reports, used as evidence only:** #232 (state of detection and declared agents), #241 (offline detectors against live-web), #227 (challenges and puzzles), #222 (reach and identity) and #234 (models and the web stack). Their policy conclusions are not accepted.
- **Primary sources read on 2026-10-30** with `live-web fetch --private`:
  - Cloudflare's detection-engine and clearance docs, and the Precursor and "good and bad agentic behaviors" posts;
  - Google Fraud Defense release notes, challenge types and agent monitoring;
  - AWS WAF Bot Control rules;
  - Fastly Bot Management docs;
  - F5's press release and Imperva's product page;
  - the Arkose agent test, the hCaptcha blog index and Vercel BotID;
  - five arXiv abstracts.
- **APIs, with plain `curl` or `gh`:**
  - GitHub: Camoufox issues, detector repositories and their changelogs, and public reverse-engineering repositories;
  - Google Patents: vendor filings with priority dates from 2024 onward;
  - Chrome Platform Status: DBSC and Private State Tokens;
  - Hacker News Algolia, for stories since 2026-05-01;
  - arXiv, until it rate-limited.
- **Exposure:** the read-only journal for 2026-10-26 to 10-29, queried as aggregates, plus the corpus in `f443773:docs/dogfood-corpus.md` and #102. Only domains and counts appear below.
- **Nothing was loaded from** DataDome, Akamai, HUMAN or Kasada, or from #102's targets. No `live-web search` was run. No site blocked or challenged this task.
- **Confidence marks:**
  - **P:** read in a primary source on 2026-10-30.
  - **P\*:** primary, read by an earlier report on 2026-10-29 and not re-read here.
  - **S:** secondary (a competitor, a reverse-engineering repository, an issue report).
  - **U:** unverified.

## Answer in brief

1. **Every vendor block the user's agents met was decided on the first page load of that site.** That covers 9 of 9 blocks (Cloudflare 4, DataDome 3, Akamai 2), 18 of 50 Cloudflare challenges and 3 of 5 reCAPTCHA challenges. No input had been sent by then. These outcomes come from L1 (environment) and L4 (reputation). L2 and L3 cannot have caused them.
2. **L2 is today's measured weakness for interactive work, but the journal barely shows it.** Double Agent classes live-web as an agent from `fill`, `type` and ref clicks alone (#237, #238). Yet 95% of journaled page loads came from `fetch` and `search`, which send no input. L2 exposure grows with every interactive task, and Cloudflare's Precursor is the vendor product that would score it.
3. **L1 has a known tell and an unknown one.**
   - **The known one:** the pinned build exposes Juggler through `chrome://`, which hCaptcha probes and uses to reject tokens (camoufox#847).
   - **The unknown one:** DataDome's device check separates a Juggler-driven Firefox from an uninstrumented one even after that tell is removed (camoufox#955, S). If that holds, no Camoufox configuration, and no in-engine automation agent, is durable against DataDome. Only a browser with no automation channel inside the engine is.
4. **The 12–24-month direction is session-long, cross-customer and silent.**
   - **Session-long:** behaviour is scored across the whole session: Precursor, F5's correlated telemetry, AWS session volume.
   - **Cross-customer:** device IDs persist across sessions and accounts (F5, from Q4 2026), and agents are classed across a vendor's customers (Google "suspected agents", Cloudflare trust bands).
   - **Silent:** responses no longer announce themselves. Planned or patented responses include randomised block, challenge or allow; poisoned content; artificial queues; generated decoy pages; and slow-walked requests. A journal that counts only challenge pages will undercount detection.
5. **L5 is real but rare, and no client-side technique reaches it.** Three gates rest on a device or a person: Google's QR challenge (verified in the phone's trusted environment), Private Access Tokens (Apple's networking stack only) and passkey gates. The journal shows no L5 encounter. Each of these needs a real-device or identity path.

## The ladder, refined

The working ladder holds. Four refinements:

| Level | Refinement | Why |
| --- | --- | --- |
| L1 Environment | Split into **L1a driver residue** (Juggler, focus override, page-visible setters, request interception), **L1b device coherence** (one device across launches, contexts, window geometry and GPU) and **L1c network** (TLS/JA4, HTTP/2, headers) | They fail for different reasons and need different fixes. #955 shows L1a surviving when L1b and L1c are clean |
| L2 Event heuristics | Add **cross-stream coherence**: keyboard events only while a field is focused, pointer activity matching visibility time, and input to a tab that is not the user's | Precursor's evaluators "confirm that pointer activity correlates with page visibility duration, or that keyboard events only fire when a text field is focused" (P) |
| L3 Behavioural ML | Add **agent conduct** next to human-population comparison: think-then-act cadence, views with no interaction, request volume per session, and navigation flow | Double Agent's `think_then_act`, AWS `TGT_VolumetricSession`, Akamai's flow patent and F5's business-flow patent all score conduct rather than biomechanics |
| L4 Reputation | Add **device identity across accounts** and **agent-class reputation** | F5 persistent device IDs; Google and Cloudflare agent classes; Castle naming Camoufox among attacker stacks (S, via #222) |
| L5 Attestation | No change | — |
| Cross-cutting | **Silent response** and **policy refusal** | Silent: deception and degradation replace challenge pages. Policy refusal is already a decision (stop on a refusal page). Robots-level agent blocks remain open in #232 |

## Per vendor: what is checked today, and where it is heading

Level tags show what each vendor checks. "Journal" is the user's agents' encounters from 2026-10-26 to 10-29.

| Vendor | Today | Direction, 12–24 months | Evidence (date, confidence) | Journal |
| --- | --- | --- | --- | --- |
| **Cloudflare** | **L1:** a Heuristics engine on all requests ("a growing database of malicious fingerprints") and JavaScript Detections for headless browsers.<br>**L3:** a supervised ML bot score from headers, session and browser signals, plus optional per-zone unsupervised anomaly detection.<br>**L2/L3:** Precursor injects a script that logs pointer, keyboard, focus and visibility for the whole session and cross-checks the streams. When armed, it updates `cf_clearance` and can re-challenge.<br>**L4:** `__cf_bm` smooths the score per visitor. Clearance is tied "to the specific visitor and device" and is also "behavior-bound".<br>**L5:** a PAT removes some steps but not the challenge page (P\*) | **Adaptive Intelligence:** a self-retraining ML engine, "near future".<br>**Precursor GA:** "later this year".<br>**Silent responses**, "towards the end of the year": randomised block, challenge or allow, AI Labyrinth Maze and Poison, and queueing for good agents. Patent US20260189598A1 adds an artificial queue for suspected bots that never reaches the origin.<br>**Verified-bot trust bands** published on Radar | [Detection engines](https://developers.cloudflare.com/bots/concepts/bot-detection-engines/), [clearance](https://developers.cloudflare.com/cloudflare-challenges/concepts/clearance/) (P); [Precursor](https://blog.cloudflare.com/introducing-precursor/) 2026-07-13 (P); [behaviours post](https://blog.cloudflare.com/good-and-bad-agentic-behaviors/) 2026-08-07 (P); [patent](https://patents.google.com/patent/US20260189598A1) published 2026-07-02 (P); trust bands 2026-10-16 (P\*) | 50 challenges on 24 sites: 28 cleared, 4 unresolved, 18 with no outcome recorded. 4 blocks (`cf_cookie_forbidden`), all on first load |
| **DataDome** | **L1a:** a device check (`rt='i'`) blocked every Camoufox build and configuration tested, and stock Firefox driven by Playwright, on a residential egress. It admitted stock Firefox driven only by a WebExtension, 4/4. Removing the Juggler `chrome://` tell (beta.38) did not change the result.<br>**L4:** challenges here followed the egress, not the engine | Agent identification and an agent trust score are documented, but the pages are unread | [camoufox#955](https://github.com/daijro/camoufox/issues/955) 2026-10-25 (S); [engine matrix](../engine-matrix-2026-10.md) (local); #102 | 3 blocks (3 sites), all on first load. The 2 "challenges" on search engines are #230 false positives |
| **Akamai** | **L1/L3:** a `sensor_data` payload of 58 fields in which the canvas fingerprint and mouse trajectory weigh most. Sensor v3 and a new `sbsd` type are current. A payload that looks unrealistic may be admitted but slowed (S).<br>**L1c:** JA3.<br>A 2026 measurement found a 26% block rate for automated configurations | **Patents:**<br>- Browser impersonator detection, an edge ML system that combines device-anomaly patterns with false-positive tuning (WO2025166326A1, 2025-08-07).<br>- ML-generated decoy pages that trap bots in fake navigation loops (WO2025250855A1, 2025-12-04).<br>- Signal collection that changes dynamically so telemetry cannot be replayed or spoofed (WO2026123020A1, 2026-06-11).<br>- A proof-of-work challenge that also costs memory and time (WO2026148232A1, 2026-07-09) | Patents (P, abstracts); [akamai2.0-sensor_data](https://github.com/xiaoweigege/akamai2.0-sensor_data) 2026-10-18 (S); [arXiv 2606.14525](https://arxiv.org/abs/2606.14525) (P) | 2 blocks (`_abck` rejected, 2 sites), both on first load |
| **HUMAN** (PerimeterX) | **L1a:** reported to detect Camoufox when Playwright request interception is used (2025-04).<br>**L4:** Agent Trust Levels: every agent starts at Medium, and High needs a per-request key or a strong behaviour record.<br>Agentic browsers are told apart by small implementation artefacts | U: AgenticTrust and anything since June | [camoufox#271](https://github.com/daijro/camoufox/issues/271) (S); Agent Trust Levels 2026-09-02 (P\*, via #227) | 0 classified |
| **Kasada** | **L1:** an obfuscated VM script with proof of work, and TLS differences from stock Firefox (one report).<br>**L4:** AI Agent Trust ranks agents by verification strength, from Web Bot Auth down to user agent and IP.<br>Vercel BotID's Deep Analysis runs on Kasada | U | [kasada-full-reverse](https://github.com/reverseSHA256/kasada-full-reverse), outdated (S); camoufox#686 row for realtor.com, 2026-02 (S); [Vercel BotID](https://vercel.com/docs/botid) (P); Kasada site (P\*, via #227) | 0 classified |
| **Arkose** | **L2/L3:** behavioural biometrics captured *while* a user solves its puzzle. A four-layer agent test (user agent, mouse, DOM, network) flagged Muse because every hop had the same step count.<br>**L4:** Agent Trust Manager | **Patent:** biometrics recorded during the puzzle, then classified (US20260238641A1, 2026-08-13).<br>"Compute costs that scale with how suspicious the session looks" | [Arkose test](https://www.arkoselabs.com/blog/every-agent-hides-somewhere-none-hide-everywhere) 2026-09-18 (P, a vendor's own test); patent (P) | 0 |
| **Google reCAPTCHA** (Fraud Defense) | **L3/L4:** a v3 score. The Policy Engine (preview) triggers challenges by score, IP, ASN, user agent or verified bot identity.<br>An agent dashboard counts "suspected agents" that "self-declare … or exhibit agentic behavior".<br>**L5:** a QR challenge that moves verification into the trusted execution environment of the user's phone | QR challenges spreading wherever the Policy Engine flags a session. DBSC shipped in Chrome 145 desktop; Mozilla's position is negative | [release notes](https://docs.cloud.google.com/recaptcha/docs/release-notes), [challenge types](https://docs.cloud.google.com/recaptcha/docs/select-challenge-types), [agents](https://docs.cloud.google.com/recaptcha/docs/monitor-agents) (P); [Chrome Platform Status](https://chromestatus.com/feature/5140168270413824) (P) | 5 challenges on 3 sites (one retailer group), none cleared; 3 on first load |
| **hCaptcha** | **L1a:** `hsw.js` probes `new Worker("chrome://juggler/…")`, and every token from a Camoufox up to beta.37 is rejected on the server, even ones a person solved. Playwright globals leaked in one wrapper release.<br>Challenge types are "rapidly discarded or updated" once solve rates rise | Web Bot Auth support, and a per-user agent header supplied by partner platforms. The WebMCP `requires_human` tool can never reach Firefox | [camoufox#847](https://github.com/daijro/camoufox/issues/847) 2026-10-10 (P); [#733](https://github.com/daijro/camoufox/issues/733) (S); [blog index](https://www.hcaptcha.com/blog) (P) | 0 classified. Pages with a captcha badge or form: 14 |
| **AWS WAF** | **Common rules:** an automated-browser signal, known bot data centres, non-browser user agents.<br>**Targeted rules,** through a token minted by a JS SDK: automated-browser and browser-inconsistency signals from browser interrogation, and the presence of automation extensions.<br>Session volume against "historic traffic baselines" over 5 minutes: CAPTCHA, then block at maximum.<br>Tokens reused across IPs, countries or ASNs; ML on coordinated activity.<br>AI agents in two tiers: verified (Web Bot Auth or documented IPs) and unverified | Monetise unverified agents with HTTP 402 on CloudFront | [Bot Control rules](https://docs.aws.amazon.com/waf/latest/developerguide/aws-managed-rule-groups-bot.html) (P); AI tiers 2026-06-15 (P\*) | 0 classified |
| **F5** (Shape) | "Behavioral, device, and client-integrity telemetry" correlated across interactions. Detects emulators, device spoofing and tampering | Persistent device IDs "across multiple sessions and accounts", in limited availability from Q4 2026. An agent-aware policy for humans, trusted agents and bots. A patent on business-flow patterns (EP4794290A1, 2026-08-19) | [press release](https://www.f5.com/company/news/press-releases/bot-defense-device-intelligence-agentic-ai-detection) 2026-09-15 (P); patent (P, title only) | 0 |
| **Imperva** (Thales) | "Over 700 dimensions": client interrogation, behaviour, ML, connection characteristics and threat intelligence | No agent programme found since June | [product page](https://www.imperva.com/products/advanced-bot-protection-management/), undated (P); #232 | 0 |
| **Fastly** | **L1c:** JA3/JA4 fingerprinting.<br>Client challenges: non-interactive proof of work, interactive, or dynamic. Dynamic includes PATs.<br>**L1:** client-side detection of headless browsers through an opt-in script.<br>Recommends blocking any unverified AI-bot claim | Skyfire "Know Your Agent" tokens checked at the edge | [Bot Management docs](https://docs.fastly.com/products/bot-management) (P); "AI bot cosplay" 2026-10-13 (P\*) | 0 |

### Open detectors: where the signatures are moving

| Detector | Latest change | Direction |
| --- | --- | --- |
| Double Agent | Signatures `2026.10.1` (2026-10-04):<br>- S-shaped Bézier paths are now caught.<br>- Kinematics use only moves with no button held.<br>- New features: dead, rage and error clicks.<br>- A candidate family map that puts `click_without_approach` and `think_then_act` under geometry.<br>Signatures `2026.09.6` resolve the agent, operator, controller and client separately | From environment flags to corroborated behaviour families, and to attributing who drives a visit |
| Botscent | 1.1.0 (2026-10-08): named in-app agent browsers by user agent; flags trusted input while the document is hidden | Naming products |
| fpscanner (Castle-sponsored) | False-positive fixes (2026-08-05). Cross-context checks: webdriver, platform and WebGL in iframes and workers | Consistency across contexts |
| CreepJS | No detection change since 2026-06-11 | Static |
| Pixelscan | Flags Camoufox's synthetic fingerprints as "masking". Fonts, voices and noise seeds are drawn independently of a pinned preset | Coherence across properties (camoufox#729, 2026-08) |
| Camoufox itself | Getter-cost parity for `screen.avail*` (2026-10-25) | Timing side channels on spoofed properties are now probed |

### Papers that set the direction

| Paper | Finding | Level |
| --- | --- | --- |
| FP-Agent, [arXiv 2605.01247](https://arxiv.org/abs/2605.01247) (2026-05) | Browser fingerprints barely separate seven agents. Typing, scrolling and mouse behaviour separate them well. Cloudflare caught 1 of the 7 | L2/L3 |
| [arXiv 2606.30119](https://arxiv.org/abs/2606.30119) (2026-06) | Network, HTTP and browser fingerprints together distinguish six web agents, and "stealth and anti-detection mechanisms often increase detectability" | L1 |
| [arXiv 2607.23389](https://arxiv.org/abs/2607.23389) (2026-07) | Headless automation on the same real GPU differs from interactive browsing by 75–106% in frame jitter and timer quantisation. Pilot scale, one GPU | L1b |
| [arXiv 2606.14525](https://arxiv.org/abs/2606.14525) (2026-06) | 10,000 sites: headless Chromium soft-blocked 15%, other configurations 7%. Cloudflare 37%, Akamai 26%. JavaScript probing is wider than blocking suggests | L1 |
| Proof of Human benchmark, 2026-10-20 (P\*) | Turnstile caught scripted Chromium but none of Browser Use, Comet or Grok. reCAPTCHA v3 caught most cloud agents | L1 vs L3 |
| [CN122137685A](https://patents.google.com/patent/CN122137685A) (2026-06) | Detects vision agents from the timing and coordinates of interaction events | L2/L3 |

Also new: an anti-bot script found in a 10,000-site crawl hides strings meant to make LLMs refuse to deobfuscate it ([nullpt.rs](https://nullpt.rs/fingerprinting-bioweapons), 2026-10-28, S). Page scripts now target the models that read them. That fits "agents never run page JS".

## Exposure: what the user's agents actually meet

### Journal, 2026-10-26 to 10-29

There were 5,441 page loads on 803 sites. All ran on one launch configuration: headless, browser `156.0.1-beta.36`, uBlock Origin and Consent-O-Matic, and one identity digest. The device stayed constant.

| Class | Vendor | Loads | Sites | Outcome |
| --- | --- | --- | --- | --- |
| challenge | Cloudflare | 50 | 24 | 28 cleared automatically, 4 unresolved, 18 with no outcome recorded |
| challenge | reCAPTCHA | 5 | 3 | 3 unresolved, 2 with no outcome recorded |
| challenge | DataDome | 2 | 2 | #230 false positives on two search engines |
| challenge | unidentified | 1 | 1 | unresolved |
| blocked | origin or WAF | 18 | 9 | 11 × 403, 7 × 429 |
| blocked | Cloudflare | 4 | 4 | — |
| blocked | DataDome | 3 | 3 | — |
| blocked | Akamai | 2 | 2 | — |
| unclassified | — | 69 | 42 | — |
| ok | — | 5,282 | 778 | — |

Challenges hit 1.1% of loads and blocks 0.5%.

**Command split.** `fetch` drove 3,199 journaled loads, `search` 1,958, `open` 235 and `tab new` 44. All 85 challenges and blocks came from `fetch` (83) and `search` (2). Neither sends pointer or key input.

**When it happens.** The table counts each site's loads in order:

| Gap since the previous load of the same site | Loads | Challenged or blocked | Rate | Excluding repeats right after a challenge |
| --- | --- | --- | --- | --- |
| First load of the site | 808 | 37 | 4.6% | 4.6% |
| under 2 s | 1,670 | 25 | 1.5% | 1.3% |
| 2–10 s | 1,120 | 4 | 0.4% | 0.2% |
| 10–60 s | 772 | 8 | 1.0% | 0.4% |
| 1 min–1 h | 896 | 7 | 0.8% | 0.4% |
| over 1 h | 233 | 4 | 1.7% | 0.4% |

Readings:

- **First contact carries the risk.** The first load of a site is challenged or blocked four times as often as any later load. Every one of the nine vendor blocks happened there.
- **Speed shows only weakly.** Same-site loads under 2 s apart are challenged about three times as often as slower ones (1.3% against 0.2–0.4%), but n is small. Parallel `fetch` of several URLs on one site is confounded with speed.
- **Rate limits are the one signal that clearly speaks to speed.** There were seven HTTP 429 answers on three sites. The 403s on a marketplace and a code host came only after many loads of each.

**Domains.** These are the vendor-attributed domains, enough to see who the agents meet. No URLs or rows are given.

| Vendor | Domains (challenge or block loads) |
| --- | --- |
| Cloudflare | videocardz.com 5, knoppix.net 4, petronellatech.com 4, swappa.com 4, min.news 3. Another 19 sites had 1–2 each, among them glassdoor.com and glassdoor.fr (a #102 target), phonearena.com, justia.com and geizhals.de |
| reCAPTCHA | digitec.ch 2, galaxus.de 2, galaxus.ch 1 |
| DataDome | yelp.com (#102 target), forbes.com, master-outillage.com: 1 block each |
| Akamai | mouser.com, mouser.fr: 1 block each |
| Origin or WAF | ebay.com 5, github.com 4, ungh.cc 2, videocardz.com 2, and 1 each on ebay.ca, divisasboe.es, ecologie.gouv.fr, geizhals.de, zhihu.com |

### Corpus and #102 targets

| Vendor | Targets |
| --- | --- |
| Google (unusual-traffic captcha, consent) | T1 Search, T4 Flights |
| DataDome | T5 Promoneuve, T6 La Centrale, Yelp (#102) |
| Cloudflare | T8 Vinted, T9 PAP, T10 Indeed France, T11 Stack Overflow, Glassdoor (#102) |
| Akamai | O1 Tesla configurator |
| Rate-based anomaly block, vendor unknown | T7 EV Database (after about 36 fetches) |
| Not stated (U) | Zillow, Best Buy and Reddit (#102). Their vendors cannot be checked before the window opens |

### What the agents meet, by level

| Level | Measured exposure | How often |
| --- | --- | --- |
| L1 | Every vendor block and every first-load challenge was decided before any input. The Juggler tell is live on the pin. The window position is inconsistent (#240). All tabs report focus at once (#241, camoufox#855) | 37 first-load outcomes in 4 days, 4.6% of first contacts |
| L2 | Double Agent classes `fill`, `type` and ref clicks as an agent (#241). The journal shows no vendor encounter that L2 caused | 0 attributable, because 95% of loads sent no input |
| L3 | Hidden, not absent. Pages are loaded and left without a single pointer, scroll or key event while the tab reports itself visible and focused. Vendors that score sessions see exactly that. Same-site bursts and rate limits are the visible part | 7 rate-limit answers. The rest is unmeasured |
| L4 | One residential egress is shared by every session and by the user. #102 saw first-touch blocks after 60+ runs in ten minutes. DataDome followed the egress in the engine matrix | Shapes the first-load numbers above |
| L5 | None observed | 0 |

**Not measured:** which vendor silently scored the 5,282 pages that loaded fine. The classifier names a vendor only on a challenge or block page. So HUMAN, Kasada, Arkose, AWS WAF, F5, Imperva and Fastly show zero encounters. That does not mean zero presence.

## Need per level

"Coverable" means a client-side technique can plausibly cover it. "Not coverable" means only a real device, the person or a declared identity can.

| Level | Must cover now | Must cover in 12–24 months | Not coverable client-side |
| --- | --- | --- | --- |
| **L1a** driver residue | Remove the Juggler `chrome://` tell (pin ≥ beta.38, or the 2026-11-01 train). Stop every tab claiming focus. Keep request interception off. Check that page-visible setters stay sealed | Whatever DataDome's device check keys on in a Juggler-driven Firefox (#955). The durable answer is a browser with **no automation agent inside the engine**, such as the WebExtension-driven stock Firefox that passed there, or OS-level input to a real browser | — |
| **L1b** device coherence | One device across launches: fonts, voices and canvas are drawn per launch today (#222, camoufox#729). Make window position agree with event offsets (#240). Keep workers and iframes consistent | GPU render timing under headless. Getter-cost timing. Telemetry checks that change per request. Presence of on-device APIs in the browser family claimed | A headless browser cannot render with interactive timing. Only a visible or real compositor path can |
| **L1c** network | Keep TLS and HTTP/2 those of stock Firefox for the build claimed | JA4 combined with HTTP and browser layers (arXiv 2606.30119) | — |
| **L2** event heuristics | Element clicks with approach, an aim inside the box and a held press (#237). Text through key events with human holds, after a focus click (#238). Keys only while a field is focused. No input to a tab the page believes hidden. Pointer paths whose point count grows with distance and that decelerate | Precursor armed across Enterprise zones. Corroborated families (Double Agent's direction). Vision-agent timing detectors (CN122137685A) | — |
| **L3** behavioural ML | Do not stand out as zero-input page views on sessions that are scored. Keep same-site bursts paced, where the journal shows a cost. Stay under session-volume baselines (AWS) | Population models trained on millions of undisclosed agents (Muse alone has about 10 M users). Intent scored per endpoint and per flow (Akamai, F5, Arkose). **Silent responses**: poisoned content, artificial queues, delays. These need content-integrity checks, not only challenge counts | **Partly.** A client can remove outliers but cannot make machine-speed sessions match human session rhythm without spending human time. The residual is a product choice, measured per site |
| **L4** reputation | Protect the user's egress and accounts. Pace per site and per account, cool down on blocks, and never hammer one site from the shared address. Keep one stable device | Device IDs across accounts (F5, Q4 2026). Agent-class reputation shared across customers. Camoufox classed as an attacker stack | **Yes.** Reputation is history on the user's IP, device and accounts. A client can only avoid spending it. Spoofing the address or device is outside the vision |
| **L5** attestation | Route the QR challenge and passkey gates to the user, which handoff cannot do yet. Detect and classify them so the agent stops | QR challenges spreading through policy engines. DBSC on Chrome, where Firefox has no equivalent. Web Bot Auth and anonymous rate-limit credentials, as an opt-in declared lane | **Yes.** PAT needs Apple's networking stack, the QR challenge needs the user's phone, and passkeys need the platform authenticator. Only the user's real device, the person, or a declared identity covers them |

### What this means for the round's tiers

This is a yardstick, not a choice.

| Tier, simplest to most ambitious | L1a | L1b | L2 | L3 | L4 | L5 | Durability |
| --- | --- | --- | --- | --- | --- | --- | --- |
| Pin move and Camoufox configuration | partial: #847, not #955 | partial | — | — | — | — | Low. It tracks one maintainer's patches |
| Input layer in live-web: approach, holds, keys, paths | — | — | yes | partial | — | — | Medium. Detectors move toward session rhythm |
| A driver outside the engine: an extension in a stock browser, or OS-level input | yes | yes, if stock and visible | yes, with the input layer | partial | — | partial: a real Safari obtains PATs | High at L1. Untested against Cloudflare and Akamai |
| The user's own device and identity: handoff to phone and passkey, a declared lane | — | — | — | — | — | yes | Necessary for L5, whatever else ships |

The journal sets the order of measurement. First-contact outcomes come from L1 and L4, so any tier change should first be measured on first-load challenge rates per vendor. Rates after the first load measure L2 and L3.

## Open questions

1. **What does DataDome's device check key on** once Juggler's `chrome://` tell is gone (#955)? Other leads include Juggler's focus override (camoufox#855), the protocol connection itself, and something correlated off the page. The tell is answerable from this egress only after the quiet window, and only with one load per target.
2. **Presence of vendors on pages that load fine.** Could the journal record a vendor-presence class (script hosts and cookie names only) for "ok" pages? That would show who scores the agents silently.
3. **Silent responses.** How would live-web notice poisoned prices, decoy pages or an artificial queue? Cloudflare's randomised responses will also make challenge rates noisier from late 2026.
4. **The 69 unclassified loads on 42 sites.** Are they unrecognised vendors (Kasada, HUMAN, AWS WAF) or ordinary pages?
5. **GPU render timing.** Does Camoufox headless on macOS differ from interactive Firefox on the same GPU? arXiv 2607.23389 tested Chromium on one GPU.
6. **The L3 residual.** Which scored sites, if any, penalise zero-input page views from a residential, consistent, signed-in device? It can be measured on an owned page running Precursor in Monitor mode, if the user agrees to send traces to Cloudflare.
7. **#102 targets' vendors.** Zillow, Best Buy and Reddit are unverified.

## Vendor pages to read after 2026-10-31 17:45 UTC

- **DataDome:**
  - `https://docs.datadome.co/docs/ai-agent-identification`
  - `https://docs.datadome.co/docs/agent-trust-score`
  - the device-check documentation
  - `https://datadome.co/blog/`
- **Akamai:**
  - Bot Manager documentation on sensor collection and agent categories
  - `https://www.akamai.com/blog/security`
  - `https://www.akamai.com/newsroom/press-release`
- **HUMAN:**
  - `https://www.humansecurity.com/learn/blog/evaluating-ai-agent-trust-humans-agent-trust-levels/`
  - `https://www.humansecurity.com/learn/blog/chatgpt-atlas-vs-perplexity-comet-agentic-browsers/`
  - `https://www.humansecurity.com/newsroom/`
- **Kasada:**
  - `https://www.kasada.io/`
  - `https://www.kasada.io/blog/`

At each, settle what is checked at L1–L3 and how unverified agents are handled. Note any 2026 change to device checks or session scoring.

## Limits

- **Four days of journal.** Most loads were research fetches, not tasks with input, so L2 and L3 exposure in real interactive use is unmeasured.
- **Vendor attribution comes only from challenge and block pages.** Presence on pages that loaded is unknown.
- **The DataDome finding is one reporter's.** It came from a Linux host on residential proxies (camoufox#955) and is unverified from this egress.
- **Patents show intent, not deployment.**
- **Four vendors rest on secondary sources.** DataDome, Akamai, HUMAN and Kasada claims are secondary or second-hand until their pages are read.
- **arXiv rate-limited the API search.** Papers after 2026-10-21 may be missing.
