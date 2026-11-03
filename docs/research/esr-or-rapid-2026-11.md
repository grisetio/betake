# ESR or rapid release for the patched build

Date: 2026-11-02 (phase 1) and 2026-11-03 (phase 2). Evidence, not requirements.

Issue: [#294](https://github.com/grisetio/live-web/issues/294). Builds on E10 [#262](https://github.com/grisetio/live-web/pull/262), E6 [#267](https://github.com/grisetio/live-web/pull/267) and #293.

Sections 1 to 6 are phase 1, from release data, source and advisories. Section 7 is phase 2, from builds and headless browser runs on this Mac (M4 Pro, macOS 26.5) on 2026-11-02 and 2026-11-03. Figures are marked **[M]** for measured here or in a cited record, and **[I]** for inferred.

## Question

Should the patched build track ESR or rapid release? #310 removed the signed fallback build, so E10's third reason for ESR no longer applies. The seven-day tolerance after a security release (#303) and the immediate pause on flaws exploited in the wild are given.

## Answer

Rapid release. Its upstream code churn is higher, but the patch series applies to it unchanged, and it receives every security fix first. A rapid build that lags one major inside the tolerance shows the version that most Firefox users are still running that week. ESR needs its own variants for half the series today, and it reports a version that 1–3% of Firefox users show, a gap that keeps growing until mid-2027. ESR's only advantage that holds is about 20 fewer builds a year, roughly 30 hours of build time on this Mac. Phase 2 found no obstacle on rapid: the series behaves the same on both lines, the Terms-of-Use modal and its prefs are the same on both, and on neither line can a page tell the patched build from Mozilla's build. ESR 153.6 runs slightly cheaper than 159, with 3–4% less memory, 4% faster start-up and about 11% less idle CPU. That is one measured point for ESR, and the user can weigh it against presentation.

## Sources

| Source | State used |
| --- | --- |
| Mozilla product details, [`firefox.json`](https://product-details.mozilla.org/1.0/firefox.json) and [`firefox_versions.json`](https://product-details.mozilla.org/1.0/firefox_versions.json) | Retrieved 2026-11-02. Latest 159.0 (2026-10-27), ESR 153.6.0, beta 160.0b4 |
| [mozilla/foundation-security-advisories](https://github.com/mozilla/foundation-security-advisories) `announce/2024`–`2026` | `main` at `dc82650a`, 2026-10-28 |
| Mozilla's release schedule, [whattrainisitnow.com](https://whattrainisitnow.com/) API | Retrieved 2026-11-02 |
| Firefox Public Data Report, [User Activity → Latest Version](https://data.firefox.com/dashboard/user-activity) | Weekly to 2026-10-26, retrieved 2026-11-02 |
| Wikimedia [browser reports](https://analytics.wikimedia.org/published/datasets/periodic/reports/metrics/browser/), `all_sites_by_os_and_browser.tsv` | Weekly to 2026-10-25, retrieved 2026-11-02 |
| [StatCounter](https://gs.statcounter.com/browser-version-market-share/desktop/worldwide), desktop browser version, worldwide | October 2026, retrieved 2026-11-02 |
| Firefox source | `FIREFOX_153_6_0esr_RELEASE` `a34c4160`, `FIREFOX_159_0_RELEASE` `9a2dc53c`, `FIREFOX_160_0b4_RELEASE` `c7b2b657`, read from [mozilla-firefox/firefox](https://github.com/mozilla-firefox/firefox) |
| Build times and disk | #293 (2026-10-31) and E6 (2026-10-30), both on this Mac, and the ESR build in section 7 |
| Mozilla's signed builds | Firefox 153.6.0esr (BuildID 20261022211647), 159.0 (20261022150525) and Developer Edition 160.0b4 (20261102090405), macOS en-US from archive.mozilla.org. Each DMG matched `SHA256SUMS`, whose signature verified against Mozilla's release key `827E 6586 0867 9618 CD34 9F93 678E 455D 7676 7AA3`; `codesign` verified team `43AQ936H96` |
| Patched 159 | A frozen 159.0 add-on-devel build with 0001–0006, BuildID 20261102114232, used read-only |

`engine/firefox/release_lines.py` computes every count, share, gap and conflict below from these inputs. `engine/firefox/check-patches` gives the apply results.

## 1. The patch series on each line

**Applying unchanged at `--fuzz=0`** [M], with 0001–0006 each alone, in every pair and all together in both orders:

| Tag | Cases that apply | Failing patches |
| --- | --- | --- |
| `FIREFOX_159_0_RELEASE` | 38 of 38 | none |
| `FIREFOX_160_0b4_RELEASE` | 38 of 38 | none |
| `FIREFOX_153_6_0esr_RELEASE` | 9 of 38 | 0003, 0004, 0006 |

0001, 0002 and 0005 apply to ESR alone and together. 0003 fails in the `HeadlessWidget.{cpp,h}` include blocks, 0004 in the `gfxPlatformMac.cpp` include block, and 0006 in the `HeadlessWidget.cpp` include block and beside the compositor member in `HeadlessWidget.h`.

**Porting from 159 to ESR by three-way merge** [M]: 0001, 0002 and 0005 merge cleanly; 0003 and 0004 hit one conflict each, and 0006 two. Every conflict is an include line or the member next to `mCompositorWidget`, which rapid release renamed `mCompositorWidgetDelegate`. ESR variants, made by placing the same inserted lines at ESR's anchors, have identical added and removed lines. With 0001, 0002 and 0005 they pass 38 of 38 on ESR 153.6, and none of the three variants applies to 159. ESR would therefore need a second series for as long as it is tracked. The variants were built and tested in phase 2 (section 7) and are not committed.

**E10's concern about 0002 is resolved** [M]. ESR 153.1 took the screen constructor's HDR luminance arguments, so 0002 applies to ESR unchanged. It builds and passes its behaviour test there (section 7).

**How often a step changes a patched file** [M]:

| Line | Steps | Steps that changed any patched file | Files changed |
| --- | --- | --- | --- |
| ESR 153.0 → 153.6 | 7 | 1 (153.1) | `HeadlessScreenHelper.cpp` |
| Rapid 153 → 160.0b4 | 7 | 4 (154, 158, 159, 160b4) | all five C++ files at 154; `HeadlessWidget.{cpp,h}`, `nsDragService.mm`, `moz.build` later |

Almost every difference between ESR 153.6 and 159 in these files is include order. 154 probably reordered the includes, and 158 changed the compositor member and the build exports [I]. The series was written on 159, so these steps were not rebases of this series. They show where context moves. E10 estimated a 35 to 45% chance that at least one hunk needs a refresh within three rapid releases [I, E10 §5].

Every patch so far was written on rapid release first, 0005 and 0006 included. On ESR each one would then need a port [I]. At the ESR 175 hop (2027-06-29) the ESR variants would be dropped, and the rapid series would have to apply to 175 after 22 majors of drift [I].

## 2. Releases, security releases and builds per year

Each line follows only its newest branch: ESR moves to a new branch on that branch's first release. A release counts as a security release when an advisory names it as fixed. "Alone" counts security releases on days when the other line had none [M]:

| Window | Line | Releases | New majors | Security releases | Alone | Exploited in the wild |
| --- | --- | --- | --- | --- | --- | --- |
| 2024 | rapid | 32 | 13 | 14 | 1 | 1 |
| 2024 | ESR | 17 | 1 | 14 | 1 | 1 |
| 2025 | rapid | 40 | 13 | 21 | 6 | 1 |
| 2025 | ESR | 17 | 1 | 15 | 0 | 1 |
| 2025-11-01 to 2026-10-31 | rapid | 45 | 15 | 29 | 9 | 0 |
| 2025-11-01 to 2026-10-31 | ESR | 21 | 1 | 20 | 0 | 0 |
| 2026-08-18 to 2026-10-31 (75 days) | rapid | 11 | 6 | 8 | 1 | 0 |
| 2026-08-18 to 2026-10-31 (75 days) | ESR | 7 | 0 | 7 | 0 | 0 |

- **Cadence** [M]. Rapid majors have shipped every 14 days since 154 (2026-08-18), and Mozilla's schedule keeps that pace through 176 (2027-07-13), apart from a longer gap over the year end. Every rapid major so far came with an ESR 153 release on the same day.
- **Rapid-only security releases** [M]. In the trailing year these were 146.0.1, 147.0.2, 148.0.2, 150.0.3, 151.0.3, 152.0.4, 152.0.6, 153.0.3 and 157.0.1, eight rated high and 152.0.6 critical. Twice, ESR received the same CVEs exactly seven days later: 150.0.3 on 05-12 and ESR on 05-19 (mfsa2026-45, -47, -48), and 152.0.6 on 07-14 and ESR on 07-21 (mfsa2026-67, -69, -70). In the trailing year ESR had no security release that rapid lacked. E10 named 152.0.6 as the only rapid-only security dot; the advisories list eight more in the same year.
- **Exploited in the wild** [M]. CVE-2024-9680 (mfsa2024-51, 2024-10-09) and CVE-2025-2857 (mfsa2025-19, 2025-03-27, Windows only) were fixed on both lines on the same day. 2026 has had none so far. Pauses for exploitation cost the same on either line, about one a year.
- **Two-week era, annualised** [I]: rapid needs about 54 builds a year (about 25 majors plus about 29 dots), 39 of them security releases. ESR needs about 34, all security releases.

## 3. Build-host time

A full add-on-devel build took about 92 min under load (#293) and 47 min clean at `-j10` (E6). An incremental rebuild after re-applying the series took 81 s (#293) [M]. The ESR 153.6 build in phase 2 took 39 min from fetch to package (2,339 s wall, 3.2 CPU-hours), including the source fetch and toolchain bootstrap, and its tree takes 23 GB [M]. Applying the series to that finished tree and rebuilding took 19 min, because 0003 and 0006 change widget headers that much of the tree includes [M]. A new tag changes much of the tree, so each release counts as a full build [I].

| Basis | Rapid | ESR |
| --- | --- | --- |
| Trailing year, every release, 92 min each | 45 builds, 69 h | 21 builds, 32 h |
| Trailing year, security releases only | 29 builds, 44 h | 20 builds, 31 h |
| Two-week era annualised, every release [I] | about 54 builds, 83 h | about 34 builds, 52 h |
| Same, at E6's 47 min [I] | about 42 h | about 27 h |

Rapid costs 15 to 37 more build-hours a year on this Mac, about 20 to 45 minutes a week [I]. A build takes under two hours, so the seven-day tolerance leaves days of margin on either line once builds start automatically on release day [I]. One add-on-devel tree takes about 27 GB, and a shippable one 42 GB (E6) [M]. Tracking ESR does not avoid the rapid tree: development and the 175 hop need it, so both lines together cost both trees and both build counts [I].

## 4. What a page sees inside the seven-day tolerance

**Dot releases are invisible in the user agent on both lines.** Firefox reports only the major, as in `Firefox/159.0` for 159.0.1, so lagging a dot release shows only through the behaviour the dot fixed [I].

**Rapid.** After each new major, the patched build shows the previous major until it catches up. Days a year spent one major behind, from release dates with an assumed catch-up time [M]:

| Catch-up | Trailing year | Two-week era (75 days) | Two-week era, annualised [I] |
| --- | --- | --- | --- |
| 1 day | 15 | 6 | 29 |
| 2 days | 30 | 12 | 58 |
| 7 days | 103 | 40 | 195 |

Catching up at the end of the tolerance every time would leave the build one major behind for about half the year.

**How many people run the previous major during that week.** Mozilla's Latest Version metric is the share of Firefox desktop clients on the newest version or later in a week. In the week each of 145 to 159 shipped, 40.1–49.5% were on it worldwide, 43.1–52.5% in the United States and 44.7–55.8% in Germany [M]. So 50–60% of clients ran an older version through the end of each release week. The metric dips to 0.4–9% in the week before each release. Probably "newest" then includes the next version's early builds [I], so that week's values say nothing about the lag. On Wikimedia's macOS Firefox pageviews, the previous major drew more views than the new one in the release weeks of 156 to 159, for example 27.7% against 10.7% in the week 159 shipped (week of 2026-10-25) [M].

**ESR.** A page sees `Firefox/153.0` from 2026-07-21 until the 175 hop. Over the trailing year the ESR branch averaged 6.6 majors behind rapid, at most 12 (140 against 152) [M]. On the two-week schedule, 153 is 6 majors behind today and 21 at most, on 2027-06-28, and averages about 10.5 over its tracked life [I]. Features that only rapid has show the age, for example `image/jxl` in `Accept` since 158 (E10) [M]. Section 7.2 lists every difference E6's detection page and E14's tells fixture see between 153.6 and 159.

## 5. ESR and rapid release among macOS desktop users

No published source found here splits Firefox ESR from rapid release by operating system. Mozilla's public report has no channel or OS dimension for versions [M]. StatCounter's version table covers all desktop OSes [M]. The numbers below are version shares, and ESR users cannot be told apart from rapid users who are behind.

| Source | Period | 153 | 140 | 115 | ESR-train majors together |
| --- | --- | --- | --- | --- | --- |
| StatCounter, desktop worldwide, share of Firefox | October 2026 | 1.8% | 2.9% | 5.8% | 10.5% |
| Wikimedia, macOS Firefox pageviews, weekly | 2026-09-06 to 2026-10-25 | 0.5–2.9% | 0.2–3.2% | 0.4–2.3% | 1.1–7.7% |

For comparison, StatCounter puts 157 at 27.3% and 158 at 27.5% of Firefox in October 2026 [M].

Automated traffic distorts Wikimedia's macOS series. "Firefox 151" took 71.8% and 84.3% of macOS Firefox views in the weeks of 2026-10-11 and 2026-10-18, which lowers every other share in those weeks. Majors 128 to 135 hold 4–9% each in other weeks, which looks like clients with fixed user agents [I]. The ranges above include those weeks. 115 is the only Firefox that runs on macOS 10.12 to 10.14, so its users are not the crowd a macOS 26 machine on ESR would join [I].

## 6. The issue's evidence table, revised

| Row | ESR | Rapid |
| --- | --- | --- |
| Security fixes | Same days on every scheduled release. Missed nine rapid-only security dots in the trailing year, and got two of them a week later [M] | First, always |
| Patch series | 0001, 0002, 0005 apply. 0003, 0004, 0006 need ESR variants: context only, same changed lines [M] | 0001–0006 apply to 159 and 160.0b4 [M] |
| Patched-file churn | 1 of 7 dot steps [M] | 4 of 7 major steps [M] |
| Builds a year | about 34 [I] | about 54 [I] |
| Share of users | 153 is 1.8% of desktop Firefox (StatCounter) and 0.5–2.9% of macOS Firefox views (Wikimedia) [M] | The previous major is what 50–60% of clients still run in each release week [M] |
| Visible age | 6 majors behind now, up to 21 by 2027-06-28 [I] | At most one major, for at most seven days [I] |
| Behaviour of 0001–0006 | All hold and are inert without their variables on 153.6 [M] | The same on 159 [M] |
| Patched against Mozilla's build of the line | No page-visible difference [M] | No page-visible difference [M] |
| Terms-of-Use modal | Shown on a fresh profile. Removed by the acceptance pair or `bypassNotification` [M] | The same [M] |
| Camoufox 158 profile | Refused as a downgrade [M] | Migrated [M] |
| Memory, CPU, start-up | 3–4% less memory, 4% faster start-up, about 11% less idle CPU than 159 [M] | The baseline [M] |

## 7. Phase 2: builds and browsers

Every browser ran headless through `tests/firefox_build_support.py`, on loopback, under an interactive launchd job, with a fresh scratch profile unless stated. `tests/firefox_lines.py` drives sections 7.2 to 7.5 and records the load average, other test browsers and display state before each case. Cases 7.1 to 7.4 ran on 2026-11-02 between 20:09 and 21:32 CET, except the patched-159 suite, which ran on 2026-11-03 at 04:52 CET. All ran with the display asleep, at load averages of 0.9 to 3.9, and with no other agent's test browser running.

### 7.1 The series on ESR

The ESR 153.6 add-on-devel build carries 0001–0006: 0001, 0002 and 0005 unchanged, 0003, 0004 and 0006 as the ESR variants from section 1 [M]. Its manifest lists the six patches and their gates [M].

- With its variable, each patch's behaviour holds. Without it, each patch is inert. Presses never double-click without the click-count gate, and frame capture refuses to start without its gate [M]. 0006's frame capture works beside ESR's `mCompositorWidget` [M].
- Against Mozilla's signed ESR 153.6 as the reference, the detection page matches without variables, and every behaviour fails on Mozilla's build [M].
- The only failing test is the manifest check against the engine directory, which is pinned to 159 [M]. An ESR line would need its own engine directory, `REVISION` and series.
- The same suite on the patched 159 build passes all six patched-build tests, the manifest check included, and its detection page matches signed 159 [M]. Signed 159 refuses the unsigned probe extension, so "each behaviour fails on Mozilla's build" cannot run against it; that check needs the unsigned Mozilla build that `MOZILLA_BUILD` pins [M].

### 7.2 What a page sees

E6's detection page and E14's tells fixture (from #273) ran twice on each of signed ESR 153.6, signed 159.0, patched ESR and patched 159, alternating builds. A difference counts only when it appears in every pairing and never between two runs of the same build. Timing fields that vary between runs of one build, such as `firstScriptMs` and the deep/shallow stack timing, are left out.

**Patched against signed, same line: no difference** on either line, on either fixture [M].

**ESR against rapid**, identical whether the builds are signed or patched [M]:

| Probe | 153.6 | 159.0 |
| --- | --- | --- |
| `navigator.userAgent`, also in workers | `rv:153.0 … Firefox/153.0` | `rv:159.0 … Firefox/159.0` |
| Window globals | 982 | 987: adds `RTCIceCandidatePair`, `ScrollTimeline`, `ViewTimeline`, `WebTransportDatagramsWritable`, `WebTransportSendGroup` |
| `screen.availTop` | 0 | 25 |
| Window chrome, `outerHeight − innerHeight` | 85 | 124 |
| 300 `history.replaceState` calls | all take effect | the 201st and later are silently dropped, with no exception |
| `speechSynthesis.getVoices().length` | 184 | 53 |
| `PerformanceNavigationTiming.deliveryType` | absent (`null`) | `""` |

These are engine and front-end differences between the lines, not tells of the patches. A page that knows release features can date either build. The 159 build is at most one major from what most Firefox users ran that week, while 153 is six behind (section 4) [I]. The `availTop` and chrome-height values come from the headless screen and default toolbars, so the identity layer may change them on both lines [I].

**Frame timing against the stock builds is not comparable here.** With the display asleep, the stock builds' `requestAnimationFrame` cadence stays at about 16.66 ms on both lines, and their headless vsync follows the display (E16) [M]. The comparison with the display awake was not run.

### 7.3 The Terms-of-Use modal

The probe recorded every window's modal dialog 2, 5 and 10 s after launch, on loopback, under four pref variants. Signed 159 refuses unsigned extensions, so it was not probed. E14 measured it with the same gate [M, E14].

| Build | Harness prefs: `acceptedVersion` 4 and `acceptedDate` now | Neither pref | `acceptedVersion` 4 only | `bypassNotification` true, neither acceptance pref |
| --- | --- | --- | --- | --- |
| Signed ESR 153.6 | no modal | spotlight | spotlight | no modal |
| Signed DevEdition 160.0b4 | no modal | spotlight | spotlight | no modal |
| Patched ESR 153.6 | no modal | spotlight | spotlight | no modal |
| Patched 159.0 | no modal | spotlight | spotlight | no modal |

"Spotlight" means `chrome://browser/content/spotlight.html` open in the window-modal dialog at all three samples [M]. Every build, including both patched add-on-devel builds, has `termsofuse.bypassNotification` false by default [M]. ESR 153.6's source has the same `_shouldShowTOU` gate as 159, and its prefs file disables preonboarding only on platforms other than Windows and macOS [M]. So **ESR does not avoid the modal**, and on both lines either the acceptance pair or `termsofuse.bypassNotification` removes it. `live_web.firefox_driver` already sets all three. A Nimbus `preonboarding` rollout can raise `termsofuse.minimumVersion` (E14) on either line; loopback blocks Nimbus here, so this was not observed [I].

### 7.4 Reusing a Camoufox profile (#308)

A scratch profile was created by Camoufox 158.0.1-beta.41 through the live-test harness, opening one loopback page. A fresh copy went to each build, which was asked to open a loopback page. The harness writes its own `user.js` into the copy.

| Build | Outcome | `compatibility.ini` `LastVersion` after |
| --- | --- | --- |
| Signed ESR 153.6 | refused as a downgrade: printed "This profile was last used with a newer version of this application" and opened no page | unchanged, `158.0.1-beta.41_20261029201752` |
| Patched ESR 153.6 | refused, the same way | unchanged |
| Signed 159.0 | opened the page and migrated the profile | `159.0_20261022150525` |
| Patched 159.0 | opened the page and migrated the profile | `159.0_20261102114232` |

[M] for all four. Headless Firefox refuses a downgrade without showing the downgrade dialog, so nothing appears on screen. An ESR build could take over a Camoufox profile only with `--allow-downgrade` or `MOZ_ALLOW_DOWNGRADE`, which Mozilla warns can damage profile data [I]. Rapid release takes it over as an ordinary upgrade, as long as its major is at least Camoufox's. After migration, Camoufox 158 would refuse the profile in turn, so the switch is one-way on either line [I].

### 7.5 Memory, CPU and start-up (#305)

Patched ESR 153.6 against patched 159.0, both with the driver's patch gates, a 1440×900 headless screen at 120 Hz and DPR 2. There were 5 rounds, and each round alternated which build went first. Each case waited until no other agent's browser had run for 30 s. The definitions are #305's, using E4's loopback page set. `memory_N` and `cpu_idle_N` come from the same run: N tabs opened by the probe extension, CPU over 10 s starting 5 s after the last tab loaded, and memory as the median of 3 samples 10, 11 and 12 s after it. Cold start runs from spawn to a loopback page's `load` report, on a fresh profile and on a profile reused from an earlier launch.

The run was on 2026-11-03 from 04:25 to 04:51 CET, at load averages of 0.5 to 1.6, with the display asleep, and with no other test browser present before any case [M]:

| Metric | Patched ESR 153.6, median (range) | Patched 159.0, median (range) | ESR against 159 | Ranges overlap |
| --- | --- | --- | --- | --- |
| `memory_1` | 497.9 MiB (495.0–502.1) | 514.4 MiB (510.0–527.4) | −3.2% | no |
| `memory_20` | 694.5 MiB (691.9–696.9) | 724.0 MiB (720.6–739.1) | −4.1% | no |
| `cpu_idle_1` | 4.83% (4.77–4.86) | 5.41% (4.76–5.71) | −11% | yes |
| `cpu_idle_20` | 9.11% (9.09–10.04) | 10.29% (10.17–11.05) | −11% | no |
| `cold_start`, fresh | 0.697 s (0.692–0.703) | 0.725 s (0.715–0.730) | −3.9% | no |
| `cold_start`, reused | 0.691 s (0.672–0.701) | 0.717 s (0.701–0.722) | −3.6% | at one point |

Both builds ran 9 processes with 1 tab and 12 with 20 [M]. Over these five metrics, #305's objective (the geometric mean of 159/ESR) puts ESR about 7% ahead [M]. The largest gap, idle CPU, is 0.6 to 1.2 points of one core. Newer majors carry more code, so some of the gap is probably the version and not the line: it would move with each rapid major and grow for ESR as it ages [I].

These figures compare the lines and are not #305 baselines. The 20 tabs cycle through all five E4 pages, so 4 of them run the app page's one-second clock and 4 load the feed. #305's `cpu_idle_20` uses static tabs only. No live-web driver or extension ran, and the probe extension was loaded instead [M].

**Discarded runs.** Three earlier attempts are left out, and none of their cases is merged with the table above:

- 2026-11-02 23:09 to 2026-11-03 00:09 CET, 3 ESR cases. Each started only after the 30-minute wait limit, with other agents' test browsers still running.
- 2026-11-03 01:10 to 02:10 CET, 3 ESR cases, inside another agent's load window (23:20:29 to 02:18:21 CET), at load averages up to 12.
- 2026-11-03 02:30 to 04:12 CET, 11 cases, outside that window. The wait check was matching an idle shell from another session, so each case waited 10 minutes. The run was stopped and restarted. Its ESR start-ups at load 2 to 3.5 took 0.88–0.92 s, against 0.69–0.70 s in the clean run. Its memory figures are within 2% of the clean run's.

**Not run:** the frame-bound comparisons with stock builds, because they need the display awake, and #305's `cadence` and `stream` metrics, which belong to #305's own harness.

## Recommendation

Track rapid release. The decision covers both what the patched build presents to accounts and what it costs to keep current:

- **Presentation.** Inside the tolerance, a rapid build shows the current major or the one before it. Each release week, half or more of Firefox clients still run that previous major. ESR 153 shows a version 1–3% of Firefox users report, and drifts up to 21 majors behind before its hop.
- **Security.** Rapid release got every fix first, including nine security releases ESR did not receive on the same day. ESR got none that rapid lacked.
- **Patches.** The series is developed and passes on rapid release. ESR needs a second series today and another port at every new patch and at the 2027 hop.
- **Cost.** Rapid needs about 20 more builds a year, 15 to 37 build-hours on this Mac, and about 25 rebases instead of one. Rapid's seams changed in 4 of 7 steps, so a refresh will occasionally be needed.
- **Efficiency.** ESR 153.6 is slightly cheaper to run than 159: 3–4% less memory, 4% faster start-up, and about 11% less idle CPU, which is 0.6–1.2 points of one core. This is the one measured advantage of ESR beyond build count. It is smaller than the presentation gap, and it reflects the version more than the line [I].
- **No phase-2 obstacle.** The series behaves the same on both lines. Neither patched build differs on the page from Mozilla's build of its line. The Terms-of-Use modal appears on both lines and the same prefs remove it. A Camoufox 158 profile migrates to 159 and is refused by ESR.

To keep a rapid build current, builds should start on release day without waiting for anyone. At a catch-up of one or two days, the build spends 29 to 58 days a year one major behind, instead of about 195 days if every catch-up took the full seven days.

**What would change this:**

- Rapid rebases often take longer than seven days, for example more than two releases a year where a refresh blocks the build past the tolerance. Pauses would then cost more than ESR's second series.
- A rapid-only obstacle with no pref appears, such as a Terms-of-Use flow that the acceptance prefs and `bypassNotification` no longer remove, or a page-visible difference between the patched and signed rapid builds. Phase 2 found neither on 159.
- Efficiency is weighted above presentation. Phase 1 set the bar at ESR being cheaper by more than about 10% with ranges that do not overlap. Phase 2 met that bar for one metric, `cpu_idle_20` (−11%), but not for memory or start-up (3–4%), and not for the #305 objective over all five metrics (about 7%). If the user counts one metric over the bar as enough, or if later rapid majors widen the gaps, ESR's case gets stronger. Repeating 7.5 at each major with `tests/firefox_lines.py` would show the trend.
- Per-site challenge rates, measured in real use, penalise the current major and not an older ESR one.
- Builds move to a host that charges per build, where 20 extra builds a year would matter.
