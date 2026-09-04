# Observations: engine finalists on the v1 final workflows (ticket #4)

PROTOTYPE evidence, not a verdict. The parent and user own the verdict; this
report states only what the measured rendering, DOM evidence, and visual
review support.

Run `run_id=20260904T213602Z-70403`, 2026-09-04, one machine, one IP, macOS
26.5 arm64. 30 attempts: 5 targets x 3 attempts per engine. Pins: Camoufox
0.5.5 on browser 152.0.4-beta.29 (Playwright 1.60.0) and Playwright's
firefox-1522 build (Firefox 150.0.2), Python 3.12 via uv, all from the
already-downloaded isolated runtime under the ticket's `runtime/` tree.
Fresh isolated profile per engine per target, no cookie import, anonymous,
headed, browser fully closed between blocks. Total attempt time 514.8 s;
wall clock 283 s against a 570 s budget. All 30 attempts captured and
preserved; no target was revisited after its three attempts.

## Classifier correction (v2-renderfix)

The run's stage-1 statuses were wrong. v1-initial required grayscale Shannon
entropy >= 2.0 bits/pixel for a screenshot to count as nonblank, so
white-background pages with clear content were misclassified
`unusable_shell` despite strong target-specific DOM evidence:

- Camoufox G2: entropy 1.888-1.896 bits with 141 product links and 15
  product cards on every attempt.
- Camoufox Indeed: entropy 1.641-1.642 bits with 16 job seen-beacons and 66
  `data-jk` links on every attempt.
- Camoufox scrapingcourse: entropy 0.511-0.584 bits on the explicit
  "You bypassed the Cloudflare challenge! :D" page.
- Firefox Indeed attempt 1: entropy 1.884 bits with 16 job beacons.

v2 computes render metrics offline from each saved PNG (PIL, grayscale,
downscaled to <=1280 px): occupied-pixel fraction outside the dominant
16-step grayscale band (`fg_fraction`), edge density, and the bounding box
of non-background pixels. `nonblank = fg >= 0.002 AND edge >= 0.004 AND
bbox >= 0.02 x 0.02`. Sparse text on white measures as visibly rendered.
On this run every page seen as rendered has fg >= 0.0043 and edge >=
0.0096; a blank page is fg ~ 0. The stage-1 entropy observable is kept as a
diagnostic only. The v1 bare "cloudflare" text needle also misread the
Firefox challenge-page footer ("Performance and Security by Cloudflare")
as content; v2 matches the success phrase instead.

The parent visually inspected representative screenshots for every
engine-target pair and v2's statuses agree with all of those observations.
Reclassification was offline only: no target revisited, no stage-1
observable changed. Details in `results.json` (`audit`).

## Per-target results

Statuses: `usable` = target-specific DOM/text signals + visibly rendered
screenshot, no challenge. `challenge` = block/verification interstitial.
`timeout` = harness navigation timeout. `geoblock` = regional
restriction interstitial.

### scrapingcourse_cloudflare (www.scrapingcourse.com)

- Camoufox: `usable, usable, usable` -> Supported. All three attempts render
  the explicit challenge-bypass page ("You bypassed the Cloudflare
  challenge! :D", DOM heading `h_cloudflare`=2). Attempt 1 got HTTP 403
  first and bypassed automatically; attempts 2-3 loaded with HTTP 200.
- Firefox: `challenge, timeout, timeout` -> Inconclusive. Attempt 1 renders
  the interactive security-verification challenge ("Just a moment...",
  HTTP 403, `navigator.webdriver=true` observed); attempts 2-3 timed out
  at the 8 s cap (46 s and 85 s elapsed). Firefox never rendered usable
  target content, but with one challenge and two timeouts the accepted
  verdict definitions map this to Inconclusive, not Unsupported.
- Comparison: camoufox_better.

### zillow_search (www.zillow.com)

- Camoufox: `usable, challenge, challenge` -> Unsupported.
- Firefox: `usable, challenge, challenge` -> Unsupported.
- Attempt 1 renders the real search application for both engines (Zillow
  map/listing page with "zestimate" content, ~3.7k text bytes, 64 links).
  Attempts 2-3 on both engines get HTTP 403 with a "Press & Hold to
  confirm you are a human" deny page. Identical pattern per engine.
- Comparison: same. One usable attempt each, but the accepted verdict
  definitions map 1 usable + 2 challenges to Unsupported.

### g2_category (www.g2.com)

- Camoufox: `usable, usable, usable` -> Supported. All three attempts render
  the full project-management category listing: 141 product links and 15
  product cards per attempt (attempt 1 got HTTP 403 first and bypassed;
  attempts 2-3 HTTP 200).
- Firefox: `challenge, challenge, challenge` -> Unsupported. All three
  attempts: HTTP 403, "Access is temporarily restricted." with an
  effectively empty body (36 text bytes, 0 links).
- Comparison: camoufox_better.

### indeed_search (www.indeed.com)

- Camoufox: `usable, usable, usable` -> Supported. All three attempts render
  actual software-engineer job results: 16 job seen-beacons, 66 `data-jk`
  links per attempt, HTTP 200.
- Firefox: `usable, challenge, timeout` -> Inconclusive. Attempt 1 renders
  real results (16 beacons, 65 `data-jk` links, HTTP 200);
  attempt 2 gets an HTTP 403 "Just a moment..." / "Additional Verification
  Required" page; attempt 3 times out at the navigation cap.
- Comparison: camoufox_better.

### footlocker_search (www.footlocker.com -> redirected to www.footlocker.eu)

- Camoufox: `geoblock, geoblock, geoblock` -> Unsupported.
- Firefox: `geoblock, geoblock, geoblock` -> Unsupported.
- All six attempts render only the "Choose your country" chooser for
  Foot Locker Europe, not the requested product-search workflow. No
  product cards, no prices, no quick-view, on either engine.
- Comparison: same.

## Aggregate

| Metric                | Camoufox | Firefox |
|-----------------------|----------|---------|
| Attempts              | 15       | 15      |
| usable                | 12       | 2       |
| challenge             | 2        | 7       |
| timeout               | 0        | 3       |
| geoblock              | 3        | 3       |
| unusable_shell        | 0        | 0       |
| navigator.webdriver seen false | 15 | 0    |
| navigator.webdriver seen true  | 0  | 11   |
| navigator.webdriver unobserved | 0  | 4    |

Verdicts: scrapingcourse camoufox Supported vs firefox Inconclusive;
zillow Unsupported vs Unsupported; g2 Supported vs Unsupported; indeed
Supported vs Inconclusive; footlocker Unsupported vs Unsupported.
Camoufox strictly better on 3 of 5 targets, same on 2.

Page-visible automation markers: Camoufox reported
`navigator.webdriver=false` on all 15 attempts. Firefox reported
`navigator.webdriver=true` on the 11 attempts where the page was observed;
unobserved on the 4 timeout attempts is recorded as unobserved, not
assumed.

## Limitations

- The run used a fixed engine order requested for this design: ALL
  Camoufox blocks first, then ALL Firefox blocks. Camoufox's measured
  advantage cannot be separated from engine position. This run cannot
  prove or rule out IP-reputation effects in either direction: one IP, one
  machine, and the Firefox blocks always came second. The order-effect
  experiment (prototype/run-order-effect.sh) exists to test that question
  separately.
- A diagnostic page load is not a workflow pass. `usable` requires
  target-specific semantic signals plus a visibly rendered screenshot.
- Footlocker never reached the product-search workflow on either engine;
  its verdict measures the country chooser only.
- Camoufox fingerprint persistence was not probed and remains a separate
  question.
- Detection results are reported per target for this run. This report
  makes no universal stealth or bot-detection-bypass claim.
