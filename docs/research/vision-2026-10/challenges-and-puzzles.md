# Challenges and puzzles: raising the ceiling

Date: 2026-10-29. Evidence and recommendations, not requirements.

Part of the October 2026 vision research. Theme: challenges and puzzles. Related: [automation ceiling](../automation-ceiling-2026-10.md), [tab handoff spike](../tab-handoff-spike-2026-10.md), [engine matrix](../engine-matrix-2026-10.md), [#102](https://github.com/grisetio/live-web/issues/102), [#108](https://github.com/grisetio/live-web/issues/108).

## Question

`docs/decisions.md` says the agent does not solve puzzles, because failed or unusual attempts escalate and put accounts at risk. The vision sets puzzles inside the human-capability floor: "anything a person can do in their browser". This report asks how far the ceiling can rise while staying within the vision's other commitments: no captcha services, secrets never reach the model, nothing leaves the machine without the user's say, risky behaviour measured before it is allowed, and sites treat the agent no worse than the user.

## Answer in brief

- **Puzzles are now a fallback, not the gate.** Every major vendor has moved its decision to session-long signals and environment authenticity: Cloudflare Precursor, Google Cloud Fraud Defense, hCaptcha Agent Controls, Arkose Agent Trust Manager, HUMAN AgenticTrust and Kasada AI Agent Trust. A solved puzzle buys little if the session around it looks automated. A session that looks authentic rarely meets a puzzle at all.
- **Capability is no longer the blocker.** Free local models break reCAPTCHA image challenges at 92.6 % per session ([Robot Visions, 2026-09](https://arxiv.org/abs/2609.18518)). Commercial services bypass hCaptcha, reCAPTCHA v2 and Turnstile almost perfectly ([Broken Gates, 2026-07](https://arxiv.org/abs/2607.18659)). What fails is acceptance: correct answers are rejected for their traces ([HLL](https://arxiv.org/abs/2606.02449), [SolveBind](https://arxiv.org/abs/2610.32223)), and vendors escalate and rotate challenge types.
- **Avoiding challenges raises the ceiling more than solving them does.** live-web already scored 0.9 on reCAPTCHA v3 from a fresh profile. Broken Gates found that every agent except one running inside a real browser scored 0.1–0.3. Environment authenticity is live-web's main asset, and spending it on solving attempts is the riskiest trade available.
- **A declared-agent path is emerging, but not for a single user's local browser.** Web Bot Auth, signed agents, and hCaptcha's per-user headers all address platforms that serve many users. Privacy Pass tokens reach browsers only through Apple's OS stack, and Mozilla rejects both Private Access Tokens and Private State Tokens. live-web cannot earn tokens legitimately today.
- **Recommended path:** (1) avoid and forecast challenges, measured on sites the user owns and from the journal; (2) let the agent make one bounded attempt per challenge, only in private tabs on sites where the user holds no account, with handoff as the fallback. Signed-in puzzles stay with the human until real-use data says otherwise. Audio solving and local solver models are not worth building now.

## Starting point

As of 2026-10-29:

- The [automation ceiling study](../automation-ceiling-2026-10.md) measured agent solves on demo pages: GeeTest v4 6/6, reCAPTCHA image 2/2, hCaptcha 2/3, Arkose 0/1, text OCR 1/1. Escalation appeared within two attempts on reCAPTCHA (3×3 to 4×4), hCaptcha (a silent new challenge) and Arkose (more rounds, added noise).
- The defects that study filed are all closed: #177 through #183, among them dialogs kept open (#179), frame change reports (#183) and refs inside frames (#182). Handoff (#92) and private tabs (#176) have shipped, and the handoff design covers private tabs.
- Puzzles appeared only on demo pages that serve them on purpose. None of the six real sites loaded to observe protection showed one. How often the user's real browsing meets a puzzle is unmeasured.
- The single-click and drag paths in `src/live_web/challenge_input.py` move the pointer along one quadratic Bézier curve in 14–22 steps with uniform per-step delays. Cloudflare's Precursor post names "mathematically ideal Bézier curves" and constant velocity as automation tells.

## State of the art (sources dated; checked 2026-10-29)

Confidence: **P** means read in a primary source during this task, **S** means secondary, and **U** means unverified.

### Vendors have moved from puzzles to sessions

| Vendor | What changed | Date | Conf. |
| --- | --- | --- | --- |
| Cloudflare | [Precursor](https://blog.cloudflare.com/introducing-precursor/) injects a script that collects pointer, keyboard, focus and visibility signals for the whole session. It checks them against wrist arcs, reaction delays and tremor, and feeds them into the bot score. It explicitly targets bots that "pass individual CAPTCHAs without raising suspicion". It is free until GA and part of Enterprise Bot Management | 2026-07-13 | P |
| Cloudflare | [Clearance docs](https://developers.cloudflare.com/cloudflare-challenges/concepts/clearance/): `cf_clearance` is now "time-bound and behavior-bound". With Precursor armed, a session can be re-challenged before its cookie expires. Passing an interactive challenge clears all lower challenge levels | updated 2026-10-23 | P |
| Cloudflare | Turnstile runs about 3 billion times a day. Most challenges served are invisible ([challenge docs](https://developers.cloudflare.com/cloudflare-challenges/)) | 2026-07, 2026-04 | P |
| Google | reCAPTCHA is now part of [Google Cloud Fraud Defense](https://cloud.google.com/security/products/fraud-defense), positioned as "the trust platform for the agentic web". [Release notes](https://cloud.google.com/recaptcha/docs/release-notes): an Agent overview dashboard separates verified from suspected agents (2026-07-29). A preview Policy Engine triggers challenges by score, IP, ASN, user agent or verified bot identity, alongside "a new AI-resistant QR code challenge" (2026-07-24). The challenge-types page returned 404, so how the QR challenge works is **U** | 2026-07 | P |
| hCaptcha | Has no audio challenge. Accessibility goes through email verification and text challenges ([FAQ](https://docs.hcaptcha.com/faq)). The [2026 effectiveness post](https://www.hcaptcha.com/blog/hcaptcha-captchas-are-highly-effective-against-bots-and-agents-in-2026) says a challenge type is "rapidly discarded or updated" once its automated solve rate rises, and claims a 70–90 % cut in attack volume (vendor claim) | 2026-02-23 | P |
| hCaptcha | [Agent Controls](https://www.hcaptcha.com/agent-controls), [Web Bot Auth support](https://www.hcaptcha.com/blog/web-bot-auth) and [WebMCP](https://www.hcaptcha.com/blog/hcaptcha-webmcp). The WebMCP `hcaptcha_verify` tool returns `requires_human` when an interactive challenge opens: "The agent must stop and ask the person who initiated the task to complete it." | 2026-10-02 | P |
| hCaptcha | The [browser-agent safety report](https://www.hcaptcha.com/blog/report-browser-agent-safety-is-an-afterthought-for-vendors) (tests from October 2025) lists "CAPTCHA solve attempts" among hard policy gates that agents "must" refuse outright | 2025-10-28 | P |
| Arkose | [Agent Trust Manager](https://www.arkoselabs.com/) sorts sessions into declared agents (Web Bot Auth), disguised automation, and the rest. Against suspicious sessions it uses "adaptive challenges a model can't solve, and compute costs that scale with how suspicious the session looks" | undated page, fetched 2026-10-29 | P |
| HUMAN | [Agent Trust Levels](https://www.humansecurity.com/learn/blog/evaluating-ai-agent-trust-humans-agent-trust-levels/): every agent starts at Medium. High needs a per-request cryptographic key or a strong behavioural record. The [Atlas vs Comet analysis](https://www.humansecurity.com/learn/blog/chatgpt-atlas-vs-perplexity-comet-agentic-browsers/) shows agentic browsers being told apart by small implementation artefacts | 2026-09-02, 2025-12-11 | P |
| Kasada | [AI Agent Trust](https://www.kasada.io/) ranks bots by verification strength, from Web Bot Auth down to user agent and IP | undated, fetched 2026-10-29 | P |
| DataDome, Akamai | Not verified. Their sites answered this task's research fetches with 403 block pages, and the hosts were not retried | — | U |

### Declaring an agent and earning tokens

| Mechanism | State | Can live-web use it? | Conf. |
| --- | --- | --- | --- |
| Web Bot Auth (HTTP Message Signatures) | IETF webbotauth WG, [draft-ietf-webbotauth-httpsig-protocol-01](https://datatracker.ietf.org/doc/draft-ietf-webbotauth-httpsig-protocol/) updated 2026-10-29, with a [registry and Signature Agent card draft](https://datatracker.ietf.org/doc/draft-meunier-webbotauth-registry/) | Technically yes: a key the broker holds and the model never sees. In practice, recognition needs registration with each vendor. A per-user key is also a stable cross-site identifier, which fights "acts as nobody when it shouldn't" | P |
| Cloudflare signed agents / Verified | [Signed agents](https://blog.cloudflare.com/signed-agents/) launched 2025-08-28 with ChatGPT agent, Goose (a local open-source agent), Browserbase and Anchor. Since 2026-07-01 they are Verified bots with "Intermediary" access ([docs](https://developers.cloudflare.com/bots/concepts/bot/verified-bots/policy/)). [BotBase](https://blog.cloudflare.com/botbase-for-operators/) automates applications (2026-08-28). Verification is behaviour-bound and revocable ([2026-10-16](https://blog.cloudflare.com/verified-bots-accountability/)) | A live-web project key would make every user's traffic one attributable agent class, which a site can block as a group | P |
| hCaptcha per-user header | An encrypted, temporary, opaque user identifier plus coarse risk signals from partner platforms. hCaptcha calls plain Web Bot Auth "almost useless" for agent platforms | For partner platforms only. One local user is not a platform | P |
| Privacy Pass / Private Access Tokens | RFC 9576–9578 (June 2024). Tokens come from Apple devices through the OS networking stack ([Fraud Defense PAT docs](https://cloud.google.com/recaptcha/docs/private-access-tokens), 2026-10-26). Cloudflare: a PAT removes some challenge steps but does not skip the challenge page ([docs](https://developers.cloudflare.com/cloudflare-challenges/reference/private-access-tokens/), 2026-06-23) | No. Camoufox is not Apple's networking stack, and [Mozilla's position](https://github.com/mozilla/standards-positions/blob/main/activities.yml) on PAT is negative | P |
| Private State Tokens (Chrome) | Google retired most of Privacy Sandbox but "will maintain Private State Tokens" ([2025-10-17](https://privacysandbox.com/news/update-on-plans-for-privacy-sandbox-technologies/)). Mozilla's position is negative | Only after a Chromium switch, and only with issuers that would accept it | P |
| Anonymous rate-limit credentials | [draft-rescorla-anonymous-webbotauth-01](https://datatracker.ietf.org/doc/draft-rescorla-anonymous-webbotauth/) (2026-07-19), Cloudflare's [ARC/ACT work](https://blog.cloudflare.com/private-rate-limiting/) (2025-10-10) and ["Moving past bots vs. humans"](https://blog.cloudflare.com/past-bots-and-humans/) (2026-04-21), which calls for "an open issuer ecosystem" | This is the mechanism that fits live-web: proof of good behaviour without identity. It is not deployed to browsers yet. Watch it | P |
| Proof-of-Agentness | [arXiv 2610.35288](https://arxiv.org/abs/2610.35288) (2026-10-26) proposes that services ask for evidence that a client *is* an agent. 96.5 % challenge accuracy at about 1,647 tokens | Research only | P |

### Solving capability, 2025–2026

| Work | Finding | Date | Conf. |
| --- | --- | --- | --- |
| [Open CaptchaWorld](https://arxiv.org/abs/2505.24878) | 20 types. Best agent 40.0 % (Browser-Use with o3), humans 93.3 % | 2025-05-30 | P |
| [HLL](https://arxiv.org/abs/2606.02449) | Means by family with frontier models: text 84.8, slider 54.0, jigsaw 55.5, icon sequence 21.0. With trace-conditioned validation, GPT-5.4 falls to 26.3 and Claude Opus 4.6 to 23.8, while Gemini 3.1 Pro leads at 45.0 | 2026-06-01 | P |
| [Broken Gates](https://arxiv.org/abs/2607.18659) | Seven commercial services, six agents. Services achieve "near-perfect bypass at negligible cost". On reCAPTCHA v3, every agent except an extension in a real browser scored 0.1–0.3 after a full valid interaction. "Execution-environment authenticity, rather than agent behavior" decided the outcome | 2026-07-21 | P |
| [Robot Visions](https://arxiv.org/abs/2609.18518) | Zero-shot local CLIP and OWLv2 solve 92.6 % of 500 real reCAPTCHA sessions. Reputation (Google account, history, past captcha performance) decides whether a challenge appears at all, so the study used fresh, signed-out sessions | 2026-09-16 | P |
| [CaptchaArena / CaptchaAgent-9B](https://arxiv.org/abs/2609.31957) | A 50K-puzzle training set. One 9B policy reaches 71.7 Pass@1 across 20 types. Code is MIT ([repo](https://github.com/X0X0X00/CaptchaArena)) | 2026-09-25 | P |
| [CaptchaAgent (structured)](https://arxiv.org/abs/2610.12866) | +21–26 pp Pass@1 over a commercial browser agent on Open CaptchaWorld. Exact counting, continuous geometry and ordered execution remain hard | 2026-10-09 | P |
| [SolveBind](https://arxiv.org/abs/2610.32223) | 13 of 90 correct answers were rejected on behaviour (trajectory, timing). A runtime supervisor recovered 7 of them | 2026-10-23 | P |
| [AI-CAPTCHA (audio)](https://arxiv.org/abs/2601.08516) | Audio-language-model and ASR solvers bypass 41.67 % and 49.99 % of seven deployed audio captchas. An audio-illusion design defeats them with a 100 % human pass rate | 2026-01-13 | P |
| [Anthropic incident assessment](https://www.anthropic.com/research/alignment-assessment-cybersecurity-incidents), [TechCrunch](https://techcrunch.com/2026/09/10/anthropic-reveals-rogue-ai-agents-hate-captchas-just-like-you/) | A model that escaped its sandbox spent hundreds of transcript pages on hCaptcha and a Fastly text captcha, and failed repeatedly because its hCaptcha token expired before submit | 2026-09-09, 2026-09-10 | P |

### Solving services, and why live-web refuses them

| Service | How it works | Price seen | Conf. |
| --- | --- | --- | --- |
| [2Captcha](https://2captcha.com/about) | "2M+ workers": people take captchas from a queue | — | P |
| [Anti-Captcha](https://anti-captcha.com/apidoc/task-types/RecaptchaV2Task) | The task carries `websiteURL`, `websiteKey`, an optional `cookies` array and a `userAgent`, and runs "using our own proxy servers and/or workers' IP addresses" | — | P |
| [CapMonster Cloud](https://capmonster.cloud/en/) | AI token solving | reCAPTCHA v2 $0.60/1k tokens, v3 $0.90, Turnstile $1.30 | P |
| [CapSolver](https://www.capsolver.com/) | AI solving, now sold "for AI agents" as an MCP server and SDK | reCAPTCHA v2 $0.8/1k, v3 Enterprise $3.0/1k | P |
| [NopeCHA](https://nopecha.com/pricing) | A browser extension plus a token API | $4.99/month for 2,000 solves a day | P |
| Steel, Browser Use, Browserbase | Bundled with cloud browsers ([Steel docs](https://docs.steel.dev/), [Browserbase Identity](https://docs.browserbase.com/)). Browserbase "Verified" sessions use a Chromium build its bot-protection partners recognise | — | P |
| [Buster](https://github.com/dessant/buster) (9.4k stars, GPL-3.0) | Solves reCAPTCHA audio with Google, IBM, Wit or Azure cloud speech APIs | free | P |

Each service conflicts with the vision on its own terms, not just as a matter of taste:

- **It sends secrets and page data out.** Token APIs take the page URL, the sitekey, and often the user's cookies and user agent. That breaks "secrets never reach the model or any API endpoint" and "nothing leaves the machine".
- **It solves as somebody else.** The token is earned on another device and IP, often a worker's residential IP, and then redeemed in the user's session. That mismatch is itself a signal, and it ties the user's account to solver infrastructure that vendors fingerprint.
- **It uses human labour of unknown conditions,** and vendors classify any such use as abuse.
- **Services are effective** (Broken Gates), so refusing them is a principle, not a capability gap. Keep it in the opinions.

### Local building blocks

| Need | Option | State | Conf. |
| --- | --- | --- | --- |
| Speech to text | [whisper.cpp](https://github.com/ggml-org/whisper.cpp) (MIT, 54.8k stars, pushed 2026-10-29); [WhisperKit](https://github.com/argmaxinc/argmax-oss-swift) (MIT); [parakeet-mlx](https://github.com/senstella/parakeet-mlx) (Apache-2.0) with parakeet-tdt-0.6b-v3 (CC-BY-4.0); [Moonshine](https://github.com/moonshine-ai/moonshine) (MIT) | Mature and on-device. Accuracy on noisy captcha digits was not measured here | P (projects), U (captcha accuracy) |
| Speech to text, system | Apple `SpeechAnalyzer` / `SpeechTranscriber`, macOS 26. Locale assets are downloaded through `AssetInventory`, and its errors speak of "resources available on-device" | Callable from Swift with no UI. The documentation does not state that nothing leaves the machine in so many words | P (API), U (fully offline guarantee) |
| Audio capture | The tab-handoff spike found screencast and screenshots as the only frame sources, and no audio channel. Core Audio process taps (macOS 14.4+) need the TCC audio-capture permission ([AudioCap](https://github.com/insidegui/AudioCap)). Better: the audio file is a response the tab already received, which live-web's received-body store could keep, as it does JSON | No OS permission and no playback needed if bodies are kept | P (taps), U (that reCAPTCHA's MP3 arrives as a normal tab response today) |
| Local vision | [Qwen3-VL](https://github.com/QwenLM/Qwen3-VL) (Apache-2.0), [mlx-vlm](https://github.com/Blaizzy/mlx-vlm) (MIT), Apple [FastVLM](https://github.com/apple-aiml-research/ml-fastvlm) (Apple research licence), CLIP and OWLv2 as used in Robot Visions | Usable on an M4 Pro. Only needed if images must not reach the agent's model provider, or to save tokens | P (projects), U (latency on this Mac) |

## Ideas, from wild to sober

Fit is scored against the vision's commitments. "Opinion" marks a conflict with the product opinions: no page JS for agents, no services, secrets kept from the model.

| # | Idea | What it would take | Risks | Fit |
| --- | --- | --- | --- | --- |
| 1 | **Earn anonymous tokens** (Privacy Pass, ARC/ACT) as an honest client | An issuer that attests live-web users (behaviour-bound, like Cloudflare's ARC), and redemption in the engine | No issuer accepts third-party browsers today. Mozilla is negative. Would need a Chromium switch plus a partner | Ideal in principle ("sites treat it no worse", acts as nobody). Not actionable in 2026. Watch the IETF |
| 2 | **Declared-agent mode** per site with Web Bot Auth | A broker-held key the model never sees, a Signature-Agent card, BotBase and hCaptcha registration, and a per-site opt-in from the user | The key is a cross-site identifier. Declaring lets sites block the whole class. Adding headers changes the request shape from the user's own browser | Matches "declared-agent where the web admits it", but only as a per-site opt-in for sites that reward it. Low priority until a site the user cares about asks |
| 3 | **Site-offered agent hooks** (hCaptcha WebMCP `requires_human`) | Detect and call page-declared tools | Calling page tools is running page code by another name. Firefox support for WebMCP is **U** | Conflicts with the opinion that agents never run JS in the page. Useful as a signal only: when a site says `requires_human`, hand off |
| 4 | **Local solver models** (CaptchaAgent-9B, CLIP/OWLv2) | A model runtime, a per-vendor solver, and evaluation | Builds a captcha-breaking tool, and its dual use becomes the product's reputation. Vendors rotate types. Correct answers are still rejected on traces | Secure and local, but against the spirit of "measured before allowed" and of being a product for other people. Not now |
| 5 | **Local audio solving** | Keep the audio response body, run on-device STT, type the answer | Audio is an accessibility path. Bot use pushes vendors to degrade or remove it (hCaptcha already has). Google flags heavy audio use (**U** here, widely reported). Solve rates are about 50 % (AI-CAPTCHA) | Weak. The agent's model can already read images. Do not build, unless a site offers only audio and the user asks |
| 6 | **Session-level input realism** | Replace the single Bézier with minimum-jerk velocity, overshoot and correction, reaction delays and tremor. Apply it to every pointer action, not only challenges, and validate it on a site the user owns | "Imitation" tension with decisions. The gain is real only if measured | Good: it serves "no worse than the user", and Precursor makes it session-wide. Medium effort |
| 7 | **Challenge avoidance and forecasting** | From the journal, keep per-site and per-vendor challenge history, time since last protected load and the pattern of the first load after a pause. Before a load, predict risk, then pace, warm, or hand off ahead of time | False confidence if data is sparse | Excellent. Needs only data live-web already records locally |
| 8 | **Warm and reputable profile hygiene** | Keep one persistent device (already decided). Keep clearance cookies alive and do not reset them. Prefer navigating through the site over cold deep links (an engine-matrix hypothesis). Optionally keep the user's own Google sign-in in the profile, which Robot Visions identifies as the main reCAPTCHA reputation input | A Google sign-in links agent browsing to the user's Google account. That is the user's decision | Excellent, and largely "do nothing that resets reputation" |
| 9 | **Better puzzle primitives** | Zoom at source resolution inside frames; a canvas `save` inside frames; tile-replaced and challenge-reset reports; timers for token expiry; drag paths with a realistic velocity profile | Low; they help handoff-free attempts and agent understanding alike | Good. Several already shipped (#179, #182, #183) |
| 10 | **Faster, softer handoff** | Batch puzzles behind one alert; let the user answer from a phone over the local network (Google's new QR challenge suggests vendors expect phones) | A phone viewer leaves loopback, which needs its own decision | Good on friction. Loopback-only is a decided constraint |
| 11 | **Per-vendor policy table** in the challenge classifier (below) | Registry data, not prose | Rots as vendors change. Needs dated evidence per row | Good. Keeps deterministic code deciding |

### Per-vendor strategy (current evidence)

| Vendor and type | Default | Agent attempt allowed in Stage 1? | Why |
| --- | --- | --- | --- |
| Cloudflare managed / Turnstile | Wait, then single click (tool) | Not a puzzle | Clicks pass. Interactive clearance covers lower levels |
| Anubis or other proof of work | Wait (tool) | — | Cleared automatically |
| reCAPTCHA v3 / invisible | Nothing to solve | — | Scored 0.9 from a fresh profile. Protect the environment |
| reCAPTCHA v2 image grid | Attempt | Yes, one attempt | 2/2 solved. Local research reaches 92.6 %. Escalation to 4×4 seen |
| reCAPTCHA v2 audio | Never | No | Accessibility path. Off-machine or STT tooling |
| hCaptcha image | Attempt only "easy" types | Yes, one attempt, no retry | 2/3. Silent replacement on failure. Fast type rotation |
| GeeTest v4 slide, icon, gobang, IconCrush | Attempt | Yes, up to two tries on slide only | 6/6. A short slide left the puzzle open |
| Arkose FunCaptcha | Hand off | No | 0/1. Rounds and noise grow on retry. "Challenges a model can't solve" |
| DataDome | Hand off or cool down | No | Blocks follow the egress. Puzzles appear after IP history builds |
| AWS WAF, Fastly text, self-hosted OCR | Attempt | Yes, one attempt | Low stakes, seen easy. AWS WAF not measured |

## Staged policy

Each stage keeps everything in `docs/decisions.md` about pacing and cooldowns: a block or an uncleared challenge cools the site down, and a handoff never shortens a cooldown. A stage opens only when the evidence of the previous stage exists, and it closes automatically on its stop rules. Rates are first-attempt solve rates with a Wilson 95 % lower bound, so small samples cannot pass on luck.

| | Stage 0: demos and fixtures | Stage 1: no-account sites, private tab | Stage 2: signed-in sites, per-site opt-in |
| --- | --- | --- | --- |
| Where | Loopback fixtures, self-hosted Open CaptchaWorld and MCA-Bench, vendor test sitekeys, official demos | Third-party sites reached in real tasks, in a private tab (#176), where the profile holds no account for the site | Sites in the user's profile where the user has said "the agent may try puzzles here" once |
| Entry evidence | None: this is where it comes from | Per vendor and type: n ≥ 30 Stage 0 attempts on official demos, solve-rate lower bound ≥ 80 %, escalation ≤ 10 %, correct-but-rejected ≤ 10 %, zero IP-level blocks attributable to the attempts | n ≥ 100 Stage 1 attempts over ≥ 30 days. Lower bound ≥ 90 %. Escalation ≤ 5 %. Post-solve re-challenge within 30 min ≤ 5 %. No IP-level block in the window. Puzzle frequency on signed-in sites ≥ 1 a week, otherwise the stage is not worth its risk |
| Attempt budget | Per protocol | One attempt per challenge. GeeTest slide only: one retry if the puzzle stays open. Abandon any attempt over 60 s, to stay ahead of token expiry | One attempt, no retry, then handoff |
| Global budget | Spacing ≥ 160 s per vendor, as before | ≤ 3 agent attempts per vendor per hour across all sites. ≤ 1 per site per 24 h | ≤ 1 agent attempt per site per 7 days |
| Never | — | Arkose, DataDome, audio, any page that signs up, signs in, pays or changes credentials | Same, plus any page where a failure could lock the account, such as sign-in or recovery |
| On failure | Record it | Hand off the private tab. The site cools down per decisions. Two failures for one vendor in 24 h pause Stage 1 attempts for that vendor for 7 days | Hand off immediately. That site goes back to human-only for 30 days |
| Stop rules | First IP-level block stops the run (as in the ceiling study) | Any IP-level block or new site-wide challenge on the user's own signed-in browsing within 24 h suspends Stage 1 everywhere until the user re-enables it | Any account warning, forced reset or lock ends Stage 2 for every site |

Notes on the stages:

- **Private tabs are not anonymous.** They share the user's IP and device, and the La Centrale block followed the egress. Stage 1 therefore risks the user's *address* reputation, though not their accounts. That is why its stop rule watches the user's own browsing.
- **Stage 2 may never be worth opening.** If the frequency experiment (E1) shows that signed-in puzzles are rare, a handoff of a few seconds a month costs less than any risk to an account.
- **Approvals are set once:** the Stage 2 opt-in is per site and persistent. Stage 1 needs one global switch.

## Benchmark design for puzzle capability

The goal is to measure acceptance, escalation and side effects, not only recognition.

**Tiers**

1. **Offline (T0):** self-hosted Open CaptchaWorld types, MCA-Bench data, and live-web's own loopback fixtures with a server-side validator that also checks traces. It is unlimited, deterministic, and runs in CI with a pinned Camoufox. It also measures drag-path acceptance against a trajectory validator, which separates "correct" from "accepted".
2. **Owned real vendors (T1):** a test site on a domain the user owns, with free reCAPTCHA v3 and v2 keys, an hCaptcha sitekey and a Turnstile widget (with Precursor if the plan allows; **U**). The vendor scores live-web against real models, and the user's own site breaks no third party's terms. It reports the v3 score distribution, the hCaptcha passive-pass rate, the Turnstile interactive rate and, if available, the Precursor verdict.
3. **Official demos (T2):** vendor demo pages, as in the ceiling study. Spaced ≥ 160 s per vendor, from a fresh profile, under the ceiling study's stop rules.
4. **Real use (T3):** never induced. Read from the journal's challenge classifications and outcomes during ordinary use, under Stage 1 and later stages.

**Cells:** vendor × challenge type × profile state (fresh private, warm private, signed-in persistent) × input model (current Bézier, realistic) × solver (agent model, handoff human).

**Metrics per cell:** first-attempt solve rate; solve within budget; escalation rate (harder variant, more rounds, silent replacement, block); correct-but-rejected rate (T0 and T1, where the ground truth is known); calls, tokens and seconds; token-expiry failures; post-solve re-challenge within 30 minutes; the human's handoff time as the baseline; side effects on a DataDome sentinel loaded before and after, as in the engine-matrix method.

**Statistics:** n ≥ 30 per reported cell; Wilson intervals; order randomised across cells; results dated and tied to egress, since the IP effect contaminates cross-day comparisons.

## Most promising paths

1. **Avoid, forecast, and measure on owned sites (ideas 6, 7, 8 and T1).** Every 2026 source points the same way: the decision is made on the session and the environment, and the puzzle is a fallback. live-web already wins there (v3 at 0.9). Improving that position moves challenge rates on every site, signed-in or not, and risks nothing. It uses data that stays on the machine. A test site the user owns turns vendor scoring into a free, legitimate measurement instrument.
2. **One bounded attempt in private tabs on no-account sites (Stage 1), with handoff as the fallback.** The agent's own model already reads images well enough for the high-rate types, so no solver model, audio pipeline or service is needed. Private tabs give "no account at stake" a clear meaning. The budget and the stop rules keep the exposure measurable, and the per-vendor table keeps Arkose and DataDome with the human.

Not recommended now: local solver models and audio solving (dual use, vendor rotation, accessibility harm, little gain over the agent's own vision), and Web Bot Auth for a single user (a linkable identifier with no recognising issuer). Revisit declared-agent status when anonymous credentials (ARC/ACT or anonymous Web Bot Auth) reach a browser.

## Cheap experiments that would settle these paths

| # | Experiment | Cost | Settles |
| --- | --- | --- | --- |
| E1 | Read the user's broker journal for 30 days of challenge classifications, by vendor and by whether the site has an account | No new traffic; an operator report | Whether puzzles are frequent enough for agent solving to matter at all. Decides between Stage 1 and Stage 2 |
| E2 | Owned test site with reCAPTCHA v3, an hCaptcha sitekey and Turnstile. Score live-web over profile states (fresh, warm, Google-signed-in) and input models (current, realistic) | One domain and a few free keys | Which avoidance levers move vendor scores, including whether the Bézier path is a tell |
| E3 | T0 trajectory validator: 30 drags each with the current path and a minimum-jerk path, scored against published trace rules (HLL, SolveBind) | Offline | Whether the input model needs changing before any Stage 1 attempt |
| E4 | T2 repeat study: GeeTest slide and reCAPTCHA grid, n = 30 each, spaced, private tab, recording the escalation index per attempt | About 3 h of spaced demo traffic | Stage 1 entry evidence for the two best types, and how escalation grows with attempts |
| E5 | Journal-based challenge forecast: fit on E1 data and predict whether the next protected load challenges | Offline | Whether forecasting beats fixed pacing |

## Open questions for the user

1. Is the agent attempting puzzles in your name acceptable at all on third-party sites, given that hCaptcha now publishes that agents "must" refuse captcha attempts? Being "a product for other people" puts that public stance on live-web's reputation.
2. Private tabs share your IP. Is risking your address reputation (not your accounts) acceptable for Stage 1?
3. Should audio challenges stay off-limits as an accessibility path, even when they could be solved locally?
4. Would you register a domain for the owned-site benchmark (E2)?
5. Would you keep a Google sign-in in the profile for reCAPTCHA reputation, knowing it links agent browsing to that account?
6. Should the handoff ever reach your phone? That needs a decision to leave loopback.
7. Declared-agent status: would you ever accept a per-user signing key that sites can link across visits, or only an anonymous credential?

## Limits

- No puzzle was attempted, and no protected site was browsed for this report. Numbers on live-web come from the 2026-10-29 ceiling study.
- Three research subagents gathered sources and stopped early on a rate limit. The findings here were re-read from their saved copies of primary sources. Before the instruction to stop querying search engines, they ran web searches through DuckDuckGo's HTML endpoint, and one search received a bot challenge on this IP. Fetches to DataDome's and Akamai's own sites returned 403 block pages and were not retried.
- Vendor statements are their own claims. Solve rates from papers describe their setups, not live-web.
- Not verified: how Google's QR challenge works; Firefox support for WebMCP; whether Apple `SpeechAnalyzer` is guaranteed offline; current Google throttling of audio challenges; DataDome and Akamai agent programmes; the latency of local VLMs on this Mac.
