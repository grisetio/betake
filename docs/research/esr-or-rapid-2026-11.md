# ESR or rapid release for the patched build

Date: 2026-11-02. Evidence, not requirements.

Issue: [#294](https://github.com/grisetio/live-web/issues/294). Builds on E10 [#262](https://github.com/grisetio/live-web/pull/262), E6 [#267](https://github.com/grisetio/live-web/pull/267) and #293.

This is phase 1: everything that needs no build and no browser. The builds and browser measurements in section 7 are pending. Figures are marked **[M]** for measured here or in a cited record, and **[I]** for inferred.

## Question

Should the patched build track ESR or rapid release? #310 removed the signed fallback build, so E10's third reason for ESR no longer applies. The seven-day tolerance after a security release (#303) and the immediate pause on flaws exploited in the wild are given.

## Answer so far

Rapid release. Its upstream code churn is higher, but the patch series applies to it unchanged, and it receives every security fix first. A rapid build that lags one major inside the tolerance shows the version that most Firefox users are still running that week. ESR needs its own variants for half the series today, and it reports a version that 1–3% of Firefox users show, a gap that keeps growing until mid-2027. ESR's only advantage that holds is about 20 fewer builds a year, roughly 30 hours of build time on this Mac.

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
| Build times and disk | #293 (2026-10-31) and E6 (2026-10-30), both on this Mac |

`engine/firefox/release_lines.py` computes every count, share, gap and conflict below from these inputs. `engine/firefox/check-patches` gives the apply results.

## 1. The patch series on each line

**Applying unchanged at `--fuzz=0`** [M], with 0001–0006 each alone, in every pair and all together in both orders:

| Tag | Cases that apply | Failing patches |
| --- | --- | --- |
| `FIREFOX_159_0_RELEASE` | 38 of 38 | none |
| `FIREFOX_160_0b4_RELEASE` | 38 of 38 | none |
| `FIREFOX_153_6_0esr_RELEASE` | 9 of 38 | 0003, 0004, 0006 |

0001, 0002 and 0005 apply to ESR alone and together. 0003 fails in the `HeadlessWidget.{cpp,h}` include blocks, 0004 in the `gfxPlatformMac.cpp` include block, and 0006 in the `HeadlessWidget.cpp` include block and beside the compositor member in `HeadlessWidget.h`.

**Porting from 159 to ESR by three-way merge** [M]: 0001, 0002 and 0005 merge cleanly; 0003 and 0004 hit one conflict each, and 0006 two. Every conflict is an include line or the member next to `mCompositorWidget`, which rapid release renamed `mCompositorWidgetDelegate`. ESR variants, made by placing the same inserted lines at ESR's anchors, have identical added and removed lines. With 0001, 0002 and 0005 they pass 38 of 38 on ESR 153.6, and none of the three variants applies to 159. ESR would therefore need a second series for as long as it is tracked. The variants are kept as scratch files for the phase 2 build, not committed.

**E10's concern about 0002 is resolved** [M]. ESR 153.1 took the screen constructor's HDR luminance arguments, so 0002 applies to ESR unchanged. Whether it builds and behaves there is phase 2 work.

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

A full add-on-devel build took about 92 min under load (#293) and 47 min clean at `-j10` (E6). An incremental rebuild after re-applying the series took 81 s (#293) [M]. A new tag changes much of the tree, so each release counts as a full build [I].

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

**ESR.** A page sees `Firefox/153.0` from 2026-07-21 until the 175 hop. Over the trailing year the ESR branch averaged 6.6 majors behind rapid, at most 12 (140 against 152) [M]. On the two-week schedule, 153 is 6 majors behind today and 21 at most, on 2027-06-28, and averages about 10.5 over its tracked life [I]. Features that only rapid has show the age, for example `image/jxl` in `Accept` since 158 (E10) [M]. The full list of page-visible differences is phase 2 work.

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

## 7. Pending: phase 2

These need the Mac, builds and the headless harness:

1. An ESR 153.6 add-on-devel build with the ESR variants. Each patch's behaviour test must pass on it, especially 0006, because the compositor member it sits beside changed type between the lines.
2. E6's detection page and E14's tells fixture on signed ESR 153.6, signed 159.0, and the patched builds of both, listing every page-visible difference.
3. Whether signed ESR and DevEdition show the Terms-of-Use modal on loopback, and which pref removes it.
4. On a scratch copy of a Camoufox test profile created for this check: whether each candidate opens it, refuses it as a downgrade, or migrates it (#308).
5. #305's memory, CPU and start-up metrics on both lines.

## Recommendation

Track rapid release. The decision covers both what the patched build presents to accounts and what it costs to keep current:

- **Presentation.** Inside the tolerance, a rapid build shows the current major or the one before it. Each release week, half or more of Firefox clients still run that previous major. ESR 153 shows a version 1–3% of Firefox users report, and drifts up to 21 majors behind before its hop.
- **Security.** Rapid release got every fix first, including nine security releases ESR did not receive on the same day. ESR got none that rapid lacked.
- **Patches.** The series is developed and passes on rapid release. ESR needs a second series today and another port at every new patch and at the 2027 hop.
- **Cost.** Rapid needs about 20 more builds a year, 15 to 37 build-hours on this Mac, and about 25 rebases instead of one. Rapid's seams changed in 4 of 7 steps, so a refresh will occasionally be needed.

To keep a rapid build current, builds should start on release day without waiting for anyone. At a catch-up of one or two days, the build spends 29 to 58 days a year one major behind, instead of about 195 days if every catch-up took the full seven days.

**What would change this:**

- Rapid rebases often take longer than seven days, for example more than two releases a year where a refresh blocks the build past the tolerance. Pauses would then cost more than ESR's second series.
- Phase 2 finds a rapid-only obstacle with no pref, such as a Terms-of-Use modal only a patch can remove, or a page-visible difference that only the rapid build presents.
- Phase 2 measures ESR clearly cheaper in memory, CPU or start-up, by more than about 10%.
- Per-site challenge rates, measured in real use, penalise the current major and not an older ESR one.
- Builds move to a host that charges per build, where 20 extra builds a year would matter.
