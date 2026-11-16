# State of the field: bot detection, captchas and declared agents

Date: 2026-10-29. Evidence and recommendations, not requirements.

Part of the October 2026 vision research. This is a discovery sweep that checks [#222](https://github.com/grisetio/live-web/pull/222) (`reach-and-identity.md`), [#227](https://github.com/grisetio/live-web/pull/227) (`challenges-and-puzzles.md`), [#221](https://github.com/grisetio/live-web/pull/221) (`product.md`, law section) and [#228](https://github.com/grisetio/live-web/pull/228) (`synthesis.md`, decisions 5 and 9) against what has shipped since June 2026.

## Method

- **Tools.** Sources were found with `live-web search --private`, the HN Algolia, GitHub, arXiv and IETF Datatracker APIs, and `live-web fetch --private`. All were read on 2026-10-29.
- **Search was cut short.** After 14 searches, DuckDuckGo and Bing both returned a DataDome puzzle at 19:44 UTC. Searching stopped for the rest of the task. Discovery after that came from the APIs and from direct fetches of non-vendor pages.
- **Off-limits pages.** No page on DataDome, Akamai, HUMAN or Kasada was fetched, and no #102 target was visited. Claims about those four vendors come from third parties and are marked as such. The pages to read after the window are listed under "Vendor pages to read after 2026-10-31 17:45 UTC".
- **Confidence marks.**
  - **P**: read in a primary source today.
  - **S**: secondary only (press, a law-firm summary, a competitor's blog, or an unofficial extraction).
  - **U**: still unverified.

## 1. What changed since June 2026, newest first

| Date | Change | Source | Conf. |
| --- | --- | --- | --- |
| 2026-10-29 | `draft-ietf-webbotauth-httpsig-protocol-01` published. The working group adopted the draft as -00 on 2026-09-01. It is a WG Document with no last call. | [Datatracker](https://datatracker.ietf.org/doc/draft-ietf-webbotauth-httpsig-protocol/) | P |
| 2026-10-27 | `draft-meunier-webbotauth-registry-04` (Signature Agent card and registry). | Datatracker | P |
| 2026-10-26 | Proof-of-Agentness (arXiv 2610.35288) proposes that sites ask clients to prove they *are* agents. | [arXiv](https://arxiv.org/abs/2610.35288) | P |
| 2026-10-22 | New individual drafts: `draft-kelley-webbotauth-sail-00` (Source Address Identity List), and new revisions of `-illyes-webbotauth-jafar-01` and `-cbcp-01`. | Datatracker API | P |
| 2026-10-22 | An unofficial hourly extraction of Meta Muse's embedded prompts shows a dedicated `browser_bot_challenge` role, plus playbooks for 20 challenge families, audio among them. Its instructions say "No challenge needs permission … never hand a challenge to the user to solve". It treats block pages and network blocks as things to get past. It also says a page stating that the site's terms do not allow AI agents "is a refusal, not a check". | [sneakers-the-rat/muse-skills](https://github.com/sneakers-the-rat/muse-skills/tree/main/topics/bot_challenge), files `bot_checks.md` and `challenges.md` | S (unofficial extraction; authenticity not verified) |
| 2026-10-20 | Proof of Human benchmark: five adversaries, about 100 sessions per detector. Detection rates: Proof of Human 99%, reCAPTCHA v3 69.4%, hCaptcha 44.3%, Turnstile 42.1%, Cloudflare Bot Management (Pro tier) 9.1%. Turnstile caught both scripted Chromium arms but **none** of Browser Use, Comet or Grok. reCAPTCHA v3 caught most cloud agents but not the stealth Chromium on a residential IP. The study measured no false-positive rates. | [research.poh.org](https://research.poh.org/bot-benchmarking-2026/) | P (vendor-run benchmark) |
| 2026-10-16 | Cloudflare continuously grades Verified bots on honouring robots.txt and backing off after a 429. Scores become a "trust band" with a customer-set threshold, and are to be published on Radar. | [blog](https://blog.cloudflare.com/verified-bots-accountability/) | P |
| 2026-10-13 | Fastly (traffic of 2026-09-23): 6.3 M requests in one day claimed an AI-bot identity, failed verification and probed for `.env` files. Fastly recommends blocking any request that names a known AI bot without verifying. | [Fastly blog](https://www.fastly.com/blog/ai-bot-cosplay) | P |
| 2026-10-07 | Open-source client-side agent detectors are now available. [Botscent](https://github.com/nalinbhardwaj/botscent) names Muse, Instinct, Claude for Chrome, Codex and others. Its signals include `navigator.webdriver` and "a trusted pointerdown arrived while the document was hidden". [Double Agent](https://github.com/doubleagent-so/agent-detector) (MIT) re-scores pointer, key and scroll input every 2 s. | GitHub READMEs | P |
| 2026-10-02 | hCaptcha's Web Bot Auth support and WebMCP `requires_human` tool (#227 already has these). | [hCaptcha blog index](https://www.hcaptcha.com/blog) | P |
| 2026-09-30 | Cloudflare's Monetization Gateway opens as a **closed beta for US sellers and buyers**, using HTTP 402 with x402 settled through Coinbase. Pay Per Use enters beta for identified AI companies. | [Monetization Gateway beta](https://blog.cloudflare.com/monetization-gateway-beta/), [Pay Per Use](https://blog.cloudflare.com/pay-per-use/) | P |
| 2026-09-25 | Turnstile handles about 3 B verifications on a typical weekday. | [Turnstile Spin](https://blog.cloudflare.com/turnstile-spin/) | P |
| 2026-09-23 | Motion Vision CAPTCHA (ACM MM 2026): humans 99.6%, best GUI agent 16.8%, near chance. Captchas that are visible only over time defeat today's screenshot agents. | [arXiv 2609.27461](https://arxiv.org/abs/2609.27461) | P |
| 2026-09-21 | **Amazon blocks Meta's Muse.** Users see a notice that access by an "unauthorized AI agent" violates Amazon's Conditions of Use. Amazon says Muse "fails to identify itself" and that agents "should operate openly and respect service provider decisions". Muse told The Register it "didn't push past it". | [The Register](https://www.theregister.com/ai-and-ml/2026/09/21/amazon-shows-metas-muse-ai-shopping-agent-the-door/5297777) | S |
| 2026-09-18 | Arkose tested five agents at four layers: user agent, mouse, DOM and network origin. Its findings:<br>- **Muse:** draws curved paths with overshoot, but every hop has "the same number of steps, spaced with machine-grade regularity".<br>- **Manus:** teleports the pointer.<br>- **Instinct:** dispatches no mouse events at all, yet shows human click dwell times.<br>- **Claude for Chrome:** injects visible DOM elements (glow, phantom cursor, stop control) that pages can see.<br>- **Comet and Claude for Chrome:** mix human and agent input in one session, the hardest case for biometrics.<br>- No agent signs with Web Bot Auth. | [Arkose](https://www.arkoselabs.com/blog/every-agent-hides-somewhere-none-hide-everywhere) | S (competitor's own test) |
| 2026-09-16 | Robot Visions: local CLIP and OWLv2 models solve 92.6% of reCAPTCHA sessions (#227 already has this). | arXiv 2609.18518 | P |
| 2026-09-15 | Cloudflare changes the meaning of "Block AI bots". Its new settings are Allow, Disallow AI Training, Block on pages with ads, and Block. Changes that took effect:<br>- **Existing domains that had the legacy "Block AI" setting were migrated to Agent = "Block on pages with ads".**<br>- New domains are offered one of two presets at onboarding. Ad-monetised sites get Agent = Block on pages with ads; other sites get no blocks.<br>- Apple, Google and Microsoft are named "Accountable" mixed-use crawlers.<br>- Cloudflare offers no Disallow setting for Agents because there is no established directive yet. It will revisit this as aipref matures. | [blog](https://blog.cloudflare.com/accountable-mixed-use-ai-crawlers/), [Bot Preference Sync](https://blog.cloudflare.com/bot-preference-sync/) | P |
| 2026-09-15 | F5 Distributed Cloud Bot Defense adds an "agent-aware policy framework" (humans, trusted agents, malicious bots). Device intelligence follows: persistent device IDs across sessions and accounts, in limited availability from Q4 2026. | [F5](https://www.f5.com/company/news/press-releases/bot-defense-device-intelligence-agentic-ai-detection) | P |
| 2026-09-15 | Arkose reports that ChatGPT Atlas shut down on 2026-08-09. It describes Comet as Chrome with an internal extension, and Claude for Chrome and Manus as extensions driving Chrome through CDP. It says vision-loop timing and extension DOM marks remain detectable. | [Arkose](https://www.arkoselabs.com/blog/standalone-agentic-browser-didnt-win), [9to5Mac 2026-07-09](https://9to5mac.com/2026/07/09/openai-is-discontinuing-chatgpt-atlas-its-standalone-desktop-browser/) quoting OpenAI's James Sun | S |
| 2026-09-10 | **The Ninth Circuit denies rehearing en banc in Amazon v. Perplexity.** No judge asked for a vote. | [Order, Dkt. 71](https://www.courthousenews.com/wp-content/uploads/2026/09/amazon-perplexity-no-rehearing.pdf) | P |
| 2026-09-10 | Arkose's "Population Two": good agents that act for real customers and never identify themselves. Arkose says Muse discloses selectively, where disclosure opens doors. It says "Arkose Labs, Akamai, Cloudflare and AWS WAF already verify [Web Bot Auth] signatures in production." It argues for classifying intent per session and per endpoint, not per agent. | [Arkose](https://www.arkoselabs.com/blog/population-two-arrives) | S (the Akamai claim is a competitor's statement) |
| 2026-09-08 | Meta ships Muse to US adults: app, web and WhatsApp, with a free tier. It runs in a cloud VM browser, presents a Chromium/Linux user agent and does not declare itself an agent. Fortune puts it at 10 M users by 2026-10-22. | Arkose above; [HN 2026-10-23](https://fortune.com/2026/10/22/mark-zuckerberg-meta-muse-stripe-credit-limit-shopping/) | S |
| 2026-09-02 | A self-improving captcha solver reaches 85.4% over 16 classes, working only from screenshots and OS input events with no DOM access. | [arXiv 2609.02393](https://arxiv.org/abs/2609.02393) | P |
| 2026-09-01 | The Web Bot Auth protocol becomes a working-group draft (see 2026-10-29). | Datatracker | P |
| 2026-08-21 | Cloudflare Bot Preference Sync, on all plans and on by default for new customers. It writes the dashboard's Search, Agent and Training choices into robots.txt as `User-agent` groups for the Verified bots in each category. So a "Block Agent" setting now also appears as a robots.txt Disallow that names each verified agent. | [blog](https://blog.cloudflare.com/bot-preference-sync/) | P |
| 2026-08-19 | aipref: `draft-ietf-aipref-attach-05`. Then `draft-ietf-aipref-vocab-08` on 2026-09-14. Both are WG Documents with no last call. | Datatracker API | P |
| 2026-08-07 | Cloudflare reports 206 M Precursor evaluations across 73,438 zones in 24 h. It sees sessions that "shift from human to agentic and back". It publishes [Precursor Trace](https://precursor-trace.cloudflare.app/), a public demo that scores cursor movement. Due "towards the end of the year": randomised block, challenge or allow; AI Labyrinth Maze, Summary and Poison modes; queueing for good agents; a self-updating "Adaptive Intelligence" ML engine. | [blog](https://blog.cloudflare.com/good-and-bad-agentic-behaviors/) | P |
| 2026-08-04 | **Amazon v. Perplexity, Ninth Circuit, No. 26-1444.** The court vacated the injunction against Comet. The user, not Perplexity, "accesses" Amazon under the CFAA and CDAFA. The case is remanded and active in N.D. Cal. | [opinion](https://cdn.ca9.uscourts.gov/datastore/opinions/2026/08/04/26-1444.pdf), [Justia summary](https://law.justia.com/cases/federal/appellate-courts/ca9/26-1444/26-1444-2026-08-04.html) | P |
| 2026-07-31 | **Reddit v. SerpApi, Oxylabs, AWMProxy and Perplexity (S.D.N.Y., Engelmayer J.).** Most of the motion to dismiss was denied:<br>- Google's SearchGuard, "JavaScript challenges and CAPTCHAs" that block automated access, plausibly is a "technological measure that effectively controls access" under DMCA §1201(a), although humans can read the same content.<br>- The alleged circumvention: proxies, fake user-agent strings and tools that "mimic human behavior".<br>- Perplexity plausibly is a *direct* circumventor because it set the parameters and ran the queries.<br>- The §1201(b) claim was dismissed.<br>This is a pleading-stage ruling. | [Loeb & Loeb summary](https://www.loeb.com/en/insights/publications/2026/08/reddit-v-serpapi-llc), [Ars Technica](https://arstechnica.com/tech-policy/2026/07/reddit-keeps-weird-dmca-lawsuit-against-web-scraper-alive-despite-googles-loss/) | S (the opinion PDF is a scan and its text did not extract) |
| 2026-07-29 | Google Cloud Fraud Defense (reCAPTCHA): an Agent overview dashboard. It sorts "verified agents" (Web Bot Auth, or user agent plus IP) from "suspected agents": sessions that "self-declare as agents, such as through HTTP headers, or exhibit agentic behavior" without verification. | [release notes](https://docs.cloud.google.com/recaptcha/docs/release-notes), [Monitor agent traffic](https://docs.cloud.google.com/recaptcha/docs/monitor-agents) | P |
| 2026-07-25 | GPU render timing: headless automation on the *same* real GPU differs from interactive browsing by 75–106% on frame jitter and timer quantisation. Software rendering is about 5× slower. These are pilot findings on one GPU. | [arXiv 2607.23389](https://arxiv.org/abs/2607.23389) | P |
| 2026-07-24 | Fraud Defense Policy Engine (preview): challenges triggered by score, IP, ASN, user agent or verified bot identity. **The QR-code challenge** moves verification to the user's phone: Android Play services 25.41.30 or later, or an iOS App Clip, with verification in the phone's trusted execution environment. | [challenge types](https://docs.cloud.google.com/recaptcha/docs/select-challenge-types) | P |
| 2026-07-20 | Google v. SerpApi (N.D. Cal.): Google's DMCA claims were dismissed for not alleging that rights holders authorised SearchGuard, with leave to amend. Google said it would amend. | [SerpApi](https://serpapi.com/blog/google-v-serpapi-the-court-granted-our-motion-to-dismiss/), Ars above | P (dismissal) / S (reasons) |
| 2026-07-19 | `draft-rescorla-anonymous-webbotauth-01` (#222 already has this). | Datatracker | P |
| 2026-07-13 | **Cloudflare Precursor.** An injected script scores pointer, keyboard, focus and visibility for the whole session. Modes are Off, Monitor and Armed; in Armed mode the results update `cf_clearance` and can trigger re-challenges. It supersedes JavaScript Detections. It is free until GA "later this year" and has not reached GA as of today (U). | [blog](https://blog.cloudflare.com/introducing-precursor/), [docs](https://developers.cloudflare.com/cloudflare-challenges/precursor/) | P |
| 2026-07-10 | 79 of the 684 bots in Cloudflare's verified registry publish a Web Bot Auth key directory, and 13 of those 79 fail verification. | [sitedex lint](https://sitedex.github.io/web-bot-auth-lint/) | S |
| 2026-07-09 | OpenAI announces that Atlas will be discontinued on 2026-08-09. Its agent moves to the ChatGPT desktop app, a cloud browser and a Chrome extension. | 9to5Mac above | S |
| 2026-07-01 | Cloudflare's taxonomy adds Search, Agent, Training, Transact and others, with Direct or Intermediary labels. BotBase launches. The old signed-agents docs URL now redirects to Verified bots. Cloudflare is experimenting with RFC 7239 `Forwarded` to identify the end user. | [blog](https://blog.cloudflare.com/content-independence-day-ai-options/), [Verified bots](https://developers.cloudflare.com/bots/concepts/bot/verified-bots/) | P |
| 2026-06-15 | AWS WAF AI traffic monetization. Bot Control classifies more than 650 AI bot and agent types into two tiers:<br>- **Verified:** Web Bot Auth Ed25519, or a documented IP range.<br>- **Unverified:** recognised by user agent, behaviour or IP.<br>Per tier, a site can Monetize (402 with x402 in USDC), Allow, Block, Count, CAPTCHA or Challenge. Monetize works on CloudFront only. | [AWS blog](https://aws.amazon.com/blogs/aws/aws-waf-adds-ai-traffic-monetization-capability-to-help-content-owners-charge-ai-bots-for-content-access/) | P |
| 2026-06-10 | Fastly and Skyfire: tokenised "Know Your Agent" identity and payment credentials checked at the edge. | [Fastly](https://www.fastly.com/press/press-releases/fastly-and-skyfire-partner-to-enable-trusted-agentic-commerce-with-verified-identity-at-the-edge) | P |
| 2026-06 | Google tested a camera-based hand-gesture reCAPTCHA. Its documentation page now returns 404. | HN items 2026-06-23 to 2026-07-02 (Tom's Hardware, Reclaim The Net) | S |
| undated | Vercel BotID's Deep Analysis is "powered by Kasada". Vercel Firewall can block "AI crawlers" and "AI assistants" separately. | [Vercel docs](https://vercel.com/docs/botid), [changelog](https://vercel.com/changelog/block-ai-crawlers-and-assistants-independently-with-managed-rules) | P |

Searched for but not found:

- any new Imperva/Thales agent programme since June;
- any ruling specific to captcha-solving services;
- any EU court or Commission position on agents acting for a user since June. EU discovery depended on the search engines that were blocked, so this is a gap, not a finding.

## 2. Corrections and settled claims

| Report | Claim | What is true now | Source |
| --- | --- | --- | --- |
| #222 | "From 2026-09-15, new Cloudflare domains block Training and Agent bots by default on pages that display ads." | **Narrower for new domains, wider overall.**<br>- New domains get Agent = Block on pages with ads only if the owner picks "I monetize from pages with ads". Other new domains start with no blocks.<br>- Every existing domain that had the legacy "Block AI" setting was migrated to Agent = Block on pages with ads. | [Bot Preference Sync](https://blog.cloudflare.com/bot-preference-sync/), [2026-09-15 post](https://blog.cloudflare.com/accountable-mixed-use-ai-crawlers/) |
| #221 | "Cloudflare's agent blocking is a preset, not a default." | Right for new domains. It misses the migration of legacy "Block AI" domains to an Agent block on ad pages. | same |
| #222 | Status of Amazon v. Perplexity "not verified". | The Ninth Circuit vacated the injunction (2026-08-04) and denied rehearing en banc (2026-09-10). The case is remanded to N.D. Cal. and active. | [order](https://www.courthousenews.com/wp-content/uploads/2026/09/amazon-perplexity-no-rehearing.pdf) |
| #222 | How Atlas, Comet, Gemini in Chrome and Edge Copilot drive pages: "not verified". | Partly settled (S):<br>- Atlas was discontinued on 2026-08-09.<br>- Comet is Chrome with an internal extension.<br>- Claude for Chrome and Manus drive Chrome through CDP from an extension.<br>- Claude for Chrome leaves DOM marks that Botscent and Double Agent detect.<br>Gemini in Chrome and Edge Copilot are still U. | Arkose 2026-09-15 and 2026-09-18, Botscent README |
| #222 | Akamai's and HUMAN's treatment of declared agents: not verified. | **Akamai:** a competitor says Akamai verifies Web Bot Auth in production (S). **HUMAN:** still U within this task. | [Arkose 2026-09-10](https://www.arkoselabs.com/blog/population-two-arrives) |
| #222 | Whether unregistered signatures or declarations change vendor decisions: not verified. | Partly settled:<br>- **Google:** an unverified self-declaration is counted as a "suspected agent".<br>- **AWS WAF:** an unverified agent gets its own tier, which sites can block, challenge or charge.<br>- **Fastly:** recommends *blocking* unverified AI-bot claims, and finds most of them are attackers. | Google, AWS and Fastly sources above |
| #222 | Cloudflare's Monetization Gateway "charges agents per request over x402" (2026-07-01). | 2026-07-01 was the announcement. It became a closed beta, US only, on 2026-09-30. | [blog](https://blog.cloudflare.com/monetization-gateway-beta/) |
| #222 | Cloudflare's Agent default "blocks declared *and* recognised-but-unverified Agent traffic". | Confirmed for the blocking options: "Each blocking option will block Verified bots classified with that behavior, plus additional unverified bots that fall under these classifications." Which options apply to which domains is in the first row. | [Block AI Bots docs](https://developers.cloudflare.com/bots/additional-configurations/block-ai-bots/) |
| #222 | Web Bot Auth is working-group draft -01. | Confirmed: adopted 2026-09-01, -01 on 2026-10-29, a WG Document with no last call. | Datatracker |
| #227 and #228 | Cloudflare's Precursor post "names 'mathematically ideal Bézier curves' and constant velocity as automation tells" (#227). The synthesis reads this as "the Bézier is a tell". | **The quote is verified.** "They move in linear interpolations or mathematically ideal Bézier curves. They click with a precision that humans could never replicate." Its demo of an automation library shows "perfectly straight lines, always returns to an origin, and reacts with the same velocity".<br>Cloudflare's emphasis is the *session*: "there is a rhythm to human movements that can only be seen by examining an entire session". It does not say one curve gives a session away.<br>Arkose's independent finding is closer to live-web's case: even curved paths with overshoot were flagged because every hop had the same step count and regular spacing. live-web's glide has 14–22 steps with uniform delays. | [Precursor post](https://blog.cloudflare.com/introducing-precursor/), [Arkose](https://www.arkoselabs.com/blog/every-agent-hides-somewhere-none-hide-everywhere) |
| #227 | How Google's QR challenge works: U. | Settled. The phone scans the QR code and verifies in its trusted environment, through Android Play services or an iOS App Clip. No agent can solve it, but a handoff works if the user can see the QR code and has the phone. | [challenge types](https://docs.cloud.google.com/recaptcha/docs/select-challenge-types) |
| #227 | Turnstile "about 3 billion times a day". | Confirmed: about 3 B verifications on a typical weekday (2026-09-25). Cloudflare's 7.6 B daily figure (2026-02-27) counts all challenges, not only Turnstile. | [Turnstile Spin](https://blog.cloudflare.com/turnstile-spin/), [redesign post](https://blog.cloudflare.com/the-most-seen-ui-on-the-internet-redesigning-turnstile-and-challenge-pages/) |
| #227 | DataDome and Akamai agent programmes: U. | DataDome: still U; its pages are off-limits. Akamai: see above (S). | — |
| #227 | Refusing solving services "is a principle, not a capability gap". | Still true, and there is now a legal dimension (section 3). | Reddit v. SerpApi |
| #221 | Ninth Circuit reading: "the user accesses"; *Power Ventures* is the danger pattern. | Confirmed, and now final at the Ninth Circuit after en banc denial. **New exposure the reading misses: DMCA §1201.** The Ninth Circuit's holding covers CFAA and CDAFA only. A pleading-stage S.D.N.Y. ruling treats captchas and bot detection as access controls whose circumvention is actionable, aimed at both tool makers (§1201(a)(2)) and users who circumvent (§1201(a)(1)). | Loeb summary |
| #222 and #228 D5 | Run the disclosure dogfood with a User-Agent-only declared arm. | An unsigned agent token is now handled as follows:<br>- **Google:** "suspected agent".<br>- **AWS WAF:** "unverified" tier.<br>- **Fastly:** treated as a likely impostor.<br>- **Cloudflare:** an "unverified bot" in the Agent class, which the Agent block options cover.<br>The UA-only arm therefore measures "flagged as an unverified agent". It does not measure declaring. | sources above |
| #222 | "Visa's Trusted Agent Protocol and Mastercard's Agent Pay both use Web Bot Auth." | Not re-checked here (dated 2025-10, out of the sweep's window). | — |

## 3. What this changes in the synthesis and the user's decisions

1. **Undisclosed agents are now the consumer norm, and vendors are building to sort them by intent.**
   - Muse (millions of users), Instinct, Comet and Claude for Chrome do not declare. Fewer than 12% of Cloudflare's verified bots publish a signing key.
   - Arkose, F5, Google and Cloudflare all describe classification per session, by behaviour and intent, with verified identity as one input.
   - Effect: this supports D5's "undisclosed by default". It weakens Path B (#222, rank 15) further, because the welcomed lane is still per operator and mostly for payments.
   - No ranking change.

2. **The DMCA ruling makes "evasion" a legal question, not only a reputational one.** S.D.N.Y. treats captchas and bot detection as access controls, and treats proxies, fake user agents and "mimic human behavior" tools as plausible circumvention. Three items are affected:
   - **Rank 7, input realism.** Recommend narrowing the goal to removing live-web's own artefacts and checking them offline. Today's artefacts are the teleport click, uniform-step glides, and input while the document is hidden, if Camoufox headless reports it so. The goal should not be adding human-like noise to pass vendor scoring. Scoring on an owned site stays useful for measuring the change, not as the target.
   - **Rank 14 and D9, puzzle Stage 1.** Solving a captcha that guards copyrighted content is the conduct the ruling describes. Keep Stage 1 deferred. Before any agent solving ships in a public release (D1), get legal advice.
   - **D1, publishing.** A public tool that "clears routine bot checks itself" fits the §1201(a)(2) theory against tool makers more closely than a private one does. The ruling is pleading-stage, from one district, and not legal advice. It is still the largest new risk in this area, and the synthesis does not mention it.

3. **D5's "never evade an explicit agent ban" now has concrete signals to detect.**
   - Amazon serves an "unauthorized AI agent … violates Conditions of Use" notice.
   - Cloudflare's Bot Preference Sync writes Agent blocks into robots.txt.
   - Even Muse's instructions treat a terms-based agent refusal as a stop.
   - Recommend adding an *agent-refusal* class, distinct from a challenge, to the challenge classifier's registry. It would end in a stop and a report to the user, never in a clearing attempt.
   - Ask the user (D5) whether a robots.txt Disallow that names *other* agents' user agents, under an `Agent` section, should be treated as a refusal for live-web. live-web is not named, but the intent is visible.

4. **A cheaper, quieter first step for reach parity (rank 10).** Run Botscent and Double Agent on a loopback page against live-web's current engine and input before any protected load. This is a new Phase 0 item with no outside traffic, and it tests three things:
   - `navigator.webdriver`;
   - trusted input while the document is hidden;
   - pointer regularity.

   Cloudflare's [Precursor Trace](https://precursor-trace.cloudflare.app/) is a third check, but it sends pointer traces to Cloudflare. It needs the user's approval and should come after the offline checks.

5. **Rework the disclosure dogfood (Phase 0, item 8).** A UA-only arm is now known to be classed as unverified or impostor by three vendors. Either drop it or keep it as a measured cost of "unverified declaration". Run a signed arm only if the user hosts a key directory (D5). This change saves protected loads from the quiet window.

6. **Puzzle-policy table (#227): two changes.**
   - Google's QR challenge is a hand-off-only type: the user's phone answers it.
   - Motion-based captchas are a new type that defeats screenshot agents (16.8%). Classify it as hand-off-only.

   The solve-rate picture is otherwise unchanged: local models already solve most image types, and acceptance, not capability, is what fails.

7. **Watch-list dates.**
   - Cloudflare's randomised responses, AI Labyrinth Poison and agent queueing are due "towards the end of the year". Randomised allow, challenge or block will make live-web's journal-based challenge forecasting (#227, idea 7) noisier.
   - Precursor GA and Adaptive Intelligence are expected late 2026.
   - IETF 127 runs from 2026-11-14.

## Vendor pages to read after 2026-10-31 17:45 UTC

- `https://docs.datadome.co/docs/ai-agent-identification`
- `https://docs.datadome.co/docs/agent-trust-score`
- `https://datadome.co/blog/`
- `https://www.akamai.com/newsroom/press-release`
- `https://www.akamai.com/blog/security`
- `https://www.humansecurity.com/learn/blog/evaluating-ai-agent-trust-humans-agent-trust-levels/`
- `https://www.humansecurity.com/learn/blog/chatgpt-atlas-vs-perplexity-comet-agentic-browsers/`
- `https://www.humansecurity.com/newsroom/`
- `https://www.kasada.io/`
- `https://www.kasada.io/blog/`

What to settle there: each vendor's agent categories, its handling of Web Bot Auth, its default policy for unverified agents, and anything since June about Muse-class undisclosed agents.

## Queries run

**Search, `live-web search --private`, 14 queries**, stopped by a DataDome puzzle on both engines at 19:44 UTC:

- `Cloudflare Precursor Bézier curves bot detection`
- `Amazon v. Perplexity Ninth Circuit Comet ruling August 2026`
- `Amazon Perplexity Comet lawsuit October 2026`
- `Amazon Perplexity rehearing en banc denied September 2026`
- `AI agent lawsuit CFAA scraping ruling September 2026`
- `Google v. SerpApi DMCA ruling 2026`
- `Reddit v. Perplexity SerpApi Oxylabs ruling 2026`
- `Reddit v. SerpApi opinion July 31 2026 Engelmayer DMCA 1201 SearchGuard`
- `Google v. SerpApi order granting motion to dismiss July 20 2026 SearchGuard technological measure standing`
- `DataDome AI agents announcement September 2026` (blocked)
- `DataDome agentic browser detection October 2026`, `Akamai AI agent bot manager launch 2026 agentic`, `HUMAN Security AgenticTrust 2026 launch agents` (all three returned cooldown, no traffic)

**HN Algolia**, stories since 2026-06-01, with typo tolerance off. The first six were rerun after a script fix.

- DataDome; Akamai bot; Akamai; HUMAN Security; PerimeterX; Kasada; Imperva; Thales bot.
- agentic browser detection; agentic browser; captcha agent; captcha; Web Bot Auth; reCAPTCHA; Turnstile; hCaptcha; bot detection; anti-bot.
- Vercel BotID; AWS WAF; Fastly bot.
- ChatGPT Atlas; Meta Muse; Muse agent; Instinct agent; Gemini Spark; Comet.
- CJEU scraping; EU AI agents law; European Commission AI agents; screen scraping court; agentic EU; Digital Omnibus; DMA agents; Commission agents; Bundeskartellamt.
- robots.txt AI agents; aipref; terms of service AI agent banned; agent opt-out.
- Amazon agent policy; agent shopping Amazon; Buy for Me.
- CFAA; scraping lawsuit; AI Act; Perplexity lawsuit.
- Cloudflare agents; Cloudflare bot; pay per crawl.

**arXiv API**, sorted by submission date:

- `abs:captcha`; `abs:"bot detection"`; `abs:"web agent" AND abs:detect*`; `abs:"Web Bot Auth"`; `abs:"agentic browser"`; `abs:"browser agent" AND abs:fingerprint*`.
- An earlier pass with `AND abs:agent` variants returned nothing because of an HTTP redirect.
- One `id_list` call returned HTTP 429. Its abstracts were read through `live-web fetch` instead.

**Datatracker API**: documents of the `webbotauth`, `aipref` and `privacypass` groups; names containing `webbotauth` and `privacypass`; revision histories and states.

**GitHub API**: repository search `web-bot-auth pushed:>2026-06-01`; the READMEs of Botscent and Double Agent; the muse-skills `bot_challenge` tree.

**Direct fetches**, `live-web fetch --private`:

- Cloudflare's blog tag pages: bots, ai, ai-bots, agents and bot-management. Cloudflare posts and docs as cited.
- The Cloudflare changelog. Its product filter did not filter.
- Google's Fraud Defense release notes and docs; the hCaptcha blog index; the Arkose blog.
- F5 and Fastly press pages; the Fastly blog; AWS and Vercel docs.
- Court documents and law-firm summaries as cited.

## Limits

- **Search coverage is thin.** Search stopped after 14 queries. Items announced only on the four off-limits vendors' sites or in non-English press are likely missed.
- **Some claims rest on one competitor.** Several of the most decision-relevant claims come from Arkose's blog: Muse's behaviour, the Atlas shutdown date, and Akamai's Web Bot Auth verification. Arkose sells detection. The Atlas date is corroborated by 9to5Mac quoting OpenAI. The Muse prompt extraction is unofficial.
- **Legal readings are summaries, not legal advice.** Reddit v. SerpApi is a pleading-stage ruling in one district, read through two summaries.
- **Benchmarks.** The Proof of Human benchmark is run by a detection vendor, on Pro tiers only, with no human false-positive rates.
- **Two non-private page loads.** To list the links on the F5, Fastly and Arkose index pages, `live-web open` was run in a tab, and the Fastly and Arkose loads used a non-private tab. They were public index pages with no sign-in, and the tab was closed. Every other read was private.
- **Shared IP.** The DataDome puzzle on the search engines was served on this shared egress during #102's quiet window. live-web reported "puzzle did not clear". No retry or handoff followed.
