# Engine and agent-browser matrix, October 2026

Dates: 2026-10-02 to 2026-10-03

Issues: [#78](https://github.com/grisetio/live-web/issues/78), [#80](https://github.com/grisetio/live-web/issues/80)

## Question

[MultiZen target comparison](https://github.com/grisetio/live-web/blob/f443773d262c758fb226b5c9b716cefdf79243d9/docs/research/multizen-comparison.md) found that MultiZen's CloakBrowser profile reached La Centrale and Indeed where Camoufox could not. That left three questions:

- Is the advantage CloakBrowser's proprietary patches, or any Chromium identity?
- Which open engines could live-web build on instead?
- How do agent-browser-runtime and the other agent browsers from [the October competitor survey](https://github.com/grisetio/live-web/blob/f443773d262c758fb226b5c9b716cefdf79243d9/docs/research/competitor-survey-2026-10.md) behave on the same targets?

## Buildability

| Engine | License of the browser build | Patch source | Can live-web fork and ship it |
| --- | --- | --- | --- |
| Camoufox | MPL-2.0 | Public patch files, builds from Firefox source | Yes |
| CloakBrowser | Proprietary binary under CloakHQ's binary license v1.3; the wrapper is MIT | Not published | No. The license forbids modifying the binary, creating derivative works, redistribution, and reverse engineering. The newest major version needs a license key, free with GitHub sign-in for one session or paid; older builds stay free |
| fingerprint-chromium (adryfish) | BSD-3-Clause, built on ungoogled-chromium | Published in repository tags about one month after each binary, with the next release | Yes, one release behind for source builds |
| Patchright | Apache-2.0 patched Playwright driver | Public | Yes; it patches the automation driver, not the browser |

MultiZen's README calls its patched engine open source. CloakHQ's own binary license contradicts that.

## Engines and tools

| ID | What runs | Version | Control channel | Profile in the screen |
| --- | --- | --- | --- | --- |
| `live-web` | live-web broker, temporary workspace | deployed `cb3a150`, Camoufox 152.0.4-beta.30 | Playwright Juggler | Shared persistent profile with history |
| `camoufox-fresh` | Camoufox through live-web's `AsyncCamoufoxTransport`, outside the broker | Camoufox 152.0.4-beta.30, camoufox 0.5.6 | Playwright Juggler | Empty, new identity |
| `chrome-cdp` | Google Chrome, launched natively, Playwright attached over CDP | Chrome 154.0.8037.93 | CDP | Empty |
| `pw-chromium` | Playwright-launched Chromium, headed | Playwright 1.62.0, Chromium 151 | CDP with Playwright launch flags | Empty |
| `patchright-chrome` | Patchright-launched Google Chrome, headed | Patchright 1.63.0, Chrome 154 | Patched CDP driver | Empty |
| `fpc-148` | fingerprint-chromium for macOS arm64, launched natively, Playwright over CDP | 148.0.7778.215, `--fingerprint-platform=macos`, `--fingerprint-brand=Chrome`, `Europe/Paris`, `fr-FR` | CDP | Empty |
| `cloak-145` | CloakBrowser binary already on this Mac, launched natively with the wrapper's macOS flags | 145.0.7632.109.2, the build MultiZen used | CDP | Empty |
| `abr-chromium` | agent-browser-runtime, default `trusted-real-browser` preset | commit `17c0d63` (2026-08-30), Debian Chromium 154.0.8037.92 in Docker on OrbStack | Companion extension, debugger API | New Docker profile |
| `abr-fpc` | agent-browser-runtime with fingerprint-chromium mounted, `patched-browser` mode | fingerprint-chromium 148.0.7778.215 Linux x86_64 under Rosetta | Companion extension, debugger API | New Docker profile |
| `multizen` | MultiZen MCP driving its CloakBrowser profile | 0.3.1, CloakBrowser 145.0.7632.109.2 | CDP behind MCP | New MultiZen profile |
| `obscura` | Obscura stealth build | 0.2.3 | Own engine | Stateless |
| `agent-browser` | Vercel agent-browser, headed, Google Chrome | 0.38.2 | CDP | New profile |
| `nodriver` | nodriver with Google Chrome | 0.50.3, AGPL-3.0 | CDP without a WebDriver binary | New profile |
| `seleniumbase-uc` | SeleniumBase UC mode with Google Chrome | 4.55.0 | Patched chromedriver, reconnecting after page load | New profile |

The latest CloakBrowser build was not tested because it requires signing in to CloakHQ.

All runs used one Mac (macOS 26.5, arm64, Apple M4 Pro) on one French residential egress. Locale was `fr-FR` and timezone `Europe/Paris` where the tool accepted them.

## Screen

### Method

The first eight engines ran the reachability targets from [the dogfood corpus](https://github.com/grisetio/live-web/blob/f443773d262c758fb226b5c9b716cefdf79243d9/docs/dogfood-corpus.md) on 2026-10-02 between 18:32 and 19:05 UTC. For each target, every engine loaded the URL, waited 5 seconds, and recorded URL, title, and body text. Engines were 10 seconds apart. Pass 2 reversed the engine order. EV Database ran once.

The screen was stopped after pass 1 and the first three targets of pass 2, because DataDome had begun challenging every engine from this egress (see [IP effect](#ip-effect)).

### Results

`ok` means no challenge observed. Engine order is the pass 1 order; pass 2 reversed it.

| Target | chrome-cdp | pw-chromium | patchright-chrome | fpc-148 | cloak-145 | camoufox-fresh | live-web | abr-chromium |
| --- | --- | --- | --- | --- | --- | --- | --- | --- |
| MDN control | ok | ok | ok | ok | ok | ok | ok | ok |
| Google Search, pass 1 | challenge | challenge | consent | challenge | challenge | consent | ok | ok |
| Google Search, pass 2 | consent | challenge | consent | challenge | challenge | consent | ok | ok |
| Leboncoin, pass 1 | ok | ok | ok | ok | ok | ok | ok | ok |
| Leboncoin, pass 2 | not run | not run | challenge | challenge | error | challenge | ok | inconclusive |
| IKEA US | ok | ok | ok | ok | ok | ok | ok | ok |
| Google Flights | consent | consent | consent | consent | consent | consent | ok | consent |
| Promoneuve | challenge | challenge | challenge | challenge | challenge | challenge | challenge | inconclusive |
| La Centrale | challenge | challenge | challenge | challenge | challenge | challenge | challenge | inconclusive |
| Vinted | ok | ok | ok | ok | ok | ok | ok | ok |
| PAP | ok | ok | ok | ok | ok | ok | ok | ok |
| Indeed France | ok | ok | ok | ok | ok | challenge | ok | ok |
| Stack Overflow | ok | ok | ok | ok | ok | ok | challenge | ok |
| DuckDuckGo HTML | ok | ok | ok | ok | ok | ok | ok | ok |
| EV Database | ok | ok | ok | ok | ok | ok | ok | ok |

Notes:

- Google challenges were `/sorry/index` CAPTCHA pages. `consent` was Google's consent wall, which every new profile receives; it hides content but is not a challenge.
- DataDome challenges contained `var dd={'rt':'c',...}` or DataDome's "Verification Required" frame. agent-browser-runtime's text capture strips scripts, so its DataDome pages appear as empty bodies titled with the bare domain. They are recorded as `inconclusive`, though they have the same shape as the others.
- live-web's Stack Overflow result was Cloudflare's non-interactive "Performing security verification" page 5 seconds after load. In the MultiZen run the same page resolved without interaction.
- `cloak-145`'s pass 2 Leboncoin error was its page closing during navigation.

### Readings

- **Google Search** challenged `pw-chromium`, `fpc-148`, and `cloak-145` in both passes and `chrome-cdp` in pass 1, and showed Patchright-driven Chrome only the consent wall. `chrome-cdp` was first in pass 1, on the coolest IP of the run, and was still challenged. Patchright drives the same Chrome binary and removes known CDP leaks such as `Runtime.enable`. On this target the automation channel mattered more than the browser build. Fingerprint-patched Chromium builds, CloakBrowser included, did not help.
- **Indeed** ran in pass 1 only and challenged only fresh Camoufox, matching the morning's isolation run. Every Chromium build passed, including stock Chrome and Playwright Chromium with `navigator.webdriver` set. In this pass CloakBrowser's patches were not needed; a Chromium identity was enough.
- **DataDome targets** challenged every engine, including live-web's persistent profile, which had admitted Promoneuve earlier the same day. CloakBrowser, which passed La Centrale twice in the morning, was challenged too.

### IP effect

All DataDome challenge IDs in pass 1 shared the prefix `AHrlqAAAAAMA`. Earlier the same day this egress had made repeated requests to these targets in the Obscura and MultiZen runs, then this screen's 8 requests per target within about two minutes. DataDome then challenged every engine on Promoneuve and La Centrale, and later on Leboncoin, which it had admitted in pass 1. The challenge followed the egress, not the browser.

The screen therefore cannot separate engines on DataDome targets. The morning's La Centrale result for CloakBrowser and the afternoon's challenge for the same build bracket the effect: the same engine moved from admitted to challenged as the egress accumulated requests.

## Fingerprint diagnostics

After the screen, the fourteen engines loaded CreepJS, bot.sannysoft.com, and BrowserScan with their persistent profiles.

| Engine | CreepJS like-headless | CreepJS headless | CreepJS stealth | sannysoft failed rows | BrowserScan checks `Normal` |
| --- | --- | --- | --- | --- | --- |
| live-web | 0% | 0% | 0% | 1 | 19 |
| camoufox | 6% | 0% | 0% | 1 | 19 |
| chrome-cdp | 31% | 0% | 0% | 0 | 19 |
| pw-chromium | 31% | 33% | 0% | 1 | 17 |
| patchright-chrome | 31% | 0% | 0% | 0 | 19 |
| fpc-148 | 31% | 0% | 0% | 0 | 19 |
| cloak-145 | 31% | 0% | 0% | 0 | 19 |
| abr-chromium | 44% | 0% | 0% | 0 | 19 |
| abr-fpc | 44% | 0% | 0% | 0 | 19 |
| multizen | 31% | 0% | 0% | 0 | 19 |
| obscura | 6% | 0% | 20% | 29 | 1 |
| agent-browser | 31% | 33% | 0% | 1 | 17 |
| nodriver | 31% | 0% | 0% | 0 | 19 |
| seleniumbase-uc | 38% | 0% | 0% | 0 | 19 |

`pw-chromium` and `agent-browser` expose `navigator.webdriver = true`; agent-browser does so even when headed with Google Chrome. These diagnostics did not predict target outcomes: Google admitted Patchright and challenged `chrome-cdp`, which score identically here.

## Configurators

Ford's Explorer configurator was captured in each engine with an accessibility interface. Excluding the carousel's slide radios, Camoufox, Chrome, Patchright, fingerprint-chromium, CloakBrowser, MultiZen, and agent-browser all exposed named trim, battery, colour, and interior radios: "Style", "Select", "Pack Premium", "Pack Collection", "RWD Standard Range 58kWh", "Jaune Vivid".

live-web's `snapshot -i --full` returned the same radios without names. A two-mode capture isolated the cause: on both Camoufox and Chrome, Playwright 1.62.0's default `aria_snapshot()` names the radios, and `aria_snapshot(mode="ai")`, which live-web uses, omits the names. The loss is in Playwright's `ai` snapshot mode, not in Firefox or Camoufox. This corrects the attribution in [MultiZen target comparison](https://github.com/grisetio/live-web/blob/f443773d262c758fb226b5c9b716cefdf79243d9/docs/research/multizen-comparison.md) and is recorded on #78.

## agent-browser-runtime

Observations for #80:

- The README quick start copies `.env.example` to `.env`. That file pins `BRS_STEALTH_MODE=trusted-real-browser`, which overrides the fingerprint overlay's `patched-browser` default. Following the README with the overlay mounts fingerprint-chromium without enabling its identity mode. This run set the mode explicitly.
- The runtime is Debian Chromium on Linux inside Docker, with `--no-sandbox` and `--disable-gpu`. On macOS it presents a Linux browser unless fingerprint-chromium spoofs the platform. fingerprint-chromium's Linux build is x86_64 only, so on Apple silicon it runs under Rosetta.
- CreepJS scored both configurations 44% like-headless, the highest of the Chromium group.
- The agent interface returns HTML artifacts and acts through CSS selectors and UI primitives. It has no accessibility snapshot or refs.
- A browse lease reuses one tab group; `browse-nav` returned within about 1.3 seconds and the HTML capture followed separately.

## Balanced rounds

### Method

The DataDome result shows that one egress reaching a target many times in minutes changes the outcome for every engine. The balanced rounds reduce that bias on a single egress:

- Each round visits six targets: La Centrale, Indeed, Google Search, Promoneuve, Stack Overflow, and Vinted as a Cloudflare control.
- All fourteen engines run in every round. Engine order follows a Williams design, so engines rotate through early, middle, and late positions across rounds. Each target uses a different row.
- Visits to the same target are at least 150 seconds apart, and visits to the same protection vendor at least 25 seconds apart, with a 20-second gap after every visit.
- Each engine keeps one persistent profile across rounds. Before the first round, each profile declined Google's consent through the page. The SeleniumBase UC profile found no consent page during setup and showed Google's consent overlay in every round. Obscura is stateless, so its consent could not persist.
- live-web serves as a sentinel at the start and end of each round. Before each round, live-web loads Promoneuve once; if DataDome challenges it, the round waits 45 minutes, up to three times. Every pre-check passed on the first attempt.
- After three consecutive challenges from one vendor, that vendor pauses for 15 minutes.

Four rounds were planned three hours apart. Rounds 0 to 2 completed between 2026-10-02 22:05 and 2026-10-03 06:11 UTC. Round 3 started at 06:49 and was stopped at 08:05 after 72 of its 84 visits. DataDome backoffs stretched each round to about two and a half hours: 8, 7, 8, and 4 DataDome pauses per round, plus 2 Google pauses in round 0.

### Results

Cells give visits without an observed challenge over visits, then the per-round sequence: `o` no challenge observed, `c` challenge, `k` consent, `b` blocked, `i` inconclusive, `e` error. Where an engine has three visits, its round 3 slot was not reached.

| Engine | La Centrale | Promoneuve | Indeed | Stack Overflow | Vinted | Google Search |
| --- | --- | --- | --- | --- | --- | --- |
| live-web | 0/4 `bcic` | 0/3 `ccc` | 4/4 | 4/4 | 4/4 | 4/4 |
| camoufox | 0/4 `cccc` | 0/3 `ccc` | 4/4 | 4/4 | 4/4 | 4/4 |
| chrome-cdp | 0/4 `cccc` | 0/3 `ccc` | 4/4 | 4/4 | 4/4 | 4/4 |
| fpc-148 | 1/4 `cocc` | 0/3 `ccc` | 4/4 | 4/4 | 4/4 | 4/4 |
| nodriver | 0/3 `ccc` | 0/4 `cccc` | 4/4 | 4/4 | 4/4 | 4/4 |
| abr-chromium | 1/4 `ccco` | 0/4 `cccc` | 4/4 | 4/4 | 4/4 | 4/4 |
| abr-fpc | 0/4 `cccc` | 3/4 `cooo` | 4/4 | 4/4 | 4/4 | 4/4 |
| patchright-chrome | 0/3 `ccc` | 1/4 `occc` | 4/4 | 4/4 | 4/4 | 2/4 `ccoo` |
| cloak-145 | 0/4 `cccc` | 1/3 `coc` | 4/4 | 3/4 `eooo` | 3/4 `eooo` | 3/4 `cooo` |
| multizen | 0/3 `ccc` | 1/3 `occ` | 4/4 | 4/4 | 3/4 `eooo` | 2/4 `ccoo` |
| seleniumbase-uc | 1/3 `occ` | 1/4 `cocc` | 4/4 | 4/4 | 4/4 | 0/4 `kkkk` |
| pw-chromium | 0/3 `ccc` | 1/4 `ccco` | 1/4 `occc` | 4/4 | 4/4 | 0/4 `cccc` |
| agent-browser | 0/4 `cccc` | 1/4 `cocc` | 1/4 `occc` | 4/4 | 4/4 | 0/4 `cccc` |
| obscura | 0/3 `ccc` | 0/4 `cccc` | 0/4 `cccc` | 0/4 `cccc` | 4/4 | 0/4 `cccc` |

Sentinel, live-web at the start and end of each round:

| Round | La Centrale, start | La Centrale, end | Promoneuve, start | Promoneuve, end | Other targets |
| --- | --- | --- | --- | --- | --- |
| 0 | ok | blocked | ok | ok | ok |
| 1 | blocked | challenge | ok | challenge | ok |
| 2 | challenge | inconclusive | ok | challenge | ok |
| 3 | inconclusive | not reached | ok | not reached | ok |

DataDome challenged 87 of 100 scored visits. By position in the round it challenged 36 of 40 visits in positions 0 to 4, 29 of 36 in positions 5 to 9, and 22 of 24 in positions 10 to 13. Google challenged 17 of 56, spread across positions.

### Readings

- **DataDome** did not separate engines from this egress. Challenges did not depend on position: the first scored visit of a round was challenged as often as the last. Live-web's pre-check and starting Promoneuve visit passed in every round, so DataDome admitted the first request after a pause of at least 35 minutes and challenged most requests that followed within minutes, whatever the engine. The twelve passes are scattered over seven engines and all positions. The only repeated pass is `abr-fpc` on Promoneuve, three of four, which four visits cannot establish. On La Centrale no engine passed twice. The user's own browser reaches La Centrale from the same egress, so the IP alone does not explain the challenges; profile history and how the session reaches the page are the open variables.
- **Indeed, Stack Overflow, and Vinted** admitted every engine with a persistent profile, except those that expose `navigator.webdriver = true` (`pw-chromium`, `agent-browser`) on Indeed, and Obscura everywhere except Vinted. Persistent Camoufox passed Indeed four times; only the empty Camoufox profile in the screen was challenged.
- **Google Search** admitted seven engines in all four rounds: live-web, Camoufox, `chrome-cdp`, `fpc-148`, nodriver, and both agent-browser-runtime configurations. `chrome-cdp` and `fpc-148`, challenged with empty profiles in the screen, passed every round once their profiles had declined consent. Patchright, which the screen admitted, was challenged in two rounds. The webdriver-exposing engines and Obscura were challenged every round. On Google the profile's state mattered at least as much as the control channel, which revises the screen's reading.
- **CloakBrowser** gave no advantage over open builds. `cloak-145` and MultiZen matched or trailed stock Chrome and fingerprint-chromium on every target, and both had page or navigation errors.
- **Control channel.** `chrome-cdp`, `fpc-148`, and `cloak-145` were driven by Playwright over CDP, which sends `Runtime.enable`, so their results combine the browser build with Playwright's driver. A source check shows MultiZen's CDP session enables only the `Page` domain, nodriver enables `Page` and `DOM` without `Runtime.enable`, and agent-browser's Rust CDP client sends `Runtime.enable`. Patchright removes it. The rounds did not isolate this variable.

### Engine assessment

On the targets that separated engines, live-web on Camoufox tied the best Chromium configurations: 16 of 16 visits outside DataDome, with the lowest CreepJS like-headless score. No engine, CloakBrowser included, passed DataDome reliably from this egress. Nothing measured here shows Camoufox blocking the product today.

The Chromium options leave more room once live-web needs to change the engine itself:

- fingerprint-chromium is BSD-3-licensed, patchable, and matched stock Chrome on every target. Paired with a minimal CDP driver that live-web owns, which avoids `Runtime.enable` and `navigator.webdriver`, it has the highest ceiling of the engines tested.
- Changing Camoufox means maintaining patches on a Firefox fork. Changing fingerprint-chromium means maintaining patches on the Chromium base that the other tested engines share, with an established CDP ecosystem for the driver.
- CloakBrowser's license forbids modification, and agent-browser and Obscura trailed on Google, Indeed, or both. agent-browser-runtime is a design reference for #80 rather than an engine.

The project decision based on this note is recorded in [decisions](../decisions.md#choosing-the-means).

### Open question

The user's browser reaches La Centrale from this egress while every automated engine was challenged. A follow-up can compare, on one engine and one profile, a deep link to the listing, navigation from the site's home page through the UI, and a warmed profile with earlier ordinary browsing. That separates profile history and navigation path from the engine.

## Limits

One egress and one Mac. The screen used new profiles except live-web's; the balanced rounds used one persistent profile per engine for four rounds over ten hours. Four visits per engine and target separate only large differences in pass rate. The IP effect contaminates every DataDome result in the screen and most in the rounds. CreepJS, sannysoft, and BrowserScan are diagnostics, not targets. Detection outcomes describe these targets at these times only.

Profiles, page text, downloaded browsers, Docker volumes, and credentials were kept outside Git.
