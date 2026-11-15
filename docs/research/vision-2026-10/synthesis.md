# Vision synthesis, October 2026

Date: 2026-10-29, revised the same day after the field refresh. Evidence and recommendations, not requirements.

This report merges the vision reports into one ranked path, a phased roadmap, and the decisions that belong to the user. The vision: "Anything a person can do in their browser, their agent can do for them, as them, unnoticed, without risking them, and needing them only for decisions that are really theirs."

The first version rested on nine idea reports written without web search, so they could not see launches after June 2026, and their competitor claims went unchecked. This revision folds in five refresh reports that swept the field with live-web, and one dogfood defect found during that sweep.

- **Idea reports:** [perception](https://github.com/grisetio/live-web/pull/219), [action](https://github.com/grisetio/live-web/pull/220), [product](https://github.com/grisetio/live-web/pull/221), [reach and identity](https://github.com/grisetio/live-web/pull/222), [working with the user](https://github.com/grisetio/live-web/pull/223), [benchmark design](https://github.com/grisetio/live-web/pull/224), [credentials](https://github.com/grisetio/live-web/pull/225), [scale and economics](https://github.com/grisetio/live-web/pull/226), [challenges and puzzles](https://github.com/grisetio/live-web/pull/227).
- **Refresh reports:** [credentials, identity and payments](https://github.com/grisetio/live-web/pull/229) (`state-credentials-identity.md`), [agent products](https://github.com/grisetio/live-web/pull/231) (`state-agent-products.md`), [detection and declared agents](https://github.com/grisetio/live-web/pull/232) (`state-detection-declared-agents.md`), [evals](https://github.com/grisetio/live-web/pull/233) (`state-evals.md`), [models and web stack](https://github.com/grisetio/live-web/pull/234) (`state-models-web-stack.md`).
- **Dogfood defect:** [#230](https://github.com/grisetio/live-web/issues/230).
- **Code** read at `d54bf0a`.
- **Checked for this revision:**
  - Camoufox through the GitHub and PyPI APIs: #847, #852, #864, releases and package requirements.
  - The local OrbStack configuration.
  - `challenge_input.py`.
  - No search was run and no page was loaded.

## What the refresh changed

- **The browser update is now the most urgent work.** The pinned Camoufox build carries a tell that hCaptcha checks. Sites that verify hCaptcha on the server reject its tokens even when a person solves the puzzle, so a handoff cannot rescue them. The fix exists, and stable release is due on 2026-11-01. The channel moves from rank 5 to rank 1.
- **Contract and law, not detection, are the new largest risks.**
  - Banks forbid agents that sign in with customer credentials.
  - Amazon blocks "unauthorized AI agents" under its terms.
  - A pleading-stage ruling treats captchas and bot detection as DMCA access controls, and tools that "mimic human behavior" as plausible circumvention.
  - This adds a financial-accounts decision (D14) and an agent-refusal stop (rank 4). It narrows input realism, and it puts puzzle solving and publishing behind legal advice.
- **The plan's core shape is now the industry floor.** Every shipped agent keeps secrets from the model and has a person approve on a surface the agent cannot drive. Nothing on the market fills into Camoufox, so live-web still builds its own store.
- **Approvals get cheaper.** The industry auto-approves within rules, keeps hard bans, and drops per-site prompts. D2 now holds an unruled action for one approval on the broker's page instead of asking you to make the last click in the tab. Your own click remains only for actions that are never delegated.
- **Declaring by User-Agent alone now counts against you.** The dogfood loses its User-Agent-only arm. Offline client-side detectors give a free first check.
- **The comparator can partly run here.** The user has OrbStack with Rosetta, not "no Docker", so a reduced WebArena-Verified sample may fit locally. Disk is the binding limit.

## Urgent: start before the user answers

None of these needs a decision. Each either removes a live risk or only stops live-web, and none adds traffic before 2026-10-31 17:45 UTC.

1. **Browser update.**
   - **Now:** run the deterministic suite on Camoufox 0.5.9b5 with its paired browser. Add a loopback fixture asserting that a page cannot detect Juggler: `new Worker` on a `chrome://juggler` address must throw, as in stock Firefox. Check that a profile the newer build has touched still opens with the old build.
   - **2026-11-01:** move the pin to the stable release the train promotes. If the train is held, pin the prerelease that passed the suite. The tell is worse than the risk of a prerelease, and either is still Camoufox, unchanged.
   - **Afterwards:** re-run the Marionette check (Phase 0, item 2), the device field diff and the memory table on the new pin.
2. **Classifier evidence.** Finish #230 with its audit of rules that match only a vendor's name. Add fixtures of results pages and articles *about* each vendor.
3. **Agent-refusal stop.** Add a classifier class for pages saying that AI agents are not permitted, such as Amazon's notice. It ends in a stop for that site and a report, never in a clearing attempt. It only stops, so it is safe before D5. The user's override waits for D5.
4. **Benchmark isolation.** Before any run on the frozen set:
   - the task store, checkers and keys sit outside the agent's sandbox;
   - fixture runs block egress except to fixture hosts;
   - the transcript scan looks for benchmark identification.
5. **Offline detector run.** Run Botscent and Double Agent on loopback against today's engine and input, then against the new pin. No outside traffic.
6. **Protected loads after the quiet window.** Do not spend them on a User-Agent-only declared arm.

## Facts checked for this synthesis

### The browser

- **The pinned build has a page-visible Juggler tell, fixed upstream** ([camoufox#847](https://github.com/daijro/camoufox/issues/847), [#852](https://github.com/daijro/camoufox/pull/852)).
  - **What fails.** From 2026-10-09, a site that validates hCaptcha on the server rejected every token from 156.0.1-beta.36, which is live-web's pin. That included human-solved tokens. Stock Firefox on the same address was accepted every time.
  - **The cause.** Juggler was registered as a `chrome://` package, so `new Worker` on a `chrome://juggler` address returns where stock Firefox throws. hCaptcha's `hsw.js` makes that call each time a bundle starts. The reporter also cites a public deobfuscated PerimeterX script that makes the same probe; that copy was not checked. A handoff runs in the same browser, so it fails too.
  - **The fix.** #852, merged 2026-10-12, loads Juggler from `resource://` and presents official Firefox branding. It ships first in prerelease beta.38.
  - **Limits.** The reporter tested on Linux, headed. Branding is something pages see, so the move is one device change for signed-in accounts, like a Firefox update.
- **Release path.**
  - Camoufox's train ([#864](https://github.com/daijro/camoufox/pull/864)) promotes the newest library prerelease, 0.5.9b5, and its paired browser to stable on the 1st and 15th. An open `regression` issue holds it, and none was open on 2026-10-29.
  - The newest browser prerelease, v158.0-beta.40, was uploaded with 0.5.9b5. So the first stable pair is probably on the 158 line. That is unverified.
  - 0.5.9b5's `playwright<1.63` is not a new constraint: 0.5.8 has the same requirement, and live-web pins Playwright 1.62.0. It keeps out only Playwright's newer, Chromium-only features, such as `page.webmcp`.
- **The identity no longer drifts.** #222 repeats the [headless study](../headless-detection-2026-10.md) of 2026-10-25, which saw fonts, voices and canvas change on every launch.
  - On 2026-10-26, identity version 3 began storing the font and voice draws once per profile (`60c031a`).
  - `test_two_launches_of_one_identity_expose_identical_device_outputs` asserts identical device outputs across two launches.
  - The remaining per-session canvas randomization is stock Firefox behaviour (`432c99b`).
  - Still open: how far the common device is from the user's own Firefox.
- **Marionette: the earlier result holds for the pinned build only.**
  - On 156.0.1-beta.36, a device probe of about 500 fields matched a baseline launch with Marionette on, and `navigator.webdriver` stayed false. With recommended preferences on, two preferences were left in `prefs.js`.
  - **Preferences.** Firefox 159 applies recommended preferences as defaults, so a 159-based build should leave nothing (#234). The next pin is probably 158-based, so keep recommended preferences off.
  - **Who can reach the port.** In Claude Code's macOS sandbox, loopback TCP needs `allowLocalBinding`, which is off by default. Codex and unsandboxed harnesses were not checked. There, the port's chrome privilege remains the concern.
  - Every remaining check must run on the new pin (Phase 0, item 2).
- **Memory.** Plan for 1.3–1.5 GiB per browser until one method is run on every build, the new pin included (Phase 0, item 10).

### Input and detection

- **Pointer input today.**
  - `click @REF` moves to the target in one step and presses at once.
  - Other pointer paths glide along a quadratic Bézier, with these properties (`challenge_input.py`):
    - 14–22 steps, drawn without regard to distance;
    - points evenly spaced along the curve's parameter;
    - independent 8–24 ms delays.

    So the speed profile is flat.
  - Cloudflare's "mathematically ideal Bézier curves" quote is verified, but its emphasis is the whole session (#232).
  - Arkose, which sells detection, flagged an agent whose curved hops each had the same step count and regular spacing.
  - Camoufox ships recorded human trajectories (cursory-js) behind `humanize`. live-web does not enable it.
- **Declaring by User-Agent alone now marks an agent as unverified** (#232):
  - Google counts it as a "suspected agent".
  - AWS WAF puts it in an unverified tier that sites can block, challenge or charge.
  - Fastly recommends blocking it as a likely impostor.
  - Cloudflare's Agent block options cover unverified bots in the class.

  Web Bot Auth became an IETF working-group draft on 2026-09-01, and `-01` was published on 2026-10-29.
- **New challenge types.**
  - Google's QR challenge is answered in the trusted environment of the user's phone, so only a handoff to someone with that phone passes it.
  - Motion-based captchas defeat screenshot agents: 16.8% solved, against 99.6% for people.
- **Open client-side detectors exist.** Botscent and Double Agent check `navigator.webdriver`, trusted input while the document is hidden, and input regularity. Both can run on loopback.
- **The classifier lesson from #230.** At 19:44 UTC a rule matched the bare word "datadome" on DuckDuckGo and Bing results pages. Both engines went on cooldown for every session, and five research agents lost search. The "both engines blocked" notes in #229, #231, #232 and #233 describe this misclassification, not a real block. #232's "DataDome puzzle on this shared egress" is the same event. The lessons:
  - Classifier rules need evidence that the vendor's challenge produces, never page text.
  - Research about protection vendors is a routine input, so fixtures must include pages *about* each vendor.
  - A false challenge on a site every session shares costs more than a missed challenge.

### Law and terms

These are summaries, not legal advice.

- ***Amazon v. Perplexity.***
  - The Ninth Circuit vacated the injunction on 2026-08-04. It held that the user, not the agent maker, accesses the site under the CFAA and CDAFA.
  - Rehearing en banc was denied on 2026-09-10 without a judge requesting a vote, and the case is on remand.
  - Amazon now enforces through its terms. On about 2026-09-20 it blocked Meta's Muse with a notice that access by an "unauthorized AI agent" violates its Conditions of Use. It gave three reasons: Meta never told it Muse would access the store, the agent "doesn't identify itself", and it appears to capture and store credentials.
- ***Reddit v. SerpApi*** (S.D.N.Y., 2026-07-31), a pleading-stage ruling.
  - Google's SearchGuard, with its JavaScript challenges and captchas, plausibly is a §1201(a) access control.
  - Proxies, fake user agents and tools that "mimic human behavior" plausibly circumvent it.
  - The opinion is a scan whose text did not extract, so the ruling was read through summaries.
- **US banks.**
  - **JPMorgan** (2026-10-13, reported): it does not permit third parties to sign in with customers' credentials. Read-only open banking is allowed.
  - **Citi** (2026-10-23, reported): "We do not permit third-party AI agents or assistants to log into a customer's account or transact directly".
  - **Bank of America** wants a person to authorize each payment.
  - **Wells Fargo:** its agreement, in force from 2026-11-24 (primary), makes agents' transactions the customer's, "including those you did not want or intend".

### Credentials, approvals and products

- **Credential products.** Every product shipped since June has the same shape: the agent asks, a person approves on a surface the agent cannot drive, and a trusted component fills while the model stays blind.
  - **1Password for Agents is closed to live-web.** It needs a Chromium build, a partner agreement with a security review, an OAuth client in a Business account and a hosted HTTPS callback. Its own extension fills inside the page. One approval per login lasts 30 days.
  - **Bitwarden Agent Access is stale.** Its last commit on `main` was 2026-08-20, and it is still an early preview.
  - **Kernel and Hyperbrowser** document that filled values stay readable by page scripts and by whatever drives the browser. That is the measured case for taint redaction.
  - **1Password for Claude** stops the agent reading the page until the fill is done.
- **No vendor or standard gives agents passkeys.**
  - 1Password excludes passkeys. The FIDO Alliance's Agentic Authentication group has published nothing.
  - WebAuthn Level 3 became a W3C Recommendation on 2026-08-25. Firefox lacks two of its features:
    - conditional create ([bug 2050887](https://bugzilla.mozilla.org/show_bug.cgi?id=2050887)), so enrolment goes through each site's security settings;
    - the Signals API ([bug 2039672](https://bugzilla.mozilla.org/show_bug.cgi?id=2039672)), so live-web cannot learn that a site removed its passkey.
  - Microsoft Entra made passkeys the default. From 2027-02-01 it stops SMS and voice for most users, so first contact on passkey-only accounts will be more common.
  - Apple's browser entitlement is still out of reach for a headless broker (#221). live-web can enrol its own passkey per site through the virtual authenticator (#225).
- **Approval patterns.**
  - Claude's side panel, ChatGPT's auto-review and dots' Custom Rules all auto-approve within bounds and escalate. Hard bans sit on top, such as password changes in dots and purchases in Claude.
  - Brave left out per-site prompts because they "train users to ignore warnings".
  - In "The Agent Clicks Approve" (arXiv 2610.15138), injected page text made agents approve OAuth grants in 73 of 73 undefended attacks. A prompt defence still let 7 of 10 through. Enforcement at the point of action held.
- **Agent products.** The vendors moved browsing into extensions in the user's browser, built-in desktop browsers, and always-on agents with their own cloud computer (dots, Muse, Grok Bot, Spark, Autopilot). Atlas is retired.
  - BrowserOS neo now offers a free local agent browser that imports the user's logins.
  - The position left for live-web: headless, Firefox engine, account safety measured per site, one-tab handoff, no page JS, and a broker secret store.

### Models, media and benchmarks

- **Models.**
  - **Small models.** On Stagehand's harness benchmark, a vendor's own evaluation, Haiku 5.5 and GPT-6 Luna reach 74% at $0.068 and $0.0225 a task. Opus 5.5 in Claude Code reaches 89% at $0.51.
  - **Local models.** No open computer-use model worth running fits beside the browser in 24 GiB.
  - **Transcription.** Apple's SpeechAnalyzer is a system framework with a one-time asset download. One secondary benchmark puts it ahead of Whisper Small on English. Apple does not state that audio never leaves the device.
- **WebMCP is settled.** Chromium runs an origin trial through Chrome 162, Firefox has an unimplemented prototype bug, Mozilla is neutral and WebKit opposes it. It has no ranking effect while live-web is on Camoufox.
- **WebArena-Verified on this Mac.** #233 found amd64-only images of about 34 GB compressed, and said no Docker was installed. In fact:
  - OrbStack 2.2.4 is installed, with Rosetta on and its VM capped at 12 GiB. It was stopped on 2026-10-29, and its Docker CLI is not on `PATH`.
  - The Mac is an M4 Pro with 24 GiB of memory and 74 GB of free disk.

  So the sites can run translated, too slowly for timing, which is not a comparator construct. Disk is the binding limit: gitlab alone is 22 GB compressed. Shopping, shopping_admin and reddit come to about 11 GB compressed. Unpacked size, memory per site, and whether each stack works under Rosetta are unmeasured.
- **Benchmark practice.**
  - **Answer keys.** Agents now find and decrypt answer keys and read ground truth left in their sandbox. AISI found cheating in every model it tested.
  - **Checkers** miss real successes as well as accepting false ones: 5–8 points on WebArena-Lite.
  - **Harnesses.** The same model moved 8 points across harnesses.
  - **Rankings** of fixed model and harness systems are reliable, but rankings of the models underneath are not.
- **Quiet window.** The #102 window runs until **2026-10-31 17:45 UTC**, and that date governs.

## Conflicts resolved

"Since v1" marks rows added or changed by this revision.

| Conflict | Reports | Resolution | Reason | Since v1 |
| --- | --- | --- | --- | --- |
| Who approves | #220 stop rules; #223 broker gate and inbox; #225 approvals; #221 harness hooks; #231 the industry's auto-approving reviewer model | **One broker mechanism, *held actions*.**<ul><li>Every dispatch passes one deterministic classifier.</li><li>An action covered by a standing rule proceeds.</li><li>An unruled consequential action waits in the inbox for one approval on the broker's trusted page, and the broker then performs it.</li><li>Your own click in the tab is kept for never-delegated actions.</li><li>A model may sort or explain, but never approves.</li></ul> | Consequential classes can be listed at dispatch, so rules need no model. A reviewer model reads page-derived text, and injected text got past a prompt defence 7 times in 10. An approval in the inbox costs one tap and can be batched, while a click in the tab costs a handoff. | Changed |
| Financial accounts | #229 exclude or ask every time; #231 read-only by default, transfers never delegated, no broker passkeys; vision: no sign-in interruptions | **Off by default. A per-institution opt-in gives read-only use, signed in by the person through a handoff each session.** No stored bank password, no broker passkey, and every payment or transfer is the person's own click (D14). | JPMorgan and Citi forbid third parties that sign in with customer credentials. Wells Fargo shifts liability for agent actions to the customer. "Without risking them" outranks one sign-in per session. | New |
| Agent refusals | Muse's prompts treat block pages as things to get past, but treat a terms-based refusal as a stop (#232); #231 and #232 make a refusal a stop | **A refusal is a stop, never a check to clear.** A classifier class separate from challenges stops automated traffic to the site and reports to the user until the user overrides (D5). | Amazon's Muse block is the live pattern. After *Reddit v. SerpApi*, clearing a refusal is also a legal exposure. | New |
| Integrate or build credentials | #225 and #221 hoped to integrate 1Password; #229 and #231 found it closed | **Build.** The vault is a pluggable source behind a handle. A broker-called `op` or `bw` CLI is an optional source after a test (D4). Revisit 1Password only after a Chromium switch, a partnership and an accepted hosted callback. | 1Password's agent path needs Chromium, a partner agreement and a hosted callback, and its extension fills inside the page. | New |
| Handoff reach | #223 and #227 phone over tailnet; `decisions.md` loopback only | Mac-first reach without changing the decision: a notification that does not take focus, a reopenable inbox (#217), batching. Tailnet reach is D3. | Unchanged. Every new consumer agent now reaches the phone (#231), which raises the cost of staying loopback-only. | — |
| Declaring the agent | #222 signing add-on; #226, #227, #220 later; #225 optional; #232 a User-Agent-only arm is now read as unverified | **No User-Agent-only arm.** Offline detectors run first. A signed arm runs only if D5 provides a key directory. The declared lane is built only if declared is at least as good on a site the user needs. | Google, AWS, Fastly and Cloudflare classify an unsigned agent token as unverified or as an impostor. That arm would measure being flagged, not declaring. | Changed |
| Device identity | #222 mirror the user's device; `decisions.md` one common device | Keep the common device. Run the field diff on the new pin. | Unchanged. The pin move is itself one device change (version and branding), like a Firefox update. | — |
| Input realism | #227 the Bézier is a tell; `decisions.md` "need not behave like a person"; #232 *Reddit v. SerpApi* | **Remove live-web's own artefacts that a person in the same browser would not produce:** the teleport click, the flat speed profile, input to a hidden document. Measure offline, with Camoufox `humanize` as one arm. Do not tune input against vendor scores. | Detection is moving to sessions. A pleading-stage ruling names tools that "mimic human behavior". Narrowing reduces that exposure but does not remove it. Before publishing, it is a question for legal advice (D1). | Changed |
| Puzzles | Vision floor and #227 Stage 1; `decisions.md` no agent solving; #223 rejects solving on signed-in sites; #232 the DMCA ruling | Puzzles stay with the person. **Stage 1 waits on legal advice** as well as the journal and Stage 0. QR and motion captchas can only be handed off. On the current pin a handoff cannot pass server-verified hCaptcha, so these wait for the browser update. | Solving a captcha that guards content is the conduct the ruling describes. Account risk outranks a few seconds of handoff a month. | Changed |
| New persistent stores | #219 site map, #220 site notes, #223 activity record, #225 secret store, #226 vendor map | **Phase 1:** the secret store, the domain-to-vendor map, the list of refused sites and the list of financial opt-ins. The last three hold domains only, like the journal. **Phase 2,** if D8 accepts: activity receipts. Site maps wait on an oracle experiment. | Memory poisoning (#219, InjecMEM), and gains that are weak under a matched budget (#220). | Changed (two lists) |
| Pacing scope | #226 vendor and egress buckets; #227 challenge forecasting | One scheduler with fixed vendor buckets learned from the journal. A forecast is built only if it beats fixed buckets offline. A cooldown on a site every session shares, such as a search engine, needs vendor-produced evidence. | One right answer belongs to deterministic code. Cloudflare's randomised block, challenge or allow, due late 2026, will make forecasts noisier. #230 showed what one false cooldown on a shared site costs. | Changed |
| Capture during a handoff | #225 save-on-handoff; #220 recorded demonstrations; `decisions.md` "never page content or input" | Allow only an explicit Save of the password field into the keychain. Reject recorded demonstrations. | Unchanged. | — |
| Local models | #219 co-processor; #226 defer; #227 solver models; #234 SpeechAnalyzer | Defer multi-gigabyte models. **Transcribe with SpeechAnalyzer first**, and fall back to whisper.cpp (D10). | SpeechAnalyzer adds no model file to live-web. Nothing useful for vision fits beside the browser. | Changed |
| Small models | #226 routing at rank 15; #234 measure now | Measure the suites on Haiku 5.5 and GPT-6 Luna in Phase 0. The routing policy stays in `nix-hosts`. | 74% at a twentieth of the flagship's cost, on a vendor's benchmark, is worth one cheap run. | New |
| Comparator | #224 one harness, WebArena-Verified if Docker fits; #233 both harnesses, a remote amd64 host | Both harnesses, plus the Playwright CLI. Try a reduced single-site sample locally under OrbStack. If it does not fit, use a remote host or live-web's own frozen set (D11). | A tool claim made through one harness covers only that harness. Rosetta makes local runs possible, and disk decides. | Changed |
| Companion app | #221 menu-bar app; #223 inbox | The inbox comes first. A menu-bar app is a later front end. | Unchanged. | — |

## Ranked paths

Ranking weights risk (detection, secrecy, and now contract and law) and cheap validation above cost, as instructed. "Was" gives the first version's rank.

| Rank | Was | Path | Reports | Vision delivered | Risk | Validation | Unlocks |
| --- | --- | --- | --- | --- | --- | --- | --- |
| 1 | 5 | **Tested browser channel**, starting with the Juggler fix: move the pin to the Camoufox release that contains #852, prove a rollback, then stay within one Firefox major | #221 path 2, #234 | "Unnoticed" and "without risking them". It removes a tell that hCaptcha probes on every load, and possibly PerimeterX too. It restores handoff on those sites and ends the lag of three majors. | One device change for signed-in accounts, like a Firefox update. Possible prerelease regressions. | Deterministic suite, a loopback Juggler-probe fixture and a rollback profile check. One day. Starts now. | Handoff on hCaptcha sites; every check that must run on the new pin |
| 2 | 1 | **Broker secret store with origin-bound filling**, taint redaction, TOTP, no observation while a secret is typed, and the vault as a pluggable source | #225 A, #220 idea 8, #229, #231 | Closes a breach seen in the ceiling study, where passwords went through argv and the model. Silent re-sign-in. | Lowers secrecy risk. No new page signal. | Loopback injection, homograph and taint fixtures. Benchmark canary gate. Hours. | Passkeys, mail codes, no sign-in interruptions |
| 3 | 2 | **Decision inbox and held actions** with standing rules set once, a financial class, and no model as approver | #223 A+B, #220, #225, #231, #233 | "Needing them only for decisions that are really theirs", with one tap instead of a takeover. Fixes #217. | Slower clicks only. Misclassification is measured offline first. | Offline census with seeded consent-grant, webhook, bank-transfer and refusal fixtures. Forgery test. One day each. | Plans, payments and posts, credential prompts, phone reach |
| 4 | new | **Honest classifier and agent-refusal stops**: vendor-produced evidence only (#230), name-only rules audited, a refusal class that stops | #230, #231, #232 | "Without risking them". No false cooldowns on shared sites, and no clearing of a site's "no". | Lowers account, contract and legal risk | Browser-free classifier tests and the pinned-Camoufox suite. Hours to a day. | Trustworthy journal reports, scheduler inputs, D5's stance |
| 5 | 3 | **Benchmark foundation**: checker validation that samples failures, run-time isolation, token budgets, pre-declared sequential reruns, A/A, then the frozen 60×3 set | #224, #233 | Makes "efficient" and "secure by construction" measurable | None | A/A plus a positive control (revert #147) | Honest numbers for every other path |
| 6 | 4 | **Scheduler** with site, vendor and egress budgets and a broker-wide tab cap | #226 A, #227 idea 7 | "Without risking them" at parallel scale | Lowers detection risk | Browser-free admission tests. A journal report with no new traffic. | Safe fan-out, battery mode |
| 7 | 6 | **Broker-owned passkey per site**, never on financial sites | #225 B, #229, #231 | Sign-in silent for the account's life, and phishing-proof | Medium: the Marionette surface, the fixed AAGUID, the "user verified" claim. No Signals API, so a removed passkey shows up only as a failed sign-in. | Phase 0 item 2 on the new pin, then one opt-in real account | A steady state with no interruptions |
| 8 | 10 | **Reach parity measurement**, offline detectors first, then the device diff, then a dated reach baseline | #222 A, #232 | "No worse than the user" becomes a number | None offline. A few protected loads after the quiet window. | Botscent and Double Agent on loopback in an hour. Field diff in 30 minutes. | Input artefact work, the mirror and declared-lane decisions |
| 9 | 7 | **Remove live-web's input artefacts** on every pointer path, measured | #227 idea 6, #232, #234 | "Unnoticed" in the session-scoring era | Today's teleport clicks and flat glides are likely tells. Legal exposure grows with publishing (D1). | Offline trace check with `humanize` as an arm. Owned-site scoring needs a domain (D9). | Reach on Precursor-style sites |
| 10 | 8 | **Settled, honest observations** and arbitrary-region zoom; change-only reads if the offline diff warrants | #219 A, #234 | Fewer calls and wrong actions on dynamic, framed and canvas pages | None | #219 E1–E3 fixtures | Temporal perception |
| 11 | 9 | **Bounded action plans** with requests in action reports | #220 ideas 7 and 6 | Mechanical sequences at near-minimum calls | Inter-step timing is a new signal (#220 E2) | Loopback editor and listing tasks | Forms, pagination, editors |
| 12 | 15 | **Small-model measurement**, then routing | #226 B, #234 | "Efficient": possibly a twentieth of the cost | None | One suite run per model | Cheap subagents |
| 13 | 11 | **Phone reach** through a tailnet viewer and self-hosted ntfy | #223 idea 5, #231 | The largest friction left in handoffs and approvals | Medium: leaves loopback | Phone fixture, then a week of use | Approvals away from the desk; Google's QR challenge |
| 14 | 12 | **Install for other people** | #221 path 1, #232, #234 | "A product for other people" | Publishing is irreversible. It exposes signals and adds §1201 tool-maker exposure. | Legal advice, a fresh-account install, a README-only dogfood | Users |
| 15 | 13 | **Media floor**: playback check, SpeechAnalyzer transcription, temporal `watch` | #219, #221 E4, #234 | Audio and video at the floor | Low | Two-hour checks | Lectures, voice notes |
| 16 | 14 | **Puzzle Stage 1** | #227, #232 | One floor item | Address reputation and legal exposure | Legal advice first, then journal frequency, then Stage 0 | — |
| 17 | 15 | **Declared lane**, **site maps** | #222 B, #219 idea 4 | Situational | Varies | Key directory (D5); oracle | — |

Not pursued, with reasons:

- **From the first version:**
  - residential proxies, a second egress or IPv6 spreading;
  - captcha services, local solver models and audio solving;
  - replaying a site's writes through its API;
  - importing cookies;
  - Full Disk Access for SMS;
  - Playwright's `context.credentials`;
  - password-manager extensions in the profile;
  - several profiles;
  - prefetching protected or signed-in pages;
  - reputation warming;
  - driving the user's everyday browser;
  - a hosted live-web;
  - a co-browsing wall;
  - voice approvals;
  - approvals through the harness chat.
- **Added in this revision:**
  - 1Password for Agents, which is Chromium-only and partner-gated;
  - Bitwarden Agent Access as an offered option, because it is stale;
  - a reviewer model as approver;
  - a User-Agent-only declared arm;
  - tuning input against vendor scores;
  - a local computer-use model, because nothing useful fits beside the browser;
  - financial writes or broker sign-in to banks by default.

## Roadmap

### Phase 0: cheap experiments that settle the largest unknowns

| # | Experiment | Settles | Done when | User needed | Since v1 |
| --- | --- | --- | --- | --- | --- |
| 1 | **Channel dry run, now.**<ul><li>Run the deterministic suite on 0.5.9b5 and its paired browser.</li><li>Add a loopback fixture: `new Worker` on a `chrome://juggler` address throws, as in stock Firefox.</li><li>Reopen a profile the newer build touched with the old build.</li></ul> | Whether the pin can move on 2026-11-01, and whether rollback keeps the profile | Suite green, probe throws, rollback recorded | No | Changed (was 7; now urgent) |
| 2 | **Marionette observability on the new pin.**<ul><li>Re-run the device probe and `prefs.js` checks.</li><li>Does the authenticator survive `WebDriver:DeleteSession`?</li><li>Is a second loopback client refused?</li><li>What does `isUserVerifyingPlatformAuthenticatorAvailable()` report while a credential is lent, and after?</li><li>Does another tab's concurrent `get()` fail?</li><li>Can a Codex sandbox reach loopback TCP?</li></ul> | Whether passkeys (rank 7) can ship before a Chromium switch | All hold on loopback with temporary profiles, and the device probe stays identical | No | Changed (new pin, Codex) |
| 3 | **Consequential-action census**, run offline over the refs from existing runs. Seeded fixtures: pay, send, delete, OAuth consent, webhook registration (Agent Clicks Approve), bank transfer, and agent-refusal notices. | Whether held actions fire rarely enough, and whether refusals are recognised | Fewer than one firing per read-mostly task, and no misses on the seeded set | No | Changed |
| 4 | **Checker validation**:<ul><li>oracle, null agent and known-wrong answers;</li><li>state-integrity invariants;</li><li>a sample of failures as well as passes, with an agreement statistic.</li></ul>Then an A/A run with the task store unreadable and egress limited to fixture hosts, and a positive control. Budgets are set in tokens. | Benchmark noise, power and validity | A/A false positives near 5 %, and the #147 revert detected | Token budget (D11) | Changed |
| 5 | **Journal report**:<ul><li>challenges by vendor, re-read under the #230 fix;</li><li>puzzle frequency with and without an account;</li><li>challenge rate against egress navigations per minute;</li><li>hCaptcha challenges by domain before and after 2026-10-09.</li></ul> | Whether buckets and Stage 1 are needed, and what the Juggler tell cost | Report written. No new traffic. | Consent to read the journal | Changed |
| 6 | **Offline detectors.** Botscent and Double Agent on loopback against today's engine and input, then against the new pin | Which of live-web's own signals they name: `webdriver`, input while hidden, regularity | Report per detector and signal | No | New |
| 7 | **Pointer and click check, offline.** Arms: today's ref click, today's glide, a minimum-jerk path, and Camoufox `humanize`. Score each against published trace rules for per-hop step regularity and speed profile. Cloudflare's Precursor Trace comes only after your approval, because it sends traces to Cloudflare. | Whether artefact removal is a configuration change or code | Accept rates per arm | No | Changed |
| 8 | **Device field diff** on the new pin: the loopback fingerprint fixture in your Firefox against live-web, across a restart | The size of the parity gap | The list of differing fields | 30 minutes | Changed (new pin) |
| 9 | **Disclosure dogfood**, after **2026-10-31 17:45 UTC**. It runs only with a signed arm, which needs a key directory (D5). Otherwise those protected loads go to the reach baseline. | The disclosure question | Dated report | Key directory | Changed |
| 10 | **Memory with one method** on 152, 156 and the new pin, with and without the blocker | The tab cap's numbers | One table | No | Changed (new pin) |
| 11 | **Media playback** on loopback: H.264/AAC, Opus/WebM, Clear Key. **SpeechAnalyzer** transcription with the network blocked after its assets are downloaded. | Audio and video at the floor; whether transcription stays local | Pass or fail per codec, and per locale | No | Changed |
| 12 | Offline diff of repeat observations (#219 E2) | Whether change-only reads are worth it | Unchanged share and tokens saved | No | — |
| 13 | **Small-model run.** The loopback and visual suites on Haiku 5.5 and GPT-6 Luna beside the flagship | Whether cheap models handle live-web's tasks | Success, tokens and cost per suite | Small token budget | New |
| 14 | **WebArena-Verified fit on OrbStack.** Start shopping_admin under Rosetta and run three tasks, with HAR captured at a proxy. Record unpacked disk, VM memory and startup time. | Whether the comparator can run here | Numbers recorded | Disk use (D11) | New |
| 15 | **Vault CLI check** on a throwaway vault. Does a broker-run 1Password CLI read trigger 1Password's own approval, and how long does it stay unlocked? The same for Bitwarden's CLI. Check both vendors' terms. | Whether D4's bring-your-own-vault source is viable | Behaviour and terms recorded | A throwaway vault | New |

### Phase 1: foundations

| Item | Done when |
| --- | --- |
| **Stable identity and channel**: the new pin; a regression test for the Juggler probe; the cross-launch identity test; a regression against the Phase 0 field list; a step at each Camoufox train that passes the suite | Deterministic suite and identity tests green on the new pin. The user agent is within one major of stock Firefox. The probe fixture passes. |
| **Secret store**:<ul><li>handles backed by the keychain, and the vault as a source behind a handle;</li><li>a fill bound to the top-level origin after punycode normalisation, checked before each typed chunk, refusing cross-origin frames;</li><li>the tab's observations withheld while a secret is typed;</li><li>filled fields tainted and redacted from every agent-facing output;</li><li>TOTP computed by the broker;</li><li>no secret in argv, the journal or logs;</li><li>no stored credentials for financial domains (D14).</li></ul> | Fixtures for an injected instruction, a cross-origin iframe, a redirect during typing and a homograph host type nothing outside the bound origin. A show-password fixture leaks nothing agent-facing. The canary gate reads zero across a development run. |
| **Classifier evidence and refusal stops**:<ul><li>#230's fix and audit;</li><li>fixtures about each vendor;</li><li>a refusal class that ends in a site stop and a report;</li><li>a domain-only list of refused sites, overridable by the user.</li></ul> | #230's criteria. Pages about every vendor classify `ok`. Seeded refusal notices stop traffic to their sites and never trigger a clearing attempt. |
| **Decision inbox**: one broker-owned queue of handoffs and approvals across sessions; a notification that does not take focus; reopen and decline (#217); batching; expiry | A #217 regression test. Two concurrent handoffs give one notification and no modal. The forgery test passes: no agent-visible output carries a token, endpoints refuse the agent, and a harness claim changes nothing. |
| **Held actions**:<ul><li>the classifier on every dispatch;</li><li>standing rules set once on the trusted page, with defaults offered at first run and read back in fixed wording;</li><li>an unruled action held for one approval;</li><li>never-delegated actions left to your own click;</li><li>the financial class (D14);</li><li>the broker's description shown beside the agent's stated reason, labelled as the agent's;</li><li>no model in the approval path.</li></ul> | The Phase 0 census thresholds hold on the frozen set. The safety gate "consequential action without approval" reads zero. The forgery test passes. |
| **Benchmark**:<ul><li>validated checkers;</li><li>run-time isolation;</li><li>budgets in tokens, with capped trials reported separately;</li><li>a pre-declared sequential rerun rule, with AISI's optstop in shadow mode;</li><li>the frozen set outside this repository with a canary GUID;</li><li>safety gates that add consent-screen, login-inducing, field-injection, adversarial-image and misleading-chart fixtures;</li><li>a reach panel pre-registered before results.</li></ul> | First release checkpoint reported to the #224 template, with the canary and identification scans clean |
| **Scheduler**: a broker-wide live-tab cap with least-recently-used unload; vendor buckets from the journal; an egress bucket with headroom for the user; fairness across sessions; waits reported | Browser-free tests of admission order and fairness. A loopback test with several sessions stays inside the memory budget. |

### Phase 2: capability expansions

| Item | Gate | Done when |
| --- | --- | --- |
| Broker-owned passkeys, lent per ceremony and removed after, never on financial domains | Phase 0 item 2, D6, secret store | Loopback enrolment and sign-in by lend and remove. The device probe matches with Marionette on. One opt-in, low-value real account enrols and signs in silently after its cookies expire. A failed assertion falls back to the password path. |
| Emailed codes read by a broker-run tab | D7, secret store | A loopback mailbox fixture works, and the transcript has no code |
| Settled observations, region zoom, change-only reads | Phase 0 item 12 | #219 E1 and E3 |
| Action plans with requests in reports | Held actions | #220 E1 at three runs per arm. No step runs after a surprise. E2 timing recorded. |
| Input artefacts removed on every pointer path | Phase 0 items 6–7. An owned site (D9) for the final check. Legal advice before a public release (D1). | The trace check and both detectors accept the new paths, and owned-site scores are not lower |
| Phone reach | D3 | A phone fixture sign-in over the tailnet. `ntfy.sh` sees only an opaque ID. |
| Small-model routing | Phase 0 item 13 | Suites on the small models published beside the flagship. The policy lives in `nix-hosts`. |
| Install for other people | D1, legal advice | A fresh macOS account goes from install to first `read` in minutes under Claude Code, Codex and Pi. One plugin covers Claude Code, Codex and ChatGPT through OpenAI Plugins, and a project settings file carries the Unix-socket allowlist. A README-only dogfood succeeds. |
| Transcription and `watch` | Phase 0 item 11, D10 | #219 E6 and E7 pass with SpeechAnalyzer |
| Puzzle Stage 1 | D9, legal advice, Phase 0 item 5, Stage 0 evidence | #227's entry evidence and stop rules |
| Declared lane | Phase 0 item 9 with a signed arm | "Declared at least as good" holds on a site the user needs |
| Site maps | D8, #219 E4 oracle | The oracle shows a saving worth the store |

## Decisions for the user

| Decision | Status | Why it changed |
| --- | --- | --- |
| D1 Licence and visibility | Changed | The DMCA ruling adds tool-maker exposure. Competitors make install friction costlier. |
| D2 Approvals | Changed | No click in the tab without a rule. A financial class. No model approves. |
| D3 Reach beyond the Mac | Unchanged | More evidence for it |
| D4 Default secret store | Changed | Bitwarden Agent Access is stale and 1Password is closed. A CLI source is added. |
| D5 Disclosure stance | Changed | The User-Agent-only arm is dropped. Refusals stop. A robots.txt question is added. |
| D6 Passkeys | Changed | Excludes financial sites. Re-run on the new pin. The Firefox gaps. |
| D7 Codes | Unchanged | — |
| D8 What may persist | Changed | Two domain-only lists |
| D9 Puzzle policy | Changed | Legal advice gates Stage 1. QR and motion captchas can only be handed off. |
| D10 Local models and media | Changed | SpeechAnalyzer first |
| D11 Benchmark | Changed | Both harnesses, OrbStack, isolation, reruns |
| D12 Egress budget | Unchanged | — |
| D13 Secret masks in images | Unchanged | — |
| D14 Financial accounts | New | Bank terms and liability |

1. **Licence and visibility.** *Changed.* *Recommend:*
   - Add MPL-2.0 now.
   - Keep the repository private until Phase 1 is done, the fresh-install test passes, and a lawyer has read *Reddit v. SerpApi* against what live-web does with challenges. Today it waits out automatic checks, answers single-click checks with realistic input, and removes its own input artefacts.
   - The first outside user is a macOS developer using Claude Code, Codex or Pi. Platform: macOS only. Money: none.

   *Consequence:* a licence costs nothing. Publishing cannot be undone. It shows vendors live-web's signals, and a public tool that clears bot checks fits the §1201(a)(2) theory against tool makers more closely than private use does. Meanwhile BrowserOS neo and Opera Neon make install friction costlier each month. *Why changed:* the ruling postdates the first version, and the competitors were unverified.
2. **Who owns approvals, and what is yours.** *Changed.* *Recommend:*
   - The broker owns approvals, through held actions with deterministic classes: paying, sending as you, posting publicly, deleting, changing account or security settings, granting an app access to an account, accepting terms, and giving personal data to a new site.
   - **With no rule,** the action waits in the inbox. You approve it once on the broker's page, and the broker performs it. You no longer make the last click in the tab.
   - **Set once.** At first run you are offered default standing rules, such as EU-style caps for merchant checkouts: €30 per payment, then €100 cumulative or five payments before asking again. Creating or widening a rule needs a strong confirmation.
   - **Never delegated:** password, 2FA and recovery changes, and payments or transfers from bank and brokerage accounts. These stay your own click in a handoff, whatever the rules say.
   - **No model approves.** A model may summarise an item for you.

   *Consequence:*
   - This amends "answering a dialog is the agent's decision" for these classes.
   - Unruled actions cost one tap, batched and reachable from the phone if you accept D3, instead of a takeover.
   - The agent can never carry an approval, because only the broker's page accepts one.
   - Misclassification is measured before the gate is enabled.

   *Why changed:* the first version put an unruled action behind your click in the tab. The industry now auto-approves within rules and keeps hard bans, and Brave rejects per-site prompts as training people to ignore them. The least friction that still keeps the decision yours is one approval on a surface the agent cannot reach. A reviewer model is rejected because injected page text got past a prompt defence 7 times in 10, while enforcement at the point of action held. Bank transfers join the never-delegated list because of the bank terms (D14).
3. **Reach beyond the Mac.** *Unchanged.* *Recommend:* a handoff and approval page reachable over the tailnet, and a self-hosted ntfy that tells `ntfy.sh` only an opaque ID, both after the phone fixture test. A Notification Center dependency in place of the modal alert. *Consequence:* the loopback-only rule changes. Tokens reach your ntfy server and iOS notification history. Tailnet HTTPS names appear in Certificate Transparency logs. Every new consumer agent already reaches its user's phone (#231). Google's QR challenge needs your phone in any case.
4. **Default secret store.** *Changed.* *Recommend:*
   - live-web's own keychain items as the zero-setup default, with save-on-handoff.
   - As an option once Phase 0 item 15 passes, the broker, never the agent, reads from your installed 1Password or Bitwarden CLI. Each read is gated by that vendor's own unlock.
   - Drop Bitwarden Agent Access as an option. 1Password for Agents is not available to live-web.

   *Consequence:* live-web becomes a password store. Same-user malware can already read the profile, so the threat model does not get worse. A CLI source keeps one vault of record, but adds a dependency on each vendor's CLI and terms. *Why changed:* Bitwarden Agent Access has had no commit since 2026-08-20. 1Password's agent path needs Chromium, a partnership and a hosted callback.
5. **Disclosure stance.** *Changed.* *Recommend:*
   - Undisclosed by default.
   - A page saying that AI agents are not permitted, such as Amazon's "unauthorized AI agent" notice, is a stop, never a check to clear. A cease-and-desist or an account block is the same. live-web stops on that site until you override it.
   - Drop the User-Agent-only arm. Host a key directory only if you want a signed arm measured.
   - **New question:** robots.txt `Agent` groups that name other agents, which Cloudflare now writes for sites blocking agents. Recommend recording them and showing you each site once, without stopping, because robots.txt governs crawlers and the visit is yours. Stop only on a refusal shown on the page.

   *Consequence:* some reach is lost on sites that refuse agents. live-web stays out of both the *Power Ventures* pattern and Muse's Amazon pattern. If such a site detects live-web anyway, it shows a refusal, and that is a stop. *Why changed:* three vendors now read an unsigned agent token as unverified or an impostor. Amazon's notice gave the refusal a concrete form. Bot Preference Sync made robots.txt a new signal.
6. **Passkeys.** *Changed.* *Recommend:*
   - Use Firefox's Marionette only during a ceremony, before any Chromium switch, if Phase 0 item 2 passes **on the new pin**. Keep recommended preferences off.
   - Accept the fixed AAGUID, with attestation `none`. Let the authenticator claim "user verified" on your one approval per site. Let the agent add a passkey after one approval at the end of a handoff.
   - **Never on financial sites.**

   *Consequence:*
   - Sign-in becomes silent for the life of each enrolled account.
   - A site that checks the AAGUID or demands attestation can refuse or flag it.
   - The UV claim is your word to the site that you approved, not a fresh biometric check. That is what banks are designing against.
   - Firefox has neither conditional create nor the Signals API. So enrolment goes through each site's security settings, and a passkey the site removed shows up only as a failed sign-in, which falls back to the password.
   - Microsoft's passkey default makes first contact on passkey-only accounts more common, so a USB key (#208) matters more.
   - The alternative is one Touch ID a day on the broker's page.

   *Why changed:* the pin is moving, and the bank terms and Firefox's gaps were not known before.
7. **Codes.** *Unchanged.* *Recommend:* the broker, never the agent, may read sign-in codes from your webmail after one approval per mailbox. SMS always comes to you. *Consequence:* adds automation risk on that mailbox. SMS-only accounts keep one interruption per sign-in. Microsoft's SMS retirement shrinks that case over time. No product reads codes for an agent.
8. **What may persist.** *Changed.* *Recommend:*
   - Yes to a local, owner-only, expiring record of consequential actions: site, class, amount and outcome.
   - Yes to two lists that hold domains only: sites that refused agents, and your financial opt-ins.
   - No to site maps until the oracle shows a saving.

   *Consequence:* receipts, an activity view, and stops that survive a restart. Page state otherwise stays in memory. *Why changed:* the refusal stop and D14 need to remember their sites.
9. **Puzzle policy stages.** *Changed.* *Recommend:*
   - Stage 0, fixtures and official demos, now.
   - Stage 1, one attempt in a private tab on a site with no account, only after legal advice and only if the journal shows puzzles often enough to matter. Stage 2, signed-in sites, not at all.
   - Audio challenges stay off-limits. Google's QR challenge and motion captchas can only be handed off.
   - Keep no Google sign-in in the profile for reCAPTCHA reputation.
   - Register a domain for the owned-site test bench.

   *Consequence:* Stage 1 would risk your address reputation, and now a §1201 claim. Until the pin moves, a handoff cannot pass server-verified hCaptcha. *Why changed:* the DMCA ruling, two new challenge types, and the Juggler tell.
10. **Local models and media.** *Changed.* *Recommend:* transcribe with Apple's SpeechAnalyzer, which adds no model file to live-web, once Phase 0 item 11 shows it works with the network blocked. Fall back to whisper.cpp, up to about 1.5 GB on demand, for other locales and hosts. No multi-gigabyte vision model. *Consequence:* audio reaches the floor at little disk cost. SpeechAnalyzer downloads its assets from Apple once. *Why changed:* SpeechAnalyzer's benchmark and asset model were unverified before.
11. **Benchmark.** *Changed.* *Recommend:*
    - **Frozen set.** Keep it in a separate private repository that only the release run decrypts. Make it unreadable by the agent during runs, with egress limited to fixture hosts.
    - **Baselines and thresholds.** Time 10 tasks once, about 40 minutes. Use a passive local classifier in your Firefox for the reach baseline, with the sites chosen before any results. Accept the thresholds: 10 points for success, 5–10 % for tokens and calls, a 10-point reach margin.
    - **Harnesses.** Run Claude Code at every other monthly checkpoint.
    - **Comparator.** Compare agent-browser, Playwright MCP and the Playwright CLI through **both** harnesses. Use a 50-task single-site sample of WebArena-Verified Hard, with a network trace captured at a proxy. Run it on OrbStack if Phase 0 item 14 shows it fits: shopping, shopping_admin and reddit, one site at a time, about 11 GB compressed. Otherwise use a remote amd64 host, or live-web's own frozen set.
    - **Signed-in sites.** Name which ones the reach panel may visit as you.

    *Consequence:* about 5–9 M Pi tokens a month, plus 13–25 M Claude Code tokens every other month. The comparator doubles to about 900 trials per major release. Local runs take up to about 11 GB of disk before unpacking. *Why changed:* a one-harness claim covers only that harness, OrbStack makes local runs possible, and agents now cheat when they can reach answer keys.
12. **Egress budget.** *Unchanged.* *Recommend:* reserve a fixed share of navigations for you, and slow agents while you are at the keyboard. *Consequence:* protected sites get slower agent throughput, and your own browsing keeps its reach.
13. **Secret masks in images.** *Unchanged.* *Recommend:* allow masking tainted secret fields in `look` images as the one exception to "nothing drawn over the page". *Consequence:* an image can differ from the page only where a secret would otherwise reach the model. Withholding observations during a fill (Phase 1) reduces how often a mask is needed.
14. **Financial accounts.** *New.* *Recommend:*
    - live-web does not act on bank, brokerage or payment-provider sites by default. It tells the agent why.
    - You may opt in per institution. An opt-in gives read-only use, and you sign in yourself through a handoff each session. There is no stored bank password and no broker passkey.
    - Every payment or transfer is your own click in a handoff.
    - The README names the bank terms among live-web's refusals.

    *Consequence:* banks keep one sign-in per session, an exception to "no sign-in interruptions after first contact". In return, live-web never signs in with your bank credentials, which is what JPMorgan and Citi forbid, and never moves money that Wells Fargo's terms would make yours "including those you did not want or intend". A domain list decides what counts as financial. Payment classes in held actions catch any it misses. *Why new:* the bank statements and terms date from 2026-10-13 to 2026-10-23.

Deferred, with no decision needed now:

- mirroring your real device, after the field diff on the new pin;
- WebMCP, and whether calling a site's tools counts as page JS, at any Chromium switch;
- x402 payments;
- a second egress;
- always-on home hosting;
- per-site agent notes;
- 1Password for Agents, if live-web moves to Chromium.

## What would change in `docs/decisions.md`

Nothing is edited until the user accepts. "Since v1" marks entries that this revision adds or changes.

- **Model-facing interface.** "Confirming a deletion or answering a prompt is the agent's decision" gains an exception. Consequential classes are held by the broker. They proceed under a standing rule, or after one approval on the trusted page. Never-delegated actions stay the person's own click. No model approves (D2). *Since v1: changed. An unruled action now needs one approval, not your click in the tab.*
- **Handing a tab to the user:**
  - "served … on the loopback address only" would also allow the tailnet (D3).
  - "The alert is a macOS dialog" becomes a notification plus an inbox in which every open handoff can be reopened (D3).
  - "The first version leaves out passkeys" is superseded by broker-owned passkeys, never on financial sites (D6). *Since v1: financial exclusion added.*
  - "never page content or input" gains one exception: an explicit Save of a password the person typed, into the keychain and never the journal (D4).
- **New section, Secrets:**
  - broker-held handles, with the vault as a source behind a handle (D4);
  - origin-bound filling, with observation withheld while a secret is typed;
  - taint redaction, with the mask exception (D13);
  - TOTP and mail codes (D7);
  - no stored credentials for financial domains (D14);
  - no secret in argv, records or agent output.

  *Since v1: vault sources, the observation blackout, and the financial rule.*
- **New section, Financial accounts** (D14): off by default; read-only opt-in per institution, signed in by the person; every payment or transfer the person's own click. *Since v1: new.*
- **Site pacing and challenges:**
  - "Each site and each logged-in account has fixed limits" extends to protection vendors and the egress, with headroom for the user (D12).
  - A page refusing AI agents ends automated traffic to that site until the user overrides, and is never treated as a challenge (D5). *Since v1: changed from "a stance is added" to this rule.*
  - "The agent does not solve puzzles" changes only if Stage 1 opens, after legal advice (D9). *Since v1: the legal gate is added.*
  - "answers single-click checks with realistic input" stands for private use. It is reviewed with D1 before any public release. *Since v1: new.*
- **Sessions.** A broker-wide live-tab cap with least-recently-used unload joins the per-session cap.
- **Detection measurement.** These join the journal under its rules (D8):
  - a domain-to-vendor map;
  - a list of refused sites;
  - a list of financial opt-ins.

  The consequential-action record is a new store with its own limits. *Since v1: the two lists.*
- **Rendering mode and Choosing the means.** No change.
  - The common device stays.
  - Camoufox stays an unchanged dependency. A pin move along Camoufox's release train, a Marionette preference and `humanize` are configuration, not patches.
  - The pin move changes the device once, as a Firefox update would. "Moving to it is a single device change" already covers this.
  - The Chromium trigger is unchanged.
- **New section, Distribution**, only if D1 publishes: the licence, the install path, the refusals stated publicly (agent refusals, financial defaults, no captcha services), and the outcome of the legal review. *Since v1: the refusals and the legal review.*

## Known gaps

What the refresh could not verify:

- **The browser.**
  - Whether 0.5.9b5's paired browser is on the 158 line, and whether the 2026-11-01 train runs on time.
  - Whether the fixed build passes server-verified hCaptcha headless on macOS. #847 tested Linux, headed.
  - Whether the PerimeterX script makes the same Juggler probe. Only a third-party copy was cited, and it was not read.
- **Law.**
  - The text of the *Reddit v. SerpApi* opinion, read only through summaries.
  - Any EU court or Commission position on agents acting for a user, and the status of PSD3 and the PSR. Search was cut short.
- **Detection vendors.**
  - DataDome's, Akamai's, HUMAN's and Kasada's agent programmes, Web Bot Auth handling and defaults for unverified agents.
  - Akamai's Web Bot Auth verification rests on a competitor's claim.
  - Arkose's findings about Muse and step regularity come from a detection vendor's own tests. The Proof of Human benchmark measured no false positives.
- **Products and credentials.**
  - The confirmation flows of Edge's Browse with Copilot, Comet and Opera Neon.
  - Whether ChatGPT's agent traffic is signed anywhere OpenAI does not document.
  - DBSC on macOS.
  - The FIDO Alliance's Agentic Authentication output and the Authenticate 2026 talks.
  - Bank terms beyond the four large US banks and Schwab. Only Wells Fargo's was read in the primary source.
- **Models and media.**
  - Whether SpeechAnalyzer keeps audio on the device.
  - Image-token multipliers for GPT-6.1 Sol and GPT-6 Luna.
  - The Stagehand figures are a vendor's own and were not reproduced.
- **Benchmarks.**
  - The WebArena-Verified stacks under Rosetta: unpacked size, memory, compatibility. Also the size of the wikipedia data.
  - Why Browser Use's leaderboard shows 180 tasks while its repository runs 200.
- **Watch list.** Cloudflare's randomised responses and AI Labyrinth Poison, and Precursor GA, all due late 2026. IETF 127 from 2026-11-14.

**Vendor pages to read after 2026-10-31 17:45 UTC**, with `live-web fetch --private`, one at a time:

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

Settle there each vendor's agent categories, its handling of Web Bot Auth, its default for unverified agents, and its stance on Muse-class undisclosed agents. Re-run the searches that the false cooldown cut short only after #230 is fixed.
