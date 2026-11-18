# Research index

Each report is dated evidence, not a requirement. Choose one by its finding and status:

- current: its finding still holds for betake on main.
- superseded by a report: that later report replaces its answer.
- historical: its subject is gone from main or its recommendation was reversed.

Older reports call betake live-web, and many measured on Camoufox, which the patched Firefox replaced in November 2026.

| Date | Report | Status | Finding |
| --- | --- | --- | --- |
| 2026-10-29 | [agent-browser-runtime-2026-10.md](agent-browser-runtime-2026-10.md) | current | A reference broker's noVNC view, unenforced leases and synthetic input are worth rejecting; hand over one tab instead. |
| 2026-10-27 | [agent-dogfood-2026-10.md](agent-dogfood-2026-10.md) | current | Against other web tools, fetch returning matching passages took search tasks to 15/15; protected sites blocked most tools. |
| 2026-10-29 | [automation-ceiling-2026-10.md](automation-ceiling-2026-10.md) | current | Automatic checks clear unaided; passkeys, mailed or texted codes, first sign-ins and signed-in puzzles need a person. |
| 2026-10-26 | [benchmark-baseline-2026-10.md](benchmark-baseline-2026-10.md) | current | The 14-task baseline took 78 calls; change reports, inline refs, a generated skill and one-call search and fetch cut calls and tokens. |
| 2026-11-09 | [benchmark-survey-2026-11.md](benchmark-survey-2026-11.md) | historical | Public benchmarks miss an engine switch, so it designed a Camoufox-versus-patched-Firefox gate; the switch is done and the gate deleted. |
| 2026-10-15 | [camoufox-addon-reinstallation-2026-10.md](camoufox-addon-reinstallation-2026-10.md) | historical | Camoufox reinstalling add-ons per window left webRequest callbacks pending and stalled navigations; Camoufox is removed. |
| 2026-10-31 | [chromium-engine-evidence-2026-10.md](chromium-engine-evidence-2026-10.md) | historical | Stock Chromium over a pipe CDP driver starts faster than Firefox at similar memory; Chromium was rejected as the engine. |
| 2026-10-28 | [clickable-detection-2026-10.md](clickable-detection-2026-10.md) | current | The clickable scan missed 3 of 196 visible clickables, and listener and expando signals added no correct hits. |
| 2026-10-27 | [code-mode-2026-10.md](code-mode-2026-10.md) | current | Keep the CLI, add output schemas and cooldown errors, and add MCP only if a benchmark favours it. |
| 2026-11-14 | [dom-mirroring-2026-11.md](dom-mirroring-2026-11.md) | current | Mirroring the DOM to the handoff view cannot speed input and weakens safety; cut about 90 ms of scroll lag instead. |
| 2026-10-30 | [e10-engine-upkeep.md](e10-engine-upkeep.md) | superseded by [esr-or-rapid-2026-11.md](esr-or-rapid-2026-11.md) | Surveyed how browser forks follow security releases and recommended ESR with a signed stock floor, both since reversed. |
| 2026-10-30 | [e12-stock-esr-experiment.md](e12-stock-esr-experiment.md) | historical | Mozilla's signed ESR loads the unsigned driver Experiment, so it could serve as a fallback; a seven-day tolerance replaced any fallback build. |
| 2026-10-31 | [e13-chromium-patch-set.md](e13-chromium-patch-set.md) | historical | Four small Chromium patches apply cleanly to Stable, Beta and Dev, and a clean build takes 4 h 47 min; Chromium was rejected. |
| 2026-10-31 | [engine-gaps-2026-10.md](engine-gaps-2026-10.md) | current | Patched Firefox leaves few automation tells and the Terms of Use modal broke input; its Chromium and Widevine parts no longer apply. |
| 2026-10-03 | [engine-matrix-2026-10.md](engine-matrix-2026-10.md) | historical | On one egress Camoufox tied the best Chromium builds and nothing passed DataDome; its engines are gone and its Chromium pick was reversed. |
| 2026-11-03 | [esr-or-rapid-2026-11.md](esr-or-rapid-2026-11.md) | current | Follow rapid release: the patch series applies unchanged there, and ESR is only 3-4% lighter on memory. |
| 2026-10-28 | [fastfolio-fix-verification-2026-10.md](fastfolio-fix-verification-2026-10.md) | current | Fixes #144-#148 and #151-#154 held on the live Fastfolio editor, except saving a cached avatar (#169). |
| 2026-10-28 | [fastfolio-portfolio-pass2-2026-10.md](fastfolio-portfolio-pass2-2026-10.md) | current | A second portfolio build on the fixed tool measured the savings and found covered refs, late toolbars and stale refs (#144-#148). |
| 2026-10-28 | [fastfolio-portfolio-run-2026-10.md](fastfolio-portfolio-run-2026-10.md) | superseded by [fastfolio-portfolio-pass2-2026-10.md](fastfolio-portfolio-pass2-2026-10.md) | A full portfolio build took 1,026 calls and exposed #124-#129, which were fixed and measured again. |
| 2026-10-28 | [fastfolio-visual-2026-10.md](fastfolio-visual-2026-10.md) | current | On a signed-in editor, look could not label dense toolbars, and a held drag moved tiles only into free cells. |
| 2026-11-02 | [firefox-background-requests-2026-11.md](firefox-background-requests-2026-11.md) | current | Patched Firefox sends only requests stock Firefox sends, once a policy disables the Experiment's add-on update check. |
| 2026-11-01 | [firefox-channel-2026-11.md](firefox-channel-2026-11.md) | current | The broker reaches the Firefox Experiment over an owner-only Unix socket, because Gecko chrome code cannot adopt an inherited pipe. |
| 2026-11-01 | [firefox-observation-2026-11.md](firefox-observation-2026-11.md) | current | Playwright's snapshot code, bundled into an isolated content script, reads pages without Playwright or the accessibility service, unseen by pages. |
| 2026-10-31 | [frame-cadence-2026-10.md](frame-cadence-2026-10.md) | current | macOS coalesces timers while the display sleeps; one Firefox patch holds a steady 120 Hz where Chromium cannot. |
| 2026-11-09 | [handoff-view-2026-11.md](handoff-view-2026-11.md) | current | Stream the handoff as H.264 over WebRTC from a tailnet node; its passkey gate, loopback mode and fixed tab size were later reversed. |
| 2026-11-02 | [headless-capture-2026-11.md](headless-capture-2026-11.md) | current | On macOS a Firefox patch can capture headless frames in the parent process with no work in the page's process. |
| 2026-10-25 | [headless-detection-2026-10.md](headless-detection-2026-10.md) | current | Headless exposed no headless label to pages but changed the reported display, so the identity must stay consistent. |
| 2026-10-28 | [image-input-practices-2026-10.md](image-input-practices-2026-10.md) | current | Vendor guidance supports look's 1280 px lossless PNG in CSS pixels, which current models do not resize. |
| 2026-10-28 | [look-benchmark-seeds-2026-10.md](look-benchmark-seeds-2026-10.md) | current | A second layout seed changed no outcome, but Claude Code's tokens varied up to 24% per task, so run each condition three times. |
| 2026-10-28 | [look-marks-benchmark-2026-10.md](look-marks-benchmark-2026-10.md) | current | Labels drawn on look images added no success and caused failures by covering small targets, so they were dropped. |
| 2026-10-28 | [look-marks-dogfood-2026-10.md](look-marks-dogfood-2026-10.md) | superseded by [look-marks-benchmark-2026-10.md](look-marks-benchmark-2026-10.md) | In a one-agent pilot, drawn labels covered small targets and failed one task family of six. |
| 2026-10-29 | [native-windows-2026-10.md](native-windows-2026-10.md) | current | From headless Camoufox, file choosers, the paste popup and mailto links opened native windows and print froze the tab; the Firefox driver now catches each. |
| 2026-11-09 | [network-fingerprint-2026-11.md](network-fingerprint-2026-11.md) | current | The patched Firefox's TLS, QUIC and HTTP/2 fingerprints equal Mozilla's signed build with no change needed. |
| 2026-10-29 | [offline-detectors-2026-10.md](offline-detectors-2026-10.md) | historical | Open detectors flagged Camoufox's Playwright typing and ref clicks as an agent and paced prototype input as human; that input path and harness are removed. |
| 2026-11-02 | [outside-requests-firefox-2026-11.md](outside-requests-firefox-2026-11.md) | current | Experiment hooks keep mailto, unknown schemes, print previews, colour pickers and downloads off the user's screen. |
| 2026-10-31 | [prose-human-round-trips-2026-10.md](prose-human-round-trips-2026-10.md) | current | Skill prose cut split handoffs from 9 calls to 3; asking before a handoff comes from model defaults, not the skill. |
| 2026-10-31 | [real-chrome-2026-10.md](real-chrome-2026-10.md) | historical | Unpatched Chrome over CDP lacks needed features and holds 4754 MiB at 20 tabs; it was ruled out as the engine. |
| 2026-10-29 | [tab-handoff-spike-2026-10.md](tab-handoff-spike-2026-10.md) | superseded by [handoff-view-2026-11.md](handoff-view-2026-11.md) | A headless tab can stream and take trusted input; its loopback, token-gated JPEG viewer was replaced. |
| 2026-11-01 | [timer-settings-2026-10.md](timer-settings-2026-10.md) | current | With the display asleep, launch settings give exact frame timestamps but late callbacks; only a vsync patch keeps the 120 Hz grid. |
| 2026-11-12 | [usage-telemetry-prior-art-2026-11.md](usage-telemetry-prior-art-2026-11.md) | current | With one installation no minimum count protects a sender, so send nothing yet, and later only publishable payloads through a relay. |
| 2026-09-29 | [v02-direction-discussion.md](v02-direction-discussion.md) | historical | Hidden headed windows stall input, headless saves a third of memory, and turns dominate cost; written against Camoufox, now held by the decisions. |
| 2026-10-29 | [vision-2026-10/action.md](vision-2026-10/action.md) | current | Batching calls gains little; bounded action plans and request reports in action responses are the promising paths. |
| 2026-10-29 | [vision-2026-10/benchmark-design.md](vision-2026-10/benchmark-design.md) | current | The loopback benchmark is saturated on success; proposes four constructs, a frozen 60-task held-out set and a reach panel. |
| 2026-10-29 | [vision-2026-10/challenges-and-puzzles.md](vision-2026-10/challenges-and-puzzles.md) | current | Vendors judge the session, not the puzzle, so avoid challenges first; its no-solver advice was loosened to proven per-family solvers. |
| 2026-10-29 | [vision-2026-10/credentials-ux.md](vision-2026-10/credentials-ux.md) | current | Fill origin-bound secrets from the broker, then hold passkeys there; its Marionette passkey route does not fit the current engine. |
| 2026-10-30 | [vision-2026-10/e2-input-discriminator.md](vision-2026-10/e2-input-discriminator.md) | superseded by [vision-2026-10/e2b-user-reference.md](vision-2026-10/e2b-user-reference.md) | Against public human data no pointer setting got below AUC 0.957, and typing passed only at about 202 ms per character. |
| 2026-10-30 | [vision-2026-10/e2b-user-reference.md](vision-2026-10/e2b-user-reference.md) | current | Against the user's own input no pointer setting passes, and only human-pace typing goes undetected. |
| 2026-10-30 | [vision-2026-10/e5-honest-firefox.md](vision-2026-10/e5-honest-firefox.md) | current | Firefox driven by a privileged extension with no remote protocol gave trusted input and no page-visible tell; e9 corrected its memory claim. |
| 2026-10-30 | [vision-2026-10/e6-firefox-patch-set.md](vision-2026-10/e6-firefox-patch-set.md) | current | Three small Firefox patches, for held buttons, colour depth and HTML5 drag, gave a build matching the user's machine. |
| 2026-10-30 | [vision-2026-10/e9-honest-firefox-measured.md](vision-2026-10/e9-honest-firefox-measured.md) | current | Patched Firefox matched Camoufox's memory only with ML form autofill off, and its input stayed coherent with its frame clock. |
| 2026-10-30 | [vision-2026-10/ideas-identity-attestation.md](vision-2026-10/ideas-identity-attestation.md) | historical | Found four incoherences in Camoufox's generated device and proposed a release Firefox without Juggler, which has since shipped. |
| 2026-10-30 | [vision-2026-10/ideas-input-generation.md](vision-2026-10/ideas-input-generation.md) | current | A parametric human motion and timing prototype cleared every Double Agent signal on loopback at about 200 ms per click, faster than people move; fitting it to the user's own input is proposed, not built. |
| 2026-10-30 | [vision-2026-10/ideas-pacing.md](vision-2026-10/ideas-pacing.md) | current | The journal shows no rate effect on challenges and most hard blocks hit a site's first load; honour Retry-After and schedule fairly. |
| 2026-10-30 | [vision-2026-10/ideas-perception-puzzles.md](vision-2026-10/ideas-perception-puzzles.md) | current | Region captures take about 2 ms and frame composites make motion captchas readable, but avoiding puzzles ranks first. |
| 2026-10-30 | [vision-2026-10/ideas-self-improvement.md](vision-2026-10/ideas-self-improvement.md) | current | The classifier misread pages that quote challenge wording, since fixed in #250; fixing the tool beats predicting the agent. |
| 2026-10-30 | [vision-2026-10/ideas-synthesis.md](vision-2026-10/ideas-synthesis.md) | historical | Ranked the October ideas around an open engine question that the move to patched Firefox closed. |
| 2026-10-30 | [vision-2026-10/ideas-threat-model.md](vision-2026-10/ideas-threat-model.md) | current | Detection is layered from L1 to L5, first contact decides most outcomes, and attestation needs a person. |
| 2026-10-29 | [vision-2026-10/perception.md](vision-2026-10/perception.md) | current | Visual accuracy is saturated; the remaining failures are timing, frames and coverage, so observe settled changes. |
| 2026-10-29 | [vision-2026-10/product.md](vision-2026-10/product.md) | current | Shipping to other people needs a licence, a Nix-free install and a tested browser channel; browser staleness is the largest risk. |
| 2026-10-29 | [vision-2026-10/reach-and-identity.md](vision-2026-10/reach-and-identity.md) | current | Reach parity means presenting the user's own device and arrival path; declaring the agent stays an opt-in secondary lane. |
| 2026-10-29 | [vision-2026-10/scale-and-economics.md](vision-2026-10/scale-and-economics.md) | current | Memory, idle power and shared-egress reach limit scale, not money, so keep one browser and add site and egress budgets. |
| 2026-10-29 | [vision-2026-10/state-agent-products.md](vision-2026-10/state-agent-products.md) | current | Every shipped consumer agent keeps secrets from the model and has a person approve, and some sites block undeclared agents. |
| 2026-10-29 | [vision-2026-10/state-credentials-identity.md](vision-2026-10/state-credentials-identity.md) | current | No shipped product gives agents credentials or passkeys betake can use, so a broker-built store remains the path. |
| 2026-10-29 | [vision-2026-10/state-detection-declared-agents.md](vision-2026-10/state-detection-declared-agents.md) | current | A User-Agent declaration alone counts as unverified, evasion carries legal risk, and open detectors can test input offline. |
| 2026-10-29 | [vision-2026-10/state-evals.md](vision-2026-10/state-evals.md) | current | Benchmark runs need answer-key isolation, equal token budgets and both harnesses, and no neutral browser-tool benchmark exists. |
| 2026-10-29 | [vision-2026-10/state-models-web-stack.md](vision-2026-10/state-models-web-stack.md) | current | Small hosted models reach 74% at a twentieth of flagship cost, WebMCP stays Chromium-only, and no useful local model fits beside the browser. |
| 2026-10-29 | [vision-2026-10/synthesis.md](vision-2026-10/synthesis.md) | current | Ranks the work after the vision discussion: secret store, held actions, honest classifier, benchmark, scheduler; its Camoufox items were reversed. |
| 2026-10-29 | [vision-2026-10/working-with-the-user.md](vision-2026-10/working-with-the-user.md) | current | Recommends a broker-owned decision inbox, then held consequential actions under standing rules, to reduce friction, judged from documentation rather than use; approvals relayed by the agent cannot be trusted. |
| 2026-10-27 | [visual-baseline-2026-10.md](visual-baseline-2026-10.md) | current | Visual tasks went from 0/4 to 4/4 once agents had look images and pointer drag. |
| 2026-10-28 | [visual-benchmark-2026-10-28.md](visual-benchmark-2026-10-28.md) | superseded by [visual-benchmark-2026-10-29.md](visual-benchmark-2026-10-29.md) | The build passed the seven visual tasks for both models and filed gaps #147 and #151-#154. |
| 2026-10-29 | [visual-benchmark-2026-10-29.md](visual-benchmark-2026-10-29.md) | current | Both models passed every task, rewording the data guidance cut tokens 13-19%, and a promo during a drag exposed #185. |
| 2026-11-02 | [widevine-licence-2026-11.md](widevine-licence-2026-11.md) | current | No published term lets a modified Firefox run Widevine, and its unverified module would be detectable to licence servers. |
| 2026-11-09 | [windowed-differential-2026-11.md](windowed-differential-2026-11.md) | current | A real window differed from headless in 72 paths, all explained or fixable. |
