# Real Chrome: what unpatched, Google-signed Chrome gives over a CDP pipe

Date: 2026-10-31. Evidence, not requirements.

E15 asks whether the user's installed Google Chrome, unmodified and driven over CDP through `--remote-debugging-pipe` with launch switches and policies only, can provide every feature live-web needs. It then asks how efficient it is, how much room it leaves for tuning, and where its fixed ceiling lies compared with patched Chromium (E13, E14) and with patched or official Firefox (E6, E14). Every comparison in this report comes from runs on the same host, in the same batch where it matters, with the same fixtures and harnesses.

| Component | Identifier |
| --- | --- |
| Real Chrome | `/Applications/Google Chrome.app`, Google Chrome 156.0.8078.74 (`d331de35`), universal, run read-only with its own `--user-data-dir` under `.work/e15/`. Same version at the start and the end of E15 (bundle `Info.plist` dated 2026-10-29 22:36) |
| Patched Chromium (C) | E13 build from #264 head `6de8bab`: Chromium 156.0.8078.80 (`fb096c00`), patches 0001–0004 |
| Official Firefox (F) | E6's `add-on-devel` 159.0 (BuildID 20261026204222, `1f8ec98e`), driven by E6's honest-firefox Experiment |
| Extensions | uBlock Origin Lite 2026.1026.1812 (MV3) and Consent-O-Matic 1.1.3 (MV3), both from the Chrome Web Store CRX service; uBlock Origin 1.75.0 for Firefox from AMO |
| Harness | `benchmark/real_chrome/`; E14's tells and EME fixtures (`c9738bc`); E11's efficiency and fidelity harnesses (`d8a5de7`); E6's Firefox driver and efficiency harness (`6578218`); E13's handoff stream tool (`6de8bab`). The older harnesses ran unchanged from `git archive` copies |
| Host | Mac16,8 (arm64), macOS 26.5 (25F71). The display was on during this session, unlike E14 |

## Answer

Real Chrome cannot give every feature with switches and policies alone. It is the only Chromium option with working Widevine, and it needs no build. Its ceiling is fixed exactly where E13's patches act, in the handoff stream's frame rate, and in GPU memory with many windows.

| Question | Real Chrome, measured |
| --- | --- |
| Identity with no window | Brand, plugins, `window.chrome`, WebGL, `webdriver` (with `--disable-blink-features=AutomationControlled`), `history.length` (with `Target.createTarget(url)`), screen and P3 are all right with switches. Two things need a patch. The UA cannot be both `HeadlessChrome`-free and complete everywhere: `--user-agent` blanks every high-entropy hint, and a CDP override leaves shared and service workers with `HeadlessChrome` or an empty `fullVersionList`. HDR and 120 Hz have no switch |
| Widevine | Works offline and headless on first use: bundled CDM 4.10.3112.0, software-secure crypto, `createMediaKeys` in 75–150 ms |
| Extensions | Only through CDP `Extensions.loadUnpacked`, on every launch. Nothing persists or auto-updates. `--load-extension`, Web Store installs and scratch-scoped `ExtensionInstallForcelist` all fail. uBO Lite in `complete` mode matched uBlock Origin on the fixture (15/15 requests, 12/12 elements) |
| Memory at 20 tabs, DPR 2 | 4754 MiB at steady state, against 1890 for patched C and 2644 for official Firefox. Real Chrome releases its GPU paint peak only for windows opened in the first seconds after launch, which gives 2160 MiB. All tabs in one window gives 1040–1053 MiB, whenever they open |
| Cold start | Fastest of the three: 403–413 ms median (fresh profile), against 526–1092 for patched C and 1239–1459 for Firefox |
| Fidelity ceiling | CDP mouse moves arrive as one `pointermove` per 8 ms step, several per frame, instead of one frame-aligned event with coalesced samples. Drag events report screen = client coordinates. Frames are 60 Hz. Each needs E13 patch 0003, 0002 or 0001 |
| Tuning | One window for all tabs: −74 to −78% against tabs opened over time (1040–1246 against 4773–4832 MiB) and −53% against tabs opened at launch, with background tabs `hidden`. `--enable-field-trial-config` matches the patched build (1895–1902 MiB) but is unaudited. Renderer limits: −30%, but only because the fixtures share one site. Freezing: −8%, page-visible. Discarding: refused for every driven tab |
| Handoff stream | 18–22 fps in bursts, against 57–66 fps on patched C. Input-to-frame latency is the same, about 24 ms. No switch raises the rate without breaking rAF |
| Upkeep | Google updates the app between launches. It cannot be pinned, and every launch needs three mitigations to keep Chrome out of the user's Google state |

## Conditions

- Every browser ran headless, without a window on any screen. Every Chrome-family launch passed `--use-fake-device-for-media-stream --use-fake-ui-for-media-stream`. A Swift `CGWindowList` probe found no on-screen window during the first launches, and `lsappinfo` listed the browser as `BackgroundOnly`.
- Every page was a loopback fixture. Runs that load ad and tracker URLs map those hosts to the fixture server with `--host-resolver-rules` on Chrome and `network.dns.localDomains` on Firefox. All other traffic went to a dead proxy (`127.0.0.1:9`), except for three deliberate network runs: the Chrome Web Store install attempt and the two policy and External Extensions attempts, which could reach Google's update service.
- Load average: the host has 12 cores. The 1-minute load at the start of each run was 1.1–3.4 in the 10-second efficiency batch, 1.2–4.6 in the fidelity, handoff and tuning batch, 1.8–6.6 in the 60-second efficiency batch, 4.4–6.9 in the field-trial and frame-limit runs, and 1.8–56 in the harness-setup runs, which overlapped a large build. Load above about 4 came from processes outside E15. Memory ranges stayed within 5% across these loads. CPU and timing figures are compared only within one batch.

### Keeping Chrome off the user's Google state

Branded Chrome reaches outside its `--user-data-dir` in three ways that unbranded Chromium does not. E15 found them from source and from a before-and-after listing of `~/Library/Application Support/Google`, `~/Library/Google`, `~/Library/Caches/Google`, `~/Library/LaunchAgents`, `~/Library/Preferences/com.google.*` and `launchctl list`.

| Side effect | Source | Mitigation used | Verified |
| --- | --- | --- | --- |
| The updater is registered and woken 19 s after launch and every 5 h | `chrome_browser_main.cc`, `SchedulePeriodicTasks` (`EnsureUpdater`, `WakeAllUpdaters`) | `--disable-updater-scheduler` | The updater's log shows only its own hourly runs, none started by a browser E15 launched, and the `launchctl` listing did not change |
| Crashpad writes `settings.dat` in the default `Chrome/Crashpad` directory, whatever `--user-data-dir` says ([crbug 40447560](https://crbug.com/40447560)) | `chrome_paths.cc`, `DIR_CRASH_DUMPS` | `BREAKPAD_DUMP_LOCATION=.work/e15/crashpad` | Crashpad files appear under the scratch directory only |
| RLZ rewrites `~/Library/Application Support/Google/RLZ/RlzStore.plist` on every lock release. No switch or policy disables it | `rlz_value_store_mac.mm` uses `NSSearchPathForDirectoriesInDomains` | `CFFIXED_USER_HOME=.work/e15/home` for branded launches | The store appears under the scratch home. The identity probe found no page-visible difference with and without it |

The first two launches ran before these mitigations. They rewrote `RLZ/RlzStore.plist` (294 bytes, same size) and `Chrome/Crashpad/settings.dat` (40 bytes, same size) in the user's real `Application Support/Google`. Those two files cannot be restored, because their earlier content was not saved. Their hashes after that first launch were recorded, and both files stayed byte-identical through the rest of E15. Apart from GoogleUpdater's own hourly runs and a Home Manager activation, no other path in the listing changed (see Files written outside the scratch directory). Nothing E15 ran touched the user's Chrome profile, GoogleUpdater, Keystone or their launch agents.

A broker that adopts real Chrome must set all three mitigations on every launch.

## 1. Identity and tells with no window

### Method

`benchmark/real_chrome/fixtures/identity.html` records each value below in the page, in a dedicated worker, a shared worker and a service worker, and in the request headers the fixture server sees. The fixture answers with an `Accept-CH` header that asks for every high-entropy hint. Each configuration opened the fixture five ways:

- undriven, with the URL on the command line;
- driven, with `Target.createTarget("about:blank")` followed by `Page.navigate`;
- driven, with `Target.createTarget(url)`;
- driven, with `Emulation.setUserAgentOverride` on the page session;
- driven, with the override applied by a browser-level auto-attach listener to every page, iframe and worker session, and with the native metadata read from the undriven browser.

Reads used `Page.createIsolatedWorld` and `Runtime.evaluate` with a `contextId`, never `Runtime.enable`. E14's tells matrix (`tells.html`, the E11 and E6 input plan of 75 mouse steps, 5 keys and 6 wheel steps, and the named controls) then ran unchanged on stock and identity configurations of real Chrome, with three driven repeats each. The patched build ran as the anchor.

Identity switches for real Chrome were `--window-size=1440,900`, `--screen-info={0,0 1512x982 … colorDepth=30 isInternal=1 workAreaTop=32}` (in device pixels at DPR 2), `--force-color-profile=display-p3-d65`, `--disable-blink-features=AutomationControlled` and a Chrome `--user-agent`. The patched build used E14's identity switches.

### What real Chrome already gets right

Branded Chrome reports what a desktop Chrome on this Mac reports, without any switch:

- `userAgentData.brands` is `Not:A-Brand` 8, `Chromium` 156, `Google Chrome` 156. Chrome for Testing and unbranded Chromium lack the `Google Chrome` brand. This is the one identity fact that only a Google-branded build, or a patch, provides.
- `navigator.plugins` lists the five PDF viewers, `mimeTypes` lists `application/pdf` and `text/pdf`, and `window.chrome` has `app`, `csi` and `loadTimes`.
- WebGL reports `Google Inc. (Apple)` and `ANGLE (Apple, ANGLE Metal Renderer: Apple M4 Pro, …)`. WebGPU reports `apple` / `metal-3`.
- `hardwareConcurrency` 12, `deviceMemory` 16, `Intl` and the time zone, the font probe and the battery match the host.
- `Notification.permission` is `default` and the notifications permission query says `prompt`.
- `navigator.storage.estimate()` reports a 10 GiB quota in every configuration. That comes from `kStaticStorageQuota`, which is on by default, so it is not a headless tell.

### Tells and their fixes

| Tell | Stock real Chrome | Fix with switches, policies or CDP | Needs a patch? |
| --- | --- | --- | --- |
| `HeadlessChrome` in `navigator.userAgent` (page and all workers) and in `Sec-CH-UA`-free `User-Agent` headers | Present | `--user-agent` with the Chrome string removes it everywhere | No, but see the next row |
| High-entropy UA data when `--user-agent` is set | — | None. The switch blanks every high-entropy value by design (`user_agent_utils.cc`, `kUACHOverrideBlank`): `fullVersionList` `[]`, `platformVersion`, `architecture`, `bitness` and `fullVersion` `""`, `formFactors` `[]`, and the matching `Sec-CH-UA-*` headers are empty | — |
| A consistent UA in every context | — | `Emulation.setUserAgentOverride` without the switch fixes the page and the dedicated worker. Shared and service workers still report `HeadlessChrome`. `Network.setUserAgentOverride` on their auto-attached sessions changes only their request headers. With the switch and the override together, the page, the dedicated worker and the headers are complete, but shared and service workers return an empty `fullVersionList` and blank `platformVersion` | **Yes**. E13 patch 0004 gates the `Headless` token, after which no override is needed |
| `navigator.webdriver` | `true` when driven | `--disable-blink-features=AutomationControlled`: `false`, as undriven | No |
| `history.length` 2 and `push` activation on the first page | Present with `about:blank` then `Page.navigate` | `Target.createTarget` with the URL: `history.length` 1 and `replace` activation, as undriven. Verified on real Chrome and on the patched build | No. The driver needs the URL when it creates the tab |
| Default headless screen 800×600 and window 756×556 | Present | `--screen-info` and `--window-size` | No |
| P3 colour gamut | `false` | `--force-color-profile=display-p3-d65`: `true` | No |
| HDR (`dynamic-range: high`) | `false` | None in real Chrome: `--screen-info` accepts `hdrMaxLuminanceRelative` only with E13's patch | Yes, if a page compares HDR with the model |
| 120 Hz frame cadence | See section 5 | None | Yes (E13 `UseDisplayRefreshRateForTimer`) |
| Fake media devices with labels (`Fake Default Audio Input`, `fake_device_0`, `Fake Audio Output 1`), camera and microphone permissions `granted` | Present | Caused by the two fake-media switches this experiment requires. Without them headless Chrome would expose the real devices and could raise a TCC prompt | Not a patch question. A product would need its own media policy |
| `speechSynthesis.getVoices()` | 0 at first read; 19 or 199 voices once loaded, varying by run, driven or not | None needed. The count depends on timing, not on driving | No |
| Languages | `en-US`, `en` | Already matches a default Chrome. The patched build reports only `en-US` | No |
| `navigator.webdriver` in workers | `undefined` | Not a tell: Blink exposes `NavigatorAutomationInformation` only on `Navigator`. E14's "page and worker" row describes the page value | No |

E14's driven-path matrix gave the same result on real Chrome as on Chrome for Testing:

| Probe | Real Chrome stock | Real Chrome identity | Patched C identity |
| --- | --- | --- | --- |
| Inspector traps, foreign stack frames, new globals, document attributes, debugger pauses | 0 | 0 | 0 |
| Press `buttons` / `pressure` | 1 / 0.5 | 1 / 0.5 | 1 / 0.5 |
| `pointerrawupdate` events for 75 sent moves | 71 | 71 | 71 |
| Trusted `pointermove` events (largest coalesced count) | 64–69 (2) | 62–66 (2) | 60 (3) |
| `pointermove` handler latency, median | 24–32 ms | 20–35 ms | 13 ms |
| `wheel` handler latency, median | 76–121 ms | 100–141 ms | 48 ms |
| `pointerdown` / `keydown` latency, median | 0.2–3.3 / 0.2–0.6 ms | 0.2–0.5 / 0.2–0.3 ms | 2.2 / 0.2 ms |
| Sec-Fetch on the driver's navigation / on a click | `none`, `?1` / `same-origin`, `?1` | same | same |
| `document.hasFocus()` driven / undriven | true / true | true / true | true / true |

The controls behaved as in E14: `Runtime.enable` triggered the inspector traps, `Runtime.addBinding` and main-world init scripts added globals, and main-world DOM calls left three foreign frames. The driver avoids all of them.

## 2. Widevine with no window

E14's `eme.html` ran twice per configuration with the dead proxy, so no CDM could be downloaded. No DRM content was loaded.

| Configuration | Widevine `requestMediaKeySystemAccess` | Session | Clear Key |
| --- | --- | --- | --- |
| Real Chrome, stock and identity (4 launches) | Granted for MP4, WebM and `SW_SECURE_CRYPTO`, in 8–17 ms. `SW_SECURE_DECODE`, `HW_*`, persistent licences and distinctive identifiers were rejected, as on a desktop Chrome on macOS. `decodingInfo` agreed | `createMediaKeys` 75–150 ms, `generateRequest` 2–4 ms, `license-request` message of 2 bytes (the service-certificate request). `getStatusForPolicy` returned `usable` | Granted |
| Patched C (2 launches) | Rejected in under 10 ms with Chromium's generic message, as in E14 | — | Granted |

Real Chrome ships Widevine 4.10.3112.0 inside its framework (`Libraries/WidevineCdm`), the same CDM version Firefox downloaded in E14. It works on first use, offline and headless, with no component update. This closes the one feature gap E14 left on Engine C, at no cost. Whether licence servers accept it was not tested: it needs real DRM content.

## 3. Extensions

### Loading

| Method | Result on real Chrome |
| --- | --- |
| `--load-extension` | Ignored. Google-branded builds compile the switch out (`extension_service.cc`), and `--disable-features=DisableLoadExtensionCommandLineSwitch` does not bring it back |
| CDP `Extensions.loadUnpacked` | Works on the browser target over the pipe, with or without `--enable-unsafe-extension-debugging`. Both extensions loaded and ran. The IDs are derived from the path (`jblhgadj…`, `khdcihbh…`), not the Web Store IDs |
| Persistence of a CDP-loaded extension | None. After a relaunch on the same profile, `Extensions.getExtensions` was empty, so the broker must load the extensions on every launch. They also never auto-update: the broker would have to fetch new CRXs itself |
| Chrome Web Store install in the scratch profile | Not possible headless. After the EU consent page ("Reject all"), the click on "Add to Chrome" was accepted, but the confirmation dialog is browser UI that headless mode cannot show or accept. Nothing was installed after 12 s. Chrome 156 has no command-line auto-confirm: the only auto-confirm is a test-only C++ scope |
| `ExtensionInstallForcelist` through a scratch-scoped mechanism | Not possible. A `com.google.Chrome.plist` in the `CFFIXED_USER_HOME` scratch home was never read: `chrome://policy` showed the policy as unset. Chrome reads policy through `cfprefsd`, which ignores `CFFIXED_USER_HOME`. Even in the real user domain, the Mac loader treats non-forced values as recommended (`policy_loader_mac.mm`), and `ExtensionInstallForcelist` has no recommended level. The command-line `--policy` provider is Android-only |
| External Extensions JSON in the scratch home | Not picked up |
| Admin-scoped policy (managed preferences, MDM profile) | Out of scope and not tested. It is the only supported way to force-install a Web Store extension on macOS, and it would apply to the user's own Chrome as well |

`chrome://policy` also shows the full list of command-line switches. A page cannot read it.

### Blocking: uBlock Origin Lite against uBlock Origin

`benchmark/real_chrome/fixtures/blocking.html`, served as `http://news.example.com`, loads 15 ad and tracker URLs listed in EasyList, EasyPrivacy or Peter Lowe's list, plus 3 unlisted controls. It also carries 12 elements matched by generic EasyList cosmetic filters that appear verbatim in both uBO's and uBO Lite's bundled lists, plus 2 unmatched controls. Two earlier fixture versions were discarded:

- Three listed hosts (`www.google-analytics.com`, `connect.facebook.net`, `bat.bing.com`) are HSTS-preloaded, so the browser upgraded the plain-HTTP fixture URLs and they failed even without an extension.
- On a loopback page, uBO honours EasyList's own `@@://127.0.0.1$generichide` and `@@://localhost$generichide` exceptions and hides nothing. uBO Lite's converted rulesets drop that exception.

| Configuration (2 runs each, identical) | Listed requests blocked | Controls loaded | Cosmetic targets hidden | Cosmetic controls hidden |
| --- | --- | --- | --- | --- |
| Real Chrome, no extension | 0 / 15 | 3 / 3 | 0 / 12 | 0 / 2 |
| Real Chrome, uBO Lite, default `optimal` mode | 15 / 15 | 3 / 3 | 0 / 12 | 0 / 2 |
| Real Chrome, uBO Lite, `complete` mode | 15 / 15 | 3 / 3 | 12 / 12 | 0 / 2 |
| Official Firefox, no extension | 0 / 15 | 3 / 3 | 0 / 12 | 0 / 2 |
| Official Firefox, uBlock Origin 1.75.0 defaults | 15 / 15 | 3 / 3 | 12 / 12 | 0 / 2 |

uBO Lite registers generic cosmetic filters only in `complete` mode. The default `optimal` mode applies network rules and site-specific cosmetic filters. The broker can switch the mode without UI by sending uBO Lite's own `setDefaultFilteringMode` message from its dashboard page. The host permission that mode needs is granted at load, because the manifest asks for `<all_urls>`. uBO Lite's managed-storage setting `defaultFiltering` would be the policy route, but managed storage comes from the same unreachable policy loader.

On this fixture the two blockers are equivalent once uBO Lite is in `complete` mode. What the fixture does not cover is where the two are known to differ: uBO's dynamic filtering, CNAME uncloaking on Firefox, `$removeparam` and `$csp` breadth, scriptlets that need runtime state, and list updates between extension releases. Those are documented limits of MV3 and of uBO Lite, not measured here.

Memory with uBO Lite at 20 tabs: see section 4.

## 4. Efficiency

### Method

E11's Chromium efficiency harness (`benchmark/chromium/efficiency.py`) and E6's Firefox harness (`e9_efficiency.py`) ran unchanged through `benchmark/real_chrome/efficiency_wrap.py`. The wrapper only puts each checkout first on `sys.path`, loads uBO Lite with `Extensions.loadUnpacked` after launch, adds uBlock Origin to the Firefox profile, and optionally overrides the settle time. Every Chromium-family launch also passed both fake-media switches. Firefox got the matching prefs (`media.navigator.streams.fake`, `media.navigator.permission.disabled`).

Each run opens 1, 5, 10 and 20 tabs of five local pages, one window per tab. Memory is the `phys_footprint` of all browser processes, sampled three times starting `settle` seconds after the last tab opened. Ten configurations ran in one batch, interleaved, with the order reversed in round 2, for three rounds. Tables give the median and the range.

A first batch that omitted the fake-media switches on Chromium was stopped after one round and discarded. Its memory matched the batch below within 0.5%.

### Memory sampled 10 s after the tabs open (the E11 and E14 method)

| Configuration | 1 tab | 5 tabs | 10 tabs | 20 tabs | Processes at 20 | Idle CPU at 20 (% of a core) | Fresh cold start (ms) | Warm cold start (ms) | `open_input_ready` (ms) | `click` (ms) |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| Real Chrome, stock, DPR 1 | 368 (366–372) | 784 (779–798) | 1295 (1289–1304) | **2333 (2321–2344)** | 26 | 2.0 | 461 (448–467) | 320 (304–322) | 329 (227–336) | 1229 (1199–1300) |
| Real Chrome, identity, DPR 1 | 373 (372–374) | 991 (986–998) | 1523 (1514–1529) | **2569 (2551–2569)** | 26 | 3.7 | 413 (399–435) | 302 (302–306) | 230 (227–255) | 1163 (1113–1221) |
| Real Chrome, identity, DPR 2 | 548 (547–551) | 1563 (1556–1643) | 2743 (2728–2743) | **4884 (4872–4885)** | 26 | 3.5 | 403 (398–466) | 314 (305–314) | 242 (234–328) | 1273 (1191–1297) |
| Real Chrome, identity, DPR 2, uBO Lite | 589 (578–593) | 1704 (1703–1713) | 2856 (2852–2899) | **5109 (5108–5130)** | 26 | 4.5 | 758 (728–1328) | 573 (565–582) | 246 (229–285) | 1207 (1188–1247) |
| Patched C, stock, DPR 1 | 284 (281–290) | 514 (512–515) | 760 (760–767) | **1412 (1390–1432)** | 27 | 4.8 | 689 (670–1142) | 365 (364–379) | 294 (266–374) | 1253 (1120–1403) |
| Patched C, identity, DPR 1 | 285 (284–288) | 655 (655–716) | 941 (939–941) | **1514 (1514–1544)** | 27 | 5.5 | 1092 (655–1278) | 349 (333–361) | 172 (166–174) | 1001 (993–1049) |
| Patched C, identity, DPR 2 | 370 (366–372) | 816 (814–826) | 1238 (1184–1242) | **2023 (1957–2048)** | 27 | 6.0 | 526 (523–530) | 356 (336–366) | 173 (169–180) | 1015 (986–1039) |
| Official Firefox, DPR 1 | 1043 (1026–1118) | 1220 (1196–1271) | 1414 (1391–1462) | **1859 (1817–1882)** | 10 | 3.9 | 1459 (974–1489) | 1280 (1278–1305) | 382 (372–398) | 560 (539–570) |
| Official Firefox, DPR 2 | 1147 (1083–1154) | 1462 (1425–1467) | 1860 (1832–1880) | **2655 (2633–2692)** | 13 | 4.3 | 1239 (1126–1379) | 1101 (1070–1256) | 414 (319–420) | 580 (531–581) |
| Official Firefox, DPR 2, uBlock Origin | 1249 (1244–1254) | 1563 (1556–1564) | 1971 (1968–1977) | **2808 (2807–2814)** | 10 | 3.8 | 1829 (1794–1917) | 1825 (1808–1855) | 365 (346–392) | 564 (533–573) |

Memory is MiB of `phys_footprint`. The `ps` RSS sum is lower than the footprint for real Chrome (4011 MiB at 20 tabs, DPR 2).

`open_input_ready` and `click` come from different drivers on Chromium (E11's CDP harness) and on Firefox (E6's honest driver), so they compare builds within an engine, not across engines.

### Steady state (60 s settle)

The same batch ran again with a 60-second settle, for two rounds, interleaved as above. It ran E11's harness unchanged except for the settle time.

| Configuration | 1 tab | 5 tabs | 10 tabs | 20 tabs | Idle CPU at 20 (% of a core) |
| --- | --- | --- | --- | --- | --- |
| Real Chrome, identity, DPR 1 | 364 (362–366) | 899 (898–900) | 1428 (1424–1433) | **2489 (2477–2500)** | 0.9 |
| Real Chrome, identity, DPR 2 | 545 (544–546) | 1528 (1527–1529) | 2620 (2618–2623) | **4754 (4751–4758)** | 1.2 |
| Real Chrome, identity, DPR 2, uBO Lite | 579 (579–580) | 1535 (1466–1603) | 2668 (2585–2751) | **4892 (4786–4998)** | 1.1 |
| Patched C, identity, DPR 1 | 286 (284–287) | 636 (633–639) | 930 (916–944) | **1509 (1500–1518)** | 2.1 |
| Patched C, identity, DPR 2 | 365 (362–368) | 781 (780–782) | 1126 (1117–1135) | **1890 (1885–1894)** | 1.3 |
| Official Firefox, DPR 1 | 936 (892–981) | 1208 (1188–1228) | 1418 (1415–1422) | **1842 (1820–1864)** | 2.6 |
| Official Firefox, DPR 2 | 1067 (1014–1120) | 1398 (1356–1439) | 1843 (1825–1861) | **2644 (2610–2678)** | 2.7 |
| Official Firefox, DPR 2, uBlock Origin | 1035 (921–1149) | 1465 (1361–1568) | 1872 (1774–1968) | **2648 (2645–2650)** | 2.3 |

Sixty seconds did not release real Chrome's peak in this harness: 4754 MiB against 4884 at 10 s. The patched build and Firefox lost 0–7%. The blockers cost little at steady state: uBO Lite added 138 MiB (3%) to real Chrome, and uBlock Origin added 4 MiB to Firefox.

### Real Chrome releases the paint peak only right after launch

`benchmark/real_chrome/tuning.py` opens 20 tabs of the same pages all at once, right after launch, and samples memory per process type at 0, 15, 30, 60 and 120 s after the last tab loaded:

| Configuration (DPR 2, identity) | Seconds after the 20th tab | Total (MiB), runs 1 and 2 | GPU process | Renderers |
| --- | --- | --- | --- | --- |
| Real Chrome, one window per tab | 0 | 6381, 6615 | 4703, 4954 | 1417, 1403 |
|  | 15 | 4846, 4899 | 3299, 3362 | 1260, 1254 |
|  | 30 | 2366, 2344 | 966, 966 | 1114, 1094 |
|  | 60 | 2172, 2152 | 834, 834 | 1062, 1044 |
|  | 120 | 2168, 2147 | 830, 830 | 1063, 1045 |
| Patched C, one window per tab | 0 | 3010, 3039 | 1401, 1417 | 1324, 1338 |
|  | 15 | 2444, 2391 | 865, 801 | 1266, 1273 |
|  | 30 | 2154, 2168 | 864, 869 | 977, 982 |
|  | 60 | 1921, 1920 | 733, 733 | 885, 879 |
|  | 120 | 1897, 1912 | 732, 733 | 865, 874 |
| Real Chrome, all tabs in one window | 0 | 1534, 1672 | 503, 614 | 888, 913 |
|  | 15 | 1226, 1260 | 199, 216 | 856, 871 |
|  | 30 | 1056, 1069 | 82, 89 | 804, 809 |
|  | 60 | 1035, 1046 | 75, 82 | 799, 802 |
|  | 120 | 1050, 1053 | 75, 81 | 816, 811 |

The browser, network and storage processes add 250–310 MiB to each total and barely change.

Both Chromium builds allocate a large GPU-process peak while 20 windows paint for the first time. In this flow both release it. Real Chrome's peak is 3.4 times the patched build's and takes 30–60 s to go, down to about 2160 MiB.

E11's harness and the tuning probe therefore disagree on real Chrome at steady state: 4754 MiB against about 2160. The probe can reproduce each trait of E11's flow on its own: `Page.enable` on every tab, detaching from tabs 2–20, opening each tab as `about:blank` and then navigating, and opening tabs in steps with a 5- and a 10-tab sample in between (about 24 s each in the probe). Two further setups open tabs 2–20 all at once, 60 s after launch. Every row ran twice except the three single-trait rows marked with one value. All rows use DPR 2, identity switches and 20 tabs.

| Setup | 120 s after the 20th tab: total (MiB) | GPU process (MiB) |
| --- | --- | --- |
| Real Chrome, all tabs at launch (the tuning baseline) | 2168, 2147 | 830, 830 |
| … with `Page.enable` on every tab | 2145 | 828 |
| … detached from tabs 2–20 | 2139 | 831 |
| … with `Page.enable` and detached | 2132 | 824 |
| … each tab `about:blank`, then `Page.navigate` | 2153, 2162 | 828, 813 |
| Real Chrome, tabs opened in E11's steps | **4152, 4171** | 2858, 2884 |
| Real Chrome, all four E11 traits together | **4064, 4112** | 2769, 2820 |
| Real Chrome, tabs 2–20 opened 60 s after launch | **4832, 4773** | 3490, 3495 |
| Real Chrome, tabs 2–20 opened 60 s after launch, all in one window | 1246, 1040 | 73, 76 |
| Real Chrome `--enable-field-trial-config`, tabs opened in E11's steps | 1895, 1902 | 733, 732 |
| Patched C, all four E11 traits together | 1897, 1951 | 731, 772 |
| Patched C, tabs 2–20 opened 60 s after launch | 1925, 1911 | 741, 728 |

These runs overlapped a large build outside E15: the 1-minute load ranged from 1.8 to 56 on 12 cores. Repeats agreed within 3% except in the one-window row, where the first run's 120-s sample included a 204 MiB on-device model service (see below).

Only timing matters. Real Chrome releases the GPU memory of windows that paint in the first seconds after launch. Windows opened 24 s or more after launch keep it for at least 120 s: about 3.5 GB in the GPU process at 20 windows. The driver's CDP calls make no difference. In E11's harness every extra window opens late: its command-timing phase runs first, and each sample takes about 34 s. Its 4754 MiB matches the late setup. The patched build, and real Chrome with the field-trial config, release it in every setup. All tabs in one window avoid it, because only one window paints.

In the two longest real-Chrome sessions, `OnDeviceModelService` started about 3 minutes after launch (55 and 204 MiB). It is the utility process for Chrome's on-device model. With the dead proxy it could not download a model, so what it would fetch and store with network access was not measured.

### The field-trial testing config

The difference between the builds comes from the field-trial testing config. Unbranded builds apply Chromium's `fieldtrial_testing_config.json` by default. Branded Chrome runs offline with no variations seed, so it uses its compiled defaults. Each switch moved one build to the other's behaviour (`benchmark/real_chrome/tuning.py`, 20 tabs opened at launch, DPR 2, two runs):

| Configuration | 10 s after the tabs (MiB) | About 48 s after (MiB) | GPU process at 48 s | Startup to first tab (ms) |
| --- | --- | --- | --- | --- |
| Real Chrome | 4902, 4867 | 2217, 2234 | 907, 908 | 417, 1044 |
| Real Chrome `--enable-field-trial-config` | 2592, 2610 | 2063, 2042 | 745, 747 | 1041, 487 |
| Patched C | 2471, 2461 | 2034, 2024 | 738, 738 | 1136, 1082 |
| Patched C `--disable-field-trial-config` | 5479, 5226 | 5156, 4938 | 3790, 3589 | 526, 458 |

With the config on, real Chrome's processes match the patched build's within 2%, whether the tabs open at launch or in steps (setup table above). Turning on four GPU-memory studies from the config one at a time (`SkiaGraphite`, `DiscardCompositionBackBuffersMac`, `GrCacheLimits`, `HideDelegatedFrameHostMac`), and all four together, changed neither number. The responsible study was not found. `--enable-field-trial-config` is not a free fix: it turns on every experiment in the testing config, some of them web-exposed. That leaves the browser unlike any group of real Chrome users, and its page-visible effects were not audited.

### What this means

A broker opens tabs throughout a session, not all in the first seconds after launch. Real Chrome's representative footprint at 20 tabs, one window each, is therefore E11's steady value: 4754 MiB at DPR 2 and 2489 at DPR 1. That is 2.5 times the patched build (1890) and 1.8 times official Firefox (2644) at DPR 2. The tuning probe's 2160 MiB is a best case that needs every window to open right after launch. Real Chrome reaches the patched build's footprint only with all tabs in one window, or with `--enable-field-trial-config`, whose page-visible effects were not audited.

The 10-second sample used by E11 and E14 is within 7% of the 60-second value for every build in E11's harness: the patched build and Firefox have released most of their peak by then, and real Chrome releases nothing after the first seconds.

## 5. Fidelity ceiling with no window

E11's fidelity harness (`benchmark/chromium/fidelity.py` at `d8a5de7`) ran unchanged, twice for each engine, with `--force 0.5`. Each run sends 60 pointer targets as about 5,700 CDP mouse steps at 8 ms spacing, then a plain drag, an intercepted drag and 5 keys. Both engines were at DPR 2 with their identity switches. Real Chrome also ran in its stock configuration.

| Signal | Real Chrome identity (2 runs) | Real Chrome stock (2 runs) | Patched C identity (2 runs) | What a physical mouse on desktop Chrome gives |
| --- | --- | --- | --- | --- |
| Idle rAF interval, quartiles (ms) | 16.7 / 16.7–33.3 / 58–67 | 16.7 / 16.8–33.4 / 67–75 | 16.6 / 16.7–49.9 / 33–54 | 8.3 at 120 Hz on this Mac |
| `pointermove` events for the plan | 3482, 3676 | 3532, 3554 | 1158, 1835 | One per frame, with the rest coalesced |
| Interval between `pointermove`s, median (ms) | 8.1 | 8.0–8.1 | 16–32 | Frame interval |
| `pointermove`s in one frame | Up to 9 or more; exactly 1 in 13–18% of frames | Same | 1 in 81%, 2 in 19% | 1 |
| Moves carrying more than one coalesced event | 41–48% | 44–46% | 85–91% | Most, at 120 Hz sampling |
| `pointerrawupdate` per `pointermove` | 1.38–1.43 | 1.39–1.42 | 2.8–4.5 | Several |
| rAF interval while moving, median (ms) | 33–67 | 50–67 | 17–33 | Frame interval |
| `pointermove` after the frame start, median (ms) | 20–38 | 23–39 | 4.5–15 | Small |
| `pressure` / `buttons` on press | 0.5 / 1 | 0.5 / 1 | 0.5 / 1 | Device value / 1 |
| `webkitForce` on `mousedown` | −1 | −1 | −1 | Device value |
| `screenX − clientX`, `screenY − clientY` on pointer events | 44, 163 | 44, 131 | 44, 163 | Window position |
| Same offset on plain drag events | 0, 0 on all but one event per run | 0, 0 on all but one | 44, 163 on every event | Window position |
| Same offset on intercepted drag events | 0, 0 | 0, 0 | 0, 0 | — |
| Trusted events, fractional timestamps | All trusted; 99% fractional | Same | Same | Same |

What switches cannot fix on real Chrome:

- **Pointer delivery.** CDP mouse events skip the input router's frame alignment, so the page receives every 8 ms step as its own `pointermove`, often several per frame, and the flood slows rAF to 30–60 ms. E13 patch 0003 (`DevToolsMouseThroughInputRouter`) routes them through the router and gives frame-aligned delivery with coalesced events. No switch or CDP method does this. `Input.dispatchMouseEvent` has no coalescing option, and sending one move per frame from the driver would give the page frame-aligned but uncoalesced events, which is also unlike a physical mouse.
- **Drag screen coordinates.** A plain drag reports screen coordinates equal to client coordinates, so `screenX − clientX` is 0 while pointer events report the window offset. E13 patch 0002 fixes the plain path. The intercepted path (`Input.dispatchDragEvent`) is wrong in both builds.
- **Frame rate.** Real Chrome's headless frame timer runs at 60 Hz, half the 120 Hz of this Mac's display. `--screen-info` has no refresh rate without E13 patch 0001, and `UseDisplayRefreshRateForTimer` is a patched feature. In this awake-display session the patched build's idle cadence was also mostly 60 Hz, so E13's 120 Hz result was not reproduced here.
- **Pressure and buttons are fine.** Real Chrome passes `force` through as `pressure` and sets `buttons`, like the patched build. `webkitForce` is −1 in both, as on a mouse without Force Touch.

## 6. Room for tuning

`benchmark/real_chrome/tuning.py` measures one technique at a time on real Chrome with the identity switches at DPR 2. Each run opens 20 local tabs, waits, measures memory and 10 s of idle CPU, applies the technique, then measures again. It records which lifecycle events, visibility changes and discards three of the pages saw. Every row ran twice. Both runs agreed within 2% on memory, so the table gives their mean. All 20 tabs open right after launch, so memory is the value about 48 s later, after real Chrome has released its GPU paint peak (section 4). The baseline is 2225 MiB and 2.4% of a core idle. For tabs opened later in a session the baseline is 4773–4832 MiB. Of the techniques below, only one window and `--enable-field-trial-config` were also measured in that case.

| Technique | 20-tab memory (MiB) | Change | Idle CPU (% of a core) | What a page can observe |
| --- | --- | --- | --- | --- |
| None (baseline) | 2225 | — | 2.3–2.5 | — |
| All tabs in one window (`newWindow: false`) | 1053 | **−53%**; −74 to −78% for tabs opened 60 s after launch (1040–1246 against 4773–4832) | 0.1–0.2 | Background tabs are `hidden`, with rAF stopped and timers throttled, as for a user's background tabs. Only the front tab is `visible`. The GPU process drops to 75–80 MiB |
| `--renderer-process-limit=4` | 1547 | −30% | 0.6–2.3 | Tabs share renderers, so one tab's long task delays the others. Here all 20 tabs are one site and collapsed into 2 renderers. With site isolation on, different sites still get separate processes, so real tabs save less |
| `--process-per-site` | 1562 | −30% | 0.6–2.5 | Same as above, for the same reason: one site |
| `Page.setWebLifecycleState` frozen on 19 tabs, then active | 2050 | −8% | 0.1–0.2 while frozen | `visibilitychange` to `hidden`, `freeze`, then `resume`, and the page stays `hidden` after it resumes |
| `--enable-field-trial-config` | 2052 | −8%; −54% for tabs opened in steps (1895–1902 against 4152–4171) | 0.7–2.3 | Turns on every study in Chromium's testing config. Not audited; see section 4 |
| `Memory.forciblyPurgeJavaScriptMemory` | 2080 | −7% | 0.2 | Breaks the page: its V8 contexts are gone, and later evaluations fail with "Cannot find context" |
| `HeapProfiler.collectGarbage` | 2222 | 0 | 2.4 | None found. Weakly held probe objects were already collected in the baseline |
| `Memory.simulatePressureNotification` critical | 2300 | +3% | 2.3–2.4 | None found |
| Background trim (`--disable-background-networking`, `--disable-component-update`, `--disable-default-apps`, `--disable-features=Translate,OptimizationHints,MediaRouter,DialMediaRouteProvider,AutofillServerCommunication`) | 2204 | −1% | 0.6–3.6 | None expected |
| Discarding (`chrome://discards`, memory saver) | — | Not possible | — | Chrome refuses: every driven tab reports "Tab is currently using DevTools", and the front tab also reports "recently visible". Discarding needs the broker to detach from idle tabs. A discarded page reloads with `document.wasDiscarded` true |

The patched build gains the same way: one window gives 818–836 MiB against 2024–2034 MiB.

In every run with one window per tab, on both builds, the page in the last window opened fired `visibilitychange` and reported `hidden`, while the sampled earlier windows stayed `visible`. The cause was not traced. A driver that relies on its tabs staying visible should check this.

Startup is not tunable in a useful way. Launch to the first tab's first script took 380–1140 ms in every configuration of the tuning batch. The spread came from run order and host load, not from switches. Under the external load of the setup runs it reached 4.4 s on real Chrome and 11 s on the patched build.

For streaming, see section 7: JPEG quality and viewer size change bandwidth and CPU, not frame rate. `everyNthFrame` cuts frames but adds 0.7 s to every input-to-frame response.

## 7. Handoff stream

E13's `measure-handoff.py` ran unchanged through `benchmark/real_chrome/handoff_wrap.py`, which only changes the stream parameters. Each run animates a canvas with rAF and streams it for 10 s with `Page.startScreencast` (JPEG, `maxWidth`/`maxHeight` = viewer). It then measures input-to-frame latency over 20 mouse presses and 20 key presses on a page that scrolls by 200 px on each press. Two runs per row.

| Configuration | Frames per second | Frame gap median / p95 (ms) | JPEG size (KiB) | CPU while streaming (% of a core) | Press-to-frame latency, mouse / key median (ms) |
| --- | --- | --- | --- | --- | --- |
| Real Chrome, q70, 1920×1080 | 19.5, 22.2 | 12–13 / 140–141 | 19.4–19.6 | 37–41 | 24–25 / 25 |
| Patched C, q70, 1920×1080 | 57.4, 65.7 | 16.5–16.6 / 17.5–48.6 | 18.8–19.4 | 59–69 | 25–28 / 25–26 |
| Real Chrome, q50 | 18.3, 22.0 | 14–16 / 137–140 | 16.7–17.0 | 35–39 | 23–25 / 23–25 |
| Real Chrome, q90 | 19.5, 16.9 | 13–14 / 140–147 | 22.3–23.9 | 33–36 | 25 / 25 |
| Real Chrome, 1280×800 viewer (1280×723 frames) | 18.6, 16.9 | 13–45 / 138–143 | 9.6–10.0 | 21–24 | 18 / 17–18 |
| Real Chrome, `everyNthFrame: 2` | 8.7, 10.9 | 100–132 / 171–203 | 18.6–19.1 | 25–27 | **670–737 / 682–721** |
| Real Chrome, `--disable-gpu-vsync` | 24.5, 22.4 | 14–16 / — | — | 24–32 | 17–19 / 19 |
| Real Chrome, `--disable-frame-rate-limit` (with or without the vsync switch) | **0 while animating** | — | — | 72–95 | 17–21 / 18–19 |

The last two rows ran at a host load of 5.8–6.6, against 1.4–3.2 for the rows above, so their CPU figures are not comparable. `--disable-frame-rate-limit` is not usable: rAF fires every 0.1–0.2 ms, which any page can see, and the capturer sends no frame of the animating page. `--disable-gpu-vsync` leaves rAF at 16.7 ms and raises the rate only slightly, within the run-to-run spread of the stock rows.

The page saw nothing of the stream in any run: `visibilityState` stayed `visible`, no `visibilitychange`, `freeze`, `resize` or focus events fired, and rAF stayed at its idle median of 16.7 ms while streaming.

Real Chrome's stream arrives in bursts: frames come about 13 ms apart, then the stream stalls for about 140 ms. E13 measured the same stock rate (17–19 fps) with the display asleep, and traced the patched build's 3.4× higher rate to its 120 Hz frame timer. Neither JPEG quality nor viewer size changes the frame rate. They change only bytes and CPU, which scale with the frames sent. Latency is the same on both builds, because a press produces one changed frame whatever the steady rate.

## 8. Upkeep

### CDP stability

The protocol definitions in the 156 source (`third_party/blink/public/devtools_protocol/domains/*.pdl` and V8's `js_protocol.pdl`, from the patched build's 156.0.8078.80 tree) classify the methods the Chromium prototypes and this harness use.

| Status | Methods |
| --- | --- |
| Stable | `Target.createTarget`, `attachToTarget`, `setAutoAttach`, `detachFromTarget`, `closeTarget`, `getTargets`, `setDiscoverTargets`; `Page.navigate`, `enable`, `getFrameTree`, `createIsolatedWorld`, `addScriptToEvaluateOnNewDocument`, `captureScreenshot`, `setInterceptFileChooserDialog`, `handleJavaScriptDialog`, `setLifecycleEventsEnabled`, `loadEventFired`; `Runtime.evaluate`, `runIfWaitingForDebugger`; `Input.dispatchMouseEvent`, `dispatchKeyEvent`; `Emulation.setUserAgentOverride`, `setDeviceMetricsOverride`; `Network.setUserAgentOverride`; `DOM.getBoxModel`, `describeNode`; `Browser.getVersion`, `close` |
| Experimental | `Page.startScreencast`, `stopScreencast`, `screencastFrameAck`, `screencastFrame`; `Page.setWebLifecycleState`; `Input.insertText`, `dispatchDragEvent`, `setInterceptDrags`, `dragIntercepted`; `Target.attachedToTarget`; `Emulation.setFocusEmulationEnabled`; `Browser.setDownloadBehavior`, `getWindowForTarget`, `setWindowBounds`; `Accessibility.getFullAXTree`; the whole `Extensions`, `Memory` and `HeapProfiler` domains |

Puppeteer and Playwright depend on most of the experimental methods above, so a breaking change would be visible upstream before it reached live-web. The riskiest dependency for real Chrome specifically is the `Extensions` domain: it is new, experimental, and the only way to load an extension into branded Chrome without admin policy.

The pipe, `--headless` and the switches used here all exist in Chrome's shipped code paths. Two switches matter more on real Chrome than on a patched build, because Google can change them in any release:

- `--disable-blink-features=AutomationControlled` is a Blink runtime-feature switch, not a supported flag.
- `--disable-updater-scheduler` keeps the updater from being woken. If it went away, the broker would wake the user's updater.

### Auto-updates during a session

The bundle keeps the previous version next to the current one: `Versions/156.0.8078.48` and `Versions/156.0.8078.74`, with `Current` pointing at the newer one. The app is owned by the user, so GoogleUpdater can update it without an administrator. An update installs a new `Versions/<new>` directory and moves the `Current` link. The process list shows helpers running from the versioned path (`…/Versions/156.0.8078.74/Helpers/…`), so a running session should keep its version until it relaunches. That is inferred from the layout: no update happened during E15. The next launch picks up the new version. Its Chrome version, its UA string and possibly its CDP behaviour can change between two launches without warning. The broker should therefore record the bundle version at every launch. E15 saw no update: the version was 156.0.8078.74 at the start and at the end.

Real Chrome cannot be pinned. A broker cannot stop the user's updater without changing the user's system, which is out of bounds, and it cannot keep an old version without copying the app. A patched build, or a Firefox copy that live-web ships, changes only when live-web changes it.

## Side-by-side

Values measured in E15 unless marked. "E14" means taken from that report on the same host and not re-measured here. Memory is the median `phys_footprint` at 20 tabs.

| | Firefox, patched (E6 patches) | Firefox, official | Chromium, patched (E13) | Real Chrome |
| --- | --- | --- | --- | --- |
| Driver | Privileged WebExtension Experiment | Same | CDP over the pipe | CDP over the pipe |
| Build and pinning | Own build; pinned | Mozilla build; pinned copy | Own build (4 h 47 min, E13); pinned | None; Google updates it between launches |
| Writes outside the profile | `~/Library/Caches/Mozilla/updates/<app path>`, crash Glean store (E14) | Same, seen again in E15 | Nothing (E14) | Updater, Crashpad and RLZ unless the three mitigations are set |
| Driven-path tells | `Sec-Fetch-Site: same-origin` on the driver's navigation (E14) | Same, plus `buttons` 0 and `pressure` 0 on presses (E14) | None with the identity switches | None with the switches; `webdriver` and `history.length` fixed by switch and by `createTarget(url)` |
| UA in every context | Native | Native | Native Chrome, with `Google Chrome` brand (patch 0004) | Inconsistent: blank hints with `--user-agent`, or `HeadlessChrome` in shared and service workers with a CDP override |
| HDR, 120 Hz | Not measured | Not measured | Yes (patch 0001) | No |
| Widevine | Downloads on first use, 1.1–1.3 s; hangs 60 s offline (E14) | Same (E14) | None | Bundled, works offline |
| Content blocker | Full uBlock Origin | Full uBlock Origin: 15/15, 12/12 | uBO Lite by CDP load (not run on C) | uBO Lite by CDP load each launch: 15/15, 12/12 in `complete` mode |
| 20 tabs, 10-s sample, DPR 1 / DPR 2 (MiB) | 1431 / 2277 (E14) | 1859 / 2655 | 1514 / 2023 | 2569 / 4884 |
| 20 tabs, 60-s settle, DPR 1 / DPR 2 (MiB) | — | 1842 / 2644 | 1509 / 1890 | 2489 / 4754 |
| 20 tabs opened right after launch, 120 s, DPR 2 (MiB) | — | — | 1897–1912 | 2147–2168 |
| 20 tabs in one window, DPR 2 (MiB) | — | — | 818–836 | 1040–1053; 1246 once with the on-device model service |
| Blocker cost at 20 tabs, DPR 2, 60-s settle | — | uBlock Origin: +4 MiB | — | uBO Lite: +138 MiB (+3%) |
| One tab, DPR 2 (MiB) | — | 1147 | 370 | 548 |
| Fresh cold start (ms) | — | 1239 | 526 | 403 |
| Pointer delivery | Heavy coalescing in headless (E14) | Same (E14) | Frame-aligned, coalesced (patch 0003) | One event per CDP step, up to 9 per frame |
| Drag screen coordinates | Not measured | Not measured | Right on plain drags (patch 0002) | Equal to client coordinates |
| Press `buttons` / `pressure` | 1 / 0.5 (E14) | 0 / 0 (E14) | 1 / 0.5 | 1 / 0.5 |
| Handoff stream | Not measured | Not measured | 57–66 fps, about 25 ms latency | 18–22 fps in bursts, about 24 ms latency |
| CDP or driver risk | Own Experiment API | Same | Experimental CDP methods; own patches to rebase | Same CDP methods, plus `Extensions.loadUnpacked`; no rebase, but no control over the version |

## Recommendation

Do not make real Chrome the primary engine. Its fixed ceiling covers four things: UA consistency across workers, frame-aligned pointer input, drag screen coordinates, and 60 Hz frames with a 20 fps stream. Those are what E13's four patches fix, and no launch switch or policy reaches them. It also makes the browser's version, and the user's Google state, depend on the user's machine. A broker can contain the side effects but cannot pin the version. With one window per tab it also needs 2.5 times the patched build's memory at 20 tabs, because it keeps the GPU memory of every window opened after its first seconds.

Real Chrome is worth keeping as an optional engine for one job: pages that need Widevine. There it is the only Chromium build that works with no build and no licence, offline, on first use. If live-web adds it, the evidence here sets these conditions:

- Set `--disable-updater-scheduler`, `BREAKPAD_DUMP_LOCATION` and `CFFIXED_USER_HOME` on every launch, and record the bundle version at every launch.
- Create tabs with `Target.createTarget(url)` and pass `--disable-blink-features=AutomationControlled`.
- Choose a UA strategy knowing that neither is complete: `--user-agent` (no `HeadlessChrome`, but blank client hints everywhere), or a native-metadata CDP override (complete in pages and dedicated workers, wrong in shared and service workers).
- Load uBO Lite with `Extensions.loadUnpacked` on each launch, set it to `complete`, and ship and update its CRX with live-web.
- Put all tabs in one window, or expect about 4.8 GB at 20 tabs and DPR 2. Measure memory with tabs opened during the session, not all at launch, or real Chrome looks 2.2 times smaller than it is.

Between patched Chromium and Firefox, E15 changes one input to the engine choice. With a 60-second settle, patched Chromium used 1890 MiB at 20 tabs and DPR 2 against official Firefox's 2644 (−29%), and 1509 against 1842 at DPR 1 (−18%). The 10-second sample gives the same order, so E14's memory conclusion holds. The rest of the comparison stands as E14 left it.

## Open gaps

1. No licence server was contacted, so whether real Chrome's headless CDM is accepted for playback (VMP, host verification) is untested.
2. The field-trial study that releases the GPU peak in unbranded builds was not found. Four GPU-memory candidates were ruled out. Why branded Chrome releases it only for windows opened in the first seconds was not traced.
3. `--enable-field-trial-config` was measured for memory only. Its page-visible effects were not audited.
4. The renderer-limit and process-per-site gains come from a fixture where all 20 tabs share one site. A multi-site tab set was not measured.
5. Real-input baselines for pointer coalescing, frame cadence and drag coordinates need a physical mouse on a visible window, which E15 forbids. The "physical mouse" column in section 5 describes Chromium's documented behaviour, not a measurement.
6. The patched build's idle cadence was mostly 60 Hz in this awake-display session, unlike E13's 120 Hz result with the display asleep. The cause was not traced.
7. The last window in a 20-window run reported `hidden` on both builds. The cause was not traced.
8. No Chrome update happened during E15, so the in-session behaviour of an update is inferred from the bundle layout.
9. uBO Lite's blocking was compared on one fixture. Dynamic filtering, CNAME uncloaking, `$removeparam`, `$csp` and scriptlets were not tested.
10. Admin-scoped policy (managed preferences, MDM) was out of scope, so force-installed, auto-updating extensions on real Chrome were not tried.
11. Whether real Chrome releases the retained GPU memory later than 120 s, under memory pressure, or when windows close was not measured.
12. `OnDeviceModelService` started in the longest real-Chrome sessions. What it downloads and stores with network access, and which switch or policy stops it, was not tested.
13. Firefox was not measured with all tabs in one window, so the one-window gain has no Firefox counterpart here.

## Files written outside the scratch directory

- The two first launches of real Chrome, before the mitigations, rewrote `~/Library/Application Support/Google/RLZ/RlzStore.plist` and `~/Library/Application Support/Google/Chrome/Crashpad/settings.dat` (see Conditions). Their content after that launch was hashed. They stayed byte-identical to the end, and no later launch changed their modification times.
- GoogleUpdater's files in `~/Library/Application Support/Google/GoogleUpdater/` changed during E15. Its log shows that every run came from the user's own launch agent (`com.google.GoogleUpdater.wake`, `--wake-all` every hour, parent launchd), at the same minute of every hour as before E15 started. None came from a browser E15 launched. It installed nothing: Chrome stayed at 156.0.8078.74.
- `~/Library/LaunchAgents/org.nix-community.home.t3-code-visuals.plist` was rewritten at 11:26 UTC by a Home Manager activation outside E15. No Google launch agent changed, and the `launchctl` listing was the same at the start and the end.
- Firefox created `~/Library/Caches/Mozilla/updates/Users/…/.work/e15/apps/Firefox/` (an empty `.parentlock` and empty `updates/0` and `updates/downloading` directories) for the copy E15 ran. Only `updates/Applications/Zen` existed before, so the `updates/Users` tree was removed after the runs.
- Firefox's crash-reporting Glean store in `~/Library/Application Support/Firefox/Crash Reports/glean/` was last updated at 16:21 UTC, during the Firefox runs. The directory predates E15, so it was left in place. No crash report was written.
- `~/Library/Preferences/org.mozilla.camoufox.plist` changed at 15:53 UTC. It belongs to the user's running live-web broker, not to the Firefox copy E15 ran (`org.mozilla.nightlyunofficial`), whose preferences did not change.
- `~/Library/Logs/DiagnosticReports/` has no entry from a browser process during E15.

## Sources

- Chromium source at 156.0.8078.80, the patched build's tree, read 2026-10-31:
  - `chrome/browser/chrome_browser_main.cc`: the updater scheduling.
  - `chrome/common/chrome_paths.cc`: the Crashpad directory.
  - `rlz/mac/lib/rlz_value_store_mac.mm`: the RLZ store path.
  - `chrome/browser/extensions/extension_service.cc`: `--load-extension` in branded builds.
  - `components/policy/core/common/policy_loader_mac.mm`: forced and recommended policy levels.
  - `components/embedder_support/user_agent_utils.cc`: high-entropy hints under `--user-agent`.
  - `testing/variations/fieldtrial_testing_config.json`: the studies unbranded builds apply.
  - `third_party/blink/public/devtools_protocol/domains/*.pdl` and `v8/include/js_protocol.pdl`: CDP method status.
- uBlock Origin Lite 2026.1026.1812, `js/background.js` and `js/mode-manager.js`: `setDefaultFilteringMode` and the `defaultFiltering` managed setting.
- [crbug 40447560](https://crbug.com/40447560): Crashpad ignores `--user-data-dir`.
- Earlier reports: E6 (honest Firefox), E11 (efficiency and fidelity harnesses), E13 (patched Chromium and its handoff tool), E14 (engine gaps).
