# Reach and identity

Date: 2026-10-29. Evidence and recommendations, not requirements.

Related: [#102](https://github.com/grisetio/live-web/issues/102), [engine matrix](../engine-matrix-2026-10.md), [headless detectability](../headless-detection-2026-10.md), [automation ceiling](../automation-ceiling-2026-10.md), [agent-browser-runtime](../agent-browser-runtime-2026-10.md)

## Question

How does live-web reach every site at least as well as the user's own browser does, so that no site challenges or blocks the agent more often than the user? Should the agent stay undisclosed, declare itself as an agent where the web admits it, or do both?

## Method

- Sources were standards pages, vendor documentation and blogs, GitHub repositories and releases, arXiv, and Wikipedia, read on 2026-10-29.
- No site behind a bot-protection vendor was browsed. The user's broker and profile were not used.
- Search engines were queried only once. Every other source was fetched from a named URL.
- A helper gathered the engine, detection and egress facts in section 3 from GitHub, arXiv, Cloudflare, Castle, Google Cloud and StatCounter. Facts marked *(helper)* come from its fetches and were not re-fetched here. Its arXiv identifiers were re-checked.
- Anything not verified is marked as such.

## 1. State of the art, October 2026

### Declared-agent identity

| Fact | Date | Source |
| --- | --- | --- |
| The IETF Web Bot Auth working group has adopted the signing protocol, now `draft-ietf-webbotauth-httpsig-protocol-01`. It defines the `Signature-Agent` header, a JWKS key directory and its well-known URI, built on RFC 9421 HTTP Message Signatures. | 2026-10-29 | [datatracker](https://datatracker.ietf.org/doc/draft-ietf-webbotauth-httpsig-protocol/) |
| In that protocol the identifier is the HTTPS URL that publishes the keys. Anyone can stand up such a URL, so a signature proves only "a holder of this URL's key signed this request". The draft states that it says nothing about who operates the agent or whether it is benign. Policy is the origin's. | 2026-10 | same, §4.1, §4.4 |
| The same draft's Appendix D.2 shows a user's agent and a remote browser each signing one request, so per-user signatures layered under a browser operator's signature are anticipated. | 2026-10 | same |
| Several individual drafts are active alongside it: a Signature Agent Card and registry (`draft-meunier-webbotauth-registry-04`), hosted key directories (`draft-singh-webbotauth-hosted-directories-00`), JSON IP-range lists (`draft-illyes-webbotauth-jafar-01`), crawler best practices (`draft-illyes-webbotauth-cbcp-01`), and **Anonymous Bot Authentication** (`draft-rescorla-anonymous-webbotauth-01`). | 2026-07 to 2026-10 | [datatracker](https://datatracker.ietf.org/group/webbotauth/documents/) |
| Anonymous Bot Authentication: an Anchor vets agents and issues them anonymous credentials. A site learns only that some agent endorsed by that Anchor is calling. It cannot block one member, link visits, or see which member read what. The draft names price comparison and anonymous retrieval as uses to protect. It is an early draft without security analysis. | 2026-07-19 | [draft](https://datatracker.ietf.org/doc/draft-rescorla-anonymous-webbotauth/) |
| IETF 127 meets in San Francisco from 2026-11-14. | — | datatracker meetings API |
| **Cloudflare** merged "signed agents" into Verified bots on 2026-07-01. Each bot gets a behaviour (Search, Agent, Training, Transact, …) and an operation label: *Direct*, one operator, or *Intermediary*, a service many end users drive. Cloudflare is experimenting with forwarding end-user identity in an RFC 7239 `Forwarded` header. Joining means a BotBase submission with Web Bot Auth or IP validation, plus a non-abuse policy. | updated 2026-10-08 | [Verified bots](https://developers.cloudflare.com/bots/concepts/bot/signed-agents/), [Web Bot Auth setup](https://developers.cloudflare.com/bots/reference/bot-verification/web-bot-auth/) |
| **From 2026-09-15, new Cloudflare domains block Training and Agent bots by default on pages that display ads.** Each block option also covers "unverified bots that fall under these classifications". | updated 2026-07-01 | [Block AI bots](https://developers.cloudflare.com/bots/additional-configurations/block-ai-bots/) |
| Cloudflare grades Verified bots continuously: whether they honour robots.txt and slow down after a 429. The results become a "trust band" that customers can set a threshold on. Perplexity's bot was de-listed in 2025 for evading blocks. | 2026-10-16 | [blog](https://blog.cloudflare.com/verified-bots-accountability/) |
| Cloudflare's direction is continuous behaviour and trust, not point-in-time checks. Precursor scores pointer, keyboard, focus and visibility across a whole session, and Cloudflare reports sessions that "shift from human to agentic and back". Coming mitigations: random allow, challenge or block for suspected bots; an AI Labyrinth whose *Poison* mode serves fake prices or inventory; and queueing for good agents. | 2026-08-07 | [blog](https://blog.cloudflare.com/good-and-bad-agentic-behaviors/) |
| **DataDome** keeps an agent catalogue with four categories, one of them "Agentic Browser". It ranks identification methods by strength: Web Bot Auth, cryptographic tokens, trusted IP lists and rDNS are *high*; network attribution and client fingerprinting are *medium*; server fingerprinting is *low*. Each customer gets a 0–100 Trust Score per agent, built from identification strength, observed intent and *global reputation*. It partners with authorities such as Visa and Skyfire. | about 2026-04 ("updated 6 months ago") | [identification](https://docs.datadome.co/docs/ai-agent-identification), [trust score](https://docs.datadome.co/docs/agent-trust-score) |
| Visa's Trusted Agent Protocol and Mastercard's Agent Pay both use Web Bot Auth as their authentication layer. Agents register with the payment network. | 2025-10-24 | [Cloudflare blog](https://blog.cloudflare.com/secure-agentic-commerce/), [visa/trusted-agent-protocol](https://github.com/visa/trusted-agent-protocol) |
| Cloudflare's Monetization Gateway charges agents per request over x402. | 2026-07-01 | [blog](https://blog.cloudflare.com/monetization-gateway/) |
| WebMCP, Chrome's proposed page-declared tools for agents, is behind a flag or origin trial. Cloudflare injects it at the edge, and Commerce.com enabled it on nearly 100,000 storefronts. | 2026-10-21 | [blog](https://blog.cloudflare.com/webmcp-commerce/) |
| Cloudflare's research deployment verifies Web Bot Auth signatures made with the published RFC 9421 test key. Cloudflare's reference *browser extension* signs every outgoing request. In Chrome it needs `webRequestBlocking`, which Manifest V3 allows only under an enterprise policy. | pushed 2026-10-27 | [cloudflare/web-bot-auth](https://github.com/cloudflare/web-bot-auth) |
| Cloudflare documented Perplexity using undeclared crawlers to evade no-crawl directives. | 2025-08-04 | [Cloudflare blog](https://blog.cloudflare.com/perplexity-is-using-stealth-undeclared-crawlers-to-evade-website-no-crawl-directives/), via [Wikipedia](https://en.wikipedia.org/wiki/Perplexity_AI) |
| Amazon's suit against Perplexity over the Comet agent was reported filed in November 2025. **Its current status was not verified.** | — | — |

### Driving the user's real browser

| Fact | Date | Source |
| --- | --- | --- |
| From Chrome 136, `--remote-debugging-port` and `--remote-debugging-pipe` are ignored on the default user-data directory. This is an infostealer defence. | 2025-03-17 | [Chrome blog](https://developer.chrome.com/blog/remote-debugging-port) |
| From Chrome 144, a user can allow debugging connections to their running browser at `chrome://inspect/#remote-debugging`, with a consent dialog per connection. Chrome DevTools MCP's `--autoConnect` uses this and reaches every open window of the default profile. Its documentation notes that some accounts refuse sign-in under WebDriver control. | v1.12.0, 2026-10-22 | [chrome-devtools-mcp advanced usage](https://github.com/ChromeDevTools/chrome-devtools-mcp/blob/main/docs/advanced-usage.md) |
| Playwright MCP's `--extension` mode attaches to a running Chrome or Edge, not Firefox. | pushed 2026-10-22 | [microsoft/playwright-mcp](https://github.com/microsoft/playwright-mcp) |
| Claude in Chrome is an extension in the user's own Chrome. It is in beta for paid plans and lets organisations set site allow and block lists. | 2025-12-18 update | [Anthropic](https://www.anthropic.com/news/claude-for-chrome) |
| Nanobrowser and Browser MCP are open-source agents built on the user's own logged-in Chrome. | pushed 2026-10 | GitHub |
| In Firefox, `navigator.webdriver` is true whenever Marionette is enabled. | MDN main | [MDN](https://developer.mozilla.org/en-US/docs/Web/API/Navigator/webdriver) |
| Firefox has no extension API like `chrome.debugger` that can produce trusted input. **Not re-verified for Firefox 159.** | — | — |
| How Atlas, Comet, Gemini in Chrome, and Edge Copilot drive pages, and how pages detect them. **Not verified.** | — | — |

### Engines, detection and egress *(helper)*

| Fact | Date | Source |
| --- | --- | --- |
| Camoufox is active again: `v158.0-beta.40` on Firefox 158, while Firefox 159 is current. The release notes include hiding Juggler from pages. Its maintainers rule TLS/JA3 spoofing out of scope, and say proxy reputation explains most of the detection reports they receive. | 2026-10-19 | [daijro/camoufox](https://github.com/daijro/camoufox/releases), issue #686 |
| fingerprint-chromium's latest build is 150.0.7871.186, while Chrome Stable is 157. **There is no macOS build since 148 (2026-06-21)**, and source is published one release late. Open issues report flags that have no effect and canvas-noise inconsistencies (unverified reporter claims). | 2026-10-02 | [releases](https://github.com/adryfish/fingerprint-chromium/releases), re-checked here |
| The classic `Runtime.enable` console-getter signal stopped working with V8 changes in Chrome 137. Other CDP signals remain, among them `Error.prepareStackTrace`, injected scripts and exposed bindings. | 2025-08-28 | [Castle](https://blog.castle.io/why-a-classic-cdp-bot-detection-signal-suddenly-stopped-working-and-nobody-noticed/), [rebrowser-bot-detector](https://github.com/rebrowser/rebrowser-bot-detector) |
| Castle names Camoufox and Nodriver as a growing share of automated traffic and lists Camoufox among typical attacker stacks. It identifies consumer agentic browsers by fingerprint plus autonomous system. | 2025-11-06, 2026-09-03, 2026-10-27 | Castle blog *(helper)* |
| **FP-Agent:** browser fingerprints separated seven AI browsing agents from humans poorly; typing, scrolling and mouse behaviour separated them well. | 2026-05-02 | [arXiv 2605.01247](https://arxiv.org/abs/2605.01247) |
| **Multi-layer fingerprinting** across network, HTTP and browser layers told apart six LLM web agents, and "stealth and anti-detection mechanisms often increase detectability". | 2026-06-29 | [arXiv 2606.30119](https://arxiv.org/abs/2606.30119) |
| Related agent-attribution and passive-detection work: [arXiv 2606.20910](https://arxiv.org/abs/2606.20910) (2026-06-18) and [arXiv 2610.35288](https://arxiv.org/abs/2610.35288) (2026-10-26). | 2026 | arXiv |
| Across 10,000 sites, headless Chromium was soft-blocked 15% of the time, against 7% for the other configurations, and most of the difference came from header-level signals. | 2026-06-12 | [arXiv 2606.14525](https://arxiv.org/abs/2606.14525) |
| Google disrupted the IPIDEA residential-proxy network and tied it to the BadBox 2.0 and other botnets. | 2026-01-28 | [Google Cloud](https://cloud.google.com/blog/topics/threat-intelligence/disrupting-largest-residential-proxy-network) |
| 84.7% of exits sampled from one "private" proxy pool were already attributed to other proxy operators. | 2026-09-17 | Castle *(helper)* |
| Cloudflare says `cf_clearance` is bound to the device it was issued to and cannot be reused across machines, and that clearance can be revoked mid-session. | — | [clearance](https://developers.cloudflare.com/cloudflare-challenges/concepts/clearance/) |
| Private Access Tokens reduce Cloudflare challenge steps for devices that can obtain them, in practice Apple platforms. Firefox cannot. | updated 2026-06-23 | [PAT](https://developers.cloudflare.com/cloudflare-challenges/reference/private-access-tokens/) |
| Firefox desktop share: 6.1% worldwide and 12.7% in France. | September 2026 | StatCounter *(helper)* |

### What live-web has already measured

- From the user's French residential egress, the engine did not decide DataDome outcomes. After a pause of about 35 minutes, DataDome admitted the first request and challenged or blocked most that followed within minutes, whatever the engine. The user's own browser reaches the same site from the same egress ([engine matrix](../engine-matrix-2026-10.md#readings-1)).
- Profile state mattered on Google. Profiles that had declined consent passed every round ([engine matrix](../engine-matrix-2026-10.md#readings-1)).
- A Camoufox launch regenerates the font list and speech voices, and the canvas hash changes despite a pinned seed ([headless detectability](../headless-detection-2026-10.md#findings-independent-of-mode)). To a site, the agent's "one consistent device" is not yet one device.

## 2. Reading of the field

1. **Declaring is not free, and as of today it is often worse.** Cloudflare's new default blocks declared *and* recognised-but-unverified Agent traffic on ad-bearing pages for every domain created since 2026-09-15. DataDome's Trust Score includes global reputation, which a small open-source agent with few users starts without. Declaring buys reach mainly where a site has explicitly welcomed agents, or through payment networks the agent is registered with.
2. **Identity is per operator, while live-web is per user.** Cloudflare's Verified bots, Visa's protocol, Mastercard's Agent Pay and DataDome's catalogue all vet an *operator*. live-web has no operator: each install acts for one person.
   - If the project registered as an Intermediary and shipped keys to every install, one bad user would sink every user's reach.
   - If each user registered as a Direct operator, each would need a domain, a key directory and a vendor submission.
   - Anonymous Bot Authentication is the first design that fits per-user agents ("vetted, but unlinkable"), and it is a 2026 individual draft.
3. **Detection has moved from fingerprints to behaviour over time.** Precursor, FP-Agent and the multi-layer paper agree on this, and stealth tooling itself becomes the tell. Parity of reach therefore rests on:
   - looking like *this user's* device;
   - arriving the way this user arrives;
   - pacing like a person;
   - spending the IP's reputation sparingly.

   A cleverer engine is not on that list.
4. **The parity target is the user's own browser, not "a common browser".** For this user it is everyday Firefox on this Mac and this egress.
   - A Chromium engine would be a second device family on the user's accounts. The only open Chromium with macOS builds is now eight milestones behind Chrome Stable on Mac.
   - Moving to Chromium would make sense for a user whose everyday browser is Chrome.
5. **Driving the real browser buys fingerprint, cookies and history, and costs the opinions.**
   - It means headed windows that compete with the user's screen. Chrome ≥ 144 grants every window of the profile.
   - In Chrome, prompt injection can reach every signed-in session. In Firefox there is no trusted-input path short of Marionette, which sets `navigator.webdriver`.
   - It does not remove the behavioural signal, which is now where detection lives.

## 3. Ideas, wild to sober

Fit is judged against the agreed vision and its opinions: headless, local-first, no page JS for agents, no captcha-solving services, and secrets never reaching the model.

| # | Idea | What it would take | Risks | Fit |
| --- | --- | --- | --- | --- |
| 1 | **The agent lives on the user's phone.** A mobile browser on the user's phone and carrier is the device the sites see. | An Android agent runtime (iOS forbids it), a remote control channel, and phone battery and data. | Phone-sized pages and layouts. The phone is the user's most sensitive device. A carrier NAT changes how sites score the IP. Apple's Private Access Tokens apply only to Safari and iOS, which cannot be automated. | Poor. It is not headless or local-first on the user's machine, and it doubles the platform work. |
| 2 | **Drive the user's everyday browser** through an extension or Chrome 144's consented debugging attach. | A Chrome extension or a CDP client. For Firefox, Marionette, which sets `navigator.webdriver`. | It takes over the user's screen and windows. Prompt injection reaches every live session. Agent behaviour taints the user's own reputation. It is Chrome-only in practice. | Poor for the core. It breaks headless and session isolation. Worth keeping only as a handoff destination. |
| 3 | **A per-user behaviour model.** Calibrate the timing of input dynamics to this user's own input during handoffs: timing distributions only, never content, stored locally. | Timing statistics captured from forwarded handoff input. A pacing layer that samples from them. | It is behavioural biometrics of the user, which is sensitive even if local. Over-fitting could make the agent *more* linkable. The decisions say live-web need not imitate people. | Speculative. Build it only if measurements show behaviour-triggered challenges. |
| 4 | **Reputation warming.** Ordinary browsing, without tasks, to age the profile and earn trust cookies. | A background browsing schedule. | It costs the IP's reputation, CPU and bandwidth. No vendor or paper shows that it works (*helper*). It looks like a bot farm. | Poor. It goes against "efficient", and the evidence is missing. |
| 5 | **A paying declared agent** through x402 or pay-per-use, where a site charges agents. | A wallet with keys in the broker and a user-set budget approved once. | Spending money. Wallet secrets. Few sites charge yet. | Plausible later. It fits "approvals set once" if the budget is the approval. |
| 6 | **Payment-network agent credentials and site partnerships** (Visa's protocol, Mastercard's Agent Pay, Skyfire, direct agreements). | Registration as an operator with each network or site. | Operator-level vetting does not fit a local per-user tool. Partnerships do not scale for an open-source project. | Out of reach for now. |
| 7 | **Residential proxies.** | A paid pool. | Pools overlap and are already attributed. They are linked to botnets (the IPIDEA disruption). The account is seen from a stranger's IP. It evades the site. | Reject. It violates "without risking them" and the user's own-egress principle. |
| 8 | **A second egress the user owns**: their mobile connection, hotspot or a second line, chosen *per site in advance* and never as a fallback after a block. | Per-site egress routing in the broker. The user's consent. | Using it after a block is evasion. Carrier NAT changes scoring. Mobile data cost. | Narrow. Use it only for sites the user already uses from that connection. |
| 9 | **Anonymous Bot Authentication**: live-web installs prove "a vetted live-web agent" without being linkable or individually blockable. | An Anchor that vets installs, which raises the question of who runs it. A credential library. Vendor support. | Draft-stage, with no deployment. The Anchor becomes a trust and abuse bottleneck. | Very good in principle. It is how "declared agent" and "as nobody" can coexist. Track it, do not build it yet. |
| 10 | **An opt-in declared lane per site**: a Firefox add-on signs requests with Web Bot Auth under a `Signature-Agent` URL the user owns, only on sites where the user turns it on. | An add-on using `webRequest` blocking, which Firefox still allows without policy. Keys held by the broker, never the model. A small key directory on the user's own domain or a hosted directory. Optionally a vendor submission. | Unregistered signatures may add nothing, or flag the visit. Cloudflare's Agent default blocks registered agents on ad pages. Self-hosting and a submission are outward-facing. | Good as an *option*. It needs no page JS or engine change and keeps secrets off the model. It is where "declared where the web admits it" becomes concrete. |
| 11 | **Switch to fingerprint-chromium with a live-web CDP driver**, the switch path already in [decisions](../../decisions.md#choosing-the-means). | Driver work, a build pipeline, and probably own macOS builds. | The build lags Chrome Stable, has no macOS build since 148, and has noise-layer issues. It is a second device family for a Firefox user. CDP signals remain beyond `Runtime.enable`. | Hold. Trigger it only for a measured engine requirement or a Chrome-using user, not to gain reach. |
| 12 | **The engine follows the user's browser family**: Camoufox for a Firefox user, Chromium for a Chrome user. | Two engines behind one driver interface, eventually. | Double maintenance. | Good for "a product for other people". It refines idea 11 rather than replacing it. |
| 13 | **Mirror the user's own device**: live-web presents host-true values for this Mac and the same Firefox major as the user's everyday browser, not a generated identity, and keeps them fixed across launches. | Camoufox launch configuration, not patches: real screen and DPR, real font set, fixed voices and canvas seed, and a version within one major of the user's Firefox. A loopback fixture compares fields against the user's Firefox. | The agent becomes linkable to the user's real device, which it already is through the account and IP. Private tabs share the device, which the [decisions](../../decisions.md#sessions) already accept. Any field the mirror cannot reach becomes a mismatch. | Very good. It makes the agent "the user's second window" and fixes the per-launch drift already measured. |
| 14 | **Arrive like the user**: keep trust cookies across sessions, prefer entering through the site or through the search result the user would follow over cold deep links, and keep one long-lived profile per user. | Pacing and navigation policy in deterministic code, measured per site. | An extra page load or two per cold entry costs efficiency. | Good. It is the open question the [engine matrix](../engine-matrix-2026-10.md#open-question) left on navigation path and history. |
| 15 | **Never evade a "no".** After a block or an explicit agent ban, cool down and tell the agent; never rotate identity, egress or engine to get around it. | Mostly done already through cooldowns. It adds respect for explicit agent policies where they can be seen. | It gives up some reach on sites that ban agents. | Essential. Perplexity's de-listing and the Amazon suit are the price of the alternative. It keeps "sites treat it no worse than the user" from becoming "sites cannot refuse it". |

## 4. Most promising paths

### Path A: "The user's second window" (ideas 13, 14 and 15)

Stay undisclosed by default, and close the gap to the user's own browser by being that browser as closely as a headless engine can:

- the same device;
- the same egress;
- the same way in;
- the user's pace.

Reasons:

- It targets every variable the measurements left open: device consistency, profile history and navigation path. It does not target the one already ruled out, the engine.
- It needs no engine patch. It is launch configuration and deterministic policy, so it stays inside today's Camoufox decision.
- It matches the vision's "acts as the user": sites see the user's device on the user's account, as a second window would look.
- It removes a measured defect: fonts, voices and canvas change on every launch.

It does not solve DataDome's rate-after-pause behaviour on this egress. That stays a pacing problem, and #102's decision rules already cover it.

### Path B: an opt-in declared lane, per site (idea 10, then 9)

Build the means to declare, keep it off by default, and switch it on per site where declaring is welcomed or measurably helps:

- sites that expose WebMCP;
- sites that publish an agent-welcome policy;
- sites where undisclosed access fails and the user has an account.

Reasons:

- The web is moving to per-agent trust (Cloudflare BotBase, DataDome's Trust Score, payment networks). A tool that can never declare will one day be shut out of the welcomed lane.
- A Firefox add-on can sign requests with no page JS and no engine change, and the key never needs to reach the model.
- Anonymous Bot Authentication is the long-term shape for a per-user tool, and an add-on that signs today is the piece it would build on.

Path B stays secondary because of today's prices:

- Cloudflare's Agent defaults block declared agents on ad pages.
- An unknown signer has no reputation.
- Registration is operator-level.

## 5. Experiments that would settle them cheaply

All after 2026-10-31 04:39 UTC, after #102's tasks 1 and 2, and at least 35 minutes after #102's last DataDome load. Visits to one target at least 150 s apart and to one vendor at least 160 s apart. The user's broker and profile are not used unless stated.

| # | Settles | Steps | Cost |
| --- | --- | --- | --- |
| E1 | How far live-web's device is from the user's Firefox | The user opens the loopback fingerprint fixture from the [headless study](../headless-detection-2026-10.md#method) in their everyday Firefox. live-web then loads it twice, across a broker restart. List the fields that differ. | No protected site. 30 minutes. |
| E2 | Whether mirroring is reachable without patches | Repeat E1 with a temporary profile launched with host-true screen, font, voice and canvas configuration and a Firefox major matching the user's. Count the fields still different. | No protected site. 1 hour. |
| E3 | Whether history or the way in matters (the [engine matrix](../engine-matrix-2026-10.md#open-question) open question) | On one Camoufox launch and profile, at La Centrale once it is no longer IP-blocked, and on Leboncoin: one deep link, one entry from the home page through the site's own navigation, one entry after 20 minutes of ordinary browsing elsewhere. Three rounds, at least 45 minutes apart. | 9 protected loads per site. |
| E4 | What declaring costs | The disclosure dogfood below. | 12 protected loads, 2 Google warm-ups, 2 controls. |
| E5 | Whether a mirrored device closes the gap | Re-run #102 task 1 with E2's configuration as a third arm next to the user's Firefox and the deployed broker. | 5 loads per arm. |

### Disclosure dogfood (E4)

Run on or after **2026-10-31 04:39 UTC**, once #102's tasks 1–2 are complete and at least 35 minutes after its last DataDome load. Do not run any other web work from this egress during the run.

Preparation:

1. Build a throwaway harness under `.work/disclosure/`. It launches the pinned Camoufox through live-web's transport with **two fresh temporary profiles** made at the same time with the same identity configuration and the same add-ons. It records, per load:
   - final URL host;
   - HTTP status;
   - live-web's challenge classification (`ok`, `challenge`, `blocked`, `inconclusive`) and vendor;
   - whether a `Signature` header was sent.

   It stores no page text, cookies or screenshots. It deletes the profiles afterwards.
2. In the **declared** profile, install a temporary unsigned Firefox add-on that, on top-level document requests only:
   - signs `@authority`, `@method`, `@path` and `signature-agent` with Ed25519 under Web Bot Auth (`tag="web-bot-auth"`, `created`, `expires` = created + 60 s, `keyid` = JWK thumbprint);
   - sends a `Signature-Agent` header naming a key directory;
   - appends ` live-web (+https://github.com/grisetio/live-web)` to the User-Agent.
3. Key directory. If the user has agreed to host a key directory on a domain they own, use a fresh key and that directory, and do not submit it to any vendor. Otherwise, run step 4 only, then run steps 5–8 with the User-Agent token alone and record that the declared arm was "UA-declared, unsigned".
4. Self-check with the published RFC 9421 test key against Cloudflare's research verifier at `https://http-message-signatures-example.research.cloudflare.com/`, and confirm that it reports a valid signature. Never send the test key to any other host.
5. Warm both profiles identically: load `https://developer.mozilla.org/en-US/` and then `https://www.google.com/`, declining consent through the page.

Runs:

- One visit per arm per site.
- Arm order alternates by site: undisclosed first on sites 1, 3 and 5, declared first on sites 2, 4 and 6.
- Wait 5 s after load, then classify.
- After any `blocked`, stop that vendor for the rest of the run.

| # | Site and URL | Vendor | Why |
| --- | --- | --- | --- |
| 0 | `https://developer.mozilla.org/en-US/docs/Web/HTTP` | none | Control: declaring must change nothing. |
| 1 | `https://stackoverflow.com/questions/tagged/python` (corpus T11) | Cloudflare | Cloudflare's agent policies and Web Bot Auth verification. A non-commerce site. |
| 2 | `https://www.vinted.fr/catalog?search_text=velo` (corpus T8) | Cloudflare | A commerce site with ads, where the new Agent default may apply. |
| 3 | `https://www.leboncoin.fr/recherche?text=velo` (corpus T2) | DataDome | DataDome ranks Web Bot Auth as high-strength identification. Admitted once undisclosed on 2026-10-29. |
| 4 | `https://www.airfrance.fr/` | Akamai | Akamai's treatment of declared agents is undocumented here. |
| 5 | `https://www.walmart.com/` | HUMAN | HUMAN's treatment of declared agents is undocumented here. |
| 6 | `https://fr.indeed.com/emplois?q=developpeur&l=Paris` (corpus T10) | Cloudflare | Engine-matrix baseline (every persistent profile passed). Tells apart a cost of the declared arm from a cost of a fresh profile. |

Report each site × arm as admitted, challenged or blocked. Decision rules:

- **Declared at least as good on every site:** declaring is cheap on this egress. Build Path B's add-on and offer it per site.
- **Declared worse on any vendor:** keep undisclosed as the default. Declare only on sites that invite agents. Record the vendor.
- **Declared better on a DataDome or Akamai site:** this is the strongest case for per-site declaration. Repeat once with a registered key before deciding.
- **MDN control differs:** the harness is at fault. Discard the run.

Write the outcome as a dated report under `docs/research/`.

## 6. Open questions for the user

1. **Parity target.** Is the reference your everyday Firefox on this Mac and egress, as #102 assumes? For other users, should the engine follow each user's own browser family (idea 12)?
2. **Real device.** May live-web present your Mac's real screen, fonts and Firefox version instead of a generated identity? That makes the agent's visits, private tabs included, linkable to your device, as a second window would be.
3. **Explicit "no agents".** When a site has blocked agents (Cloudflare's Agent default, terms of service, a future robots or AI-preference signal), should live-web still go undisclosed on your behalf, or stop and hand over? This report recommends never evading a block aimed at it (idea 15), and seeks your view on sites that ban agents in general.
4. **Owning an identity.** Would you host a Web Bot Auth key directory on a domain you own? Should the project ever act as an Intermediary operator that is accountable for every install? Or should it wait for Anonymous Bot Authentication?
5. **Second egress.** Is your mobile connection acceptable as a per-site, pre-chosen egress (idea 8), never as a fallback after a block?
6. **Paying.** Should live-web ever pay sites per request (x402) within a budget you set once?

## Could not verify

- The current status of Amazon v. Perplexity.
- How OpenAI Atlas, Perplexity Comet, Gemini in Chrome and Edge Copilot drive pages, and whether pages can detect them.
- Whether any Firefox extension API can produce trusted input in Firefox 159.
- How Akamai and HUMAN treat declared or signed agents. Their sites were not fetched.
- Whether profile age or history raises vendor scores. No primary source was found.
- Whether unregistered Web Bot Auth signatures change any vendor's decision.
- Whether Firefox's WebCrypto supports Ed25519 in the pinned Camoufox build. The E4 add-on depends on it.

## Limits

- Desk research on one day. Standards and vendor programmes changed monthly through 2026.
- No measurement was taken for this report. Every reach claim about live-web comes from the earlier reports cited.
- Detection outcomes describe those targets at those times only.
