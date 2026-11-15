# E9: honest Firefox measured with E4's and E2's instruments

Date: 2026-10-30. Evidence, not requirements.

E5 ([#252](https://github.com/grisetio/live-web/pull/252)) showed an honest Firefox can be driven, but it measured it with its own instruments. E9 measures it with the instruments that measured Camoufox:
- E4's efficiency harness ([#253](https://github.com/grisetio/live-web/pull/253));
- E2's input discriminator and Double Agent ([#255](https://github.com/grisetio/live-web/pull/255)).

Camoufox beta.41 ran in the same session, interleaved, so machine load fell on both engines. Every page was a loopback fixture, every profile was temporary, and both browsers ran headless.

| Component | Identifier |
| --- | --- |
| live-web | `main` at `a86ad4f`, with #252, #253 and #255 merged locally (`a7779db`) |
| Honest Firefox | Firefox 159.0 unbranded add-on-devel, aarch64, buildid 20261026204222, mozilla-release `1f8ec98e42ab90c799bf3f0135134f5783218b72`, Taskcluster task `dYlbPqihRfu2WgiEiDKyfQ`, driven by E5's extension |
| Camoufox | 158.0.1-beta.41 (`9038f86d…0cf8add`), Python camoufox 0.5.8, Playwright 1.62.0 |
| Models | the `input-discriminator` group from #255: scikit-learn 1.9.1, torch 2.15.0, numpy 2.5.4 |
| Double Agent | `@doubleagent-so/agent-detector` 0.4.1, npm integrity verified, bundled locally, not committed |
| Host | macOS 26.5 (25F71), Apple M4 Pro, 12 cores, 24 GiB; built-in Liquid Retina XDR display plus a 1280×800 @ 60 Hz display that appears to be the virtual display E5 left online |
| Load | 1-minute load average 1.2–2.5 throughout |

**Build verification.** E5's procedure, repeated into an empty `.work/e9/`:
- The DMG's SHA-512 matched the task's `target.checksums`.
- Its SHA-256 matched the task's `chain-of-trust.json`.
- The ed25519 signature on that file verified against the second docker-worker key in scriptworker's `constants.py` (`Kz/aZIVe…flwik=`, the d2g key from the December 2023 rotation).

The Camoufox archive's SHA-256 matched the digest pinned in #253.

**Adapters.** All three are in `prototypes/honest-firefox/`:
- `e9_efficiency.py` runs E4's metric definitions against honest Firefox and calls E4's own `harness.run` for Camoufox, alternating the order each round.
- `e9_input.py` gives E5's driver a Playwright-shaped page, so E2's `drive_run`, its arms and `generate_arm` run unchanged. Every pointer event goes through native synthesis (`sendNativeMouseEvent`). Keys go through one `nsITextInputProcessor` per window, held down and released separately so that rollover survives.
- `e9_separators.py` summarises the engine-level signals from the capture records.

The extension gained two commands, a selector-based DOM read and a held key.

## Efficiency

### Setup

Like-for-like decisions:
- **Same page set and definitions.** Both engines ran E4's page set and definitions (`benchmark/efficiency/metrics.py`) with its default settings.
- **Same window structure.** Juggler's `newPage` opens one browser window per page (`TargetRegistry.js` in beta.41's `omni.ja`). The honest adapter therefore opens one window per tab as well, at the identity's 1440×900.
- **Same process set.** Both engines are measured over the same thing: the browser's own processes under the build directory.

Settings and order:
- Each value is the median of three rounds per configuration, with the range in brackets.
- Rounds alternated: Camoufox then honest, honest then Camoufox, then Camoufox then honest.
- Two honest configurations ran, each interleaved with its own three Camoufox rounds:
  - stock prefs;
  - `extensions.formautofill.useml` false (explained below).

The two Camoufox series agree within 3% on every memory row.

| Metric | Camoufox beta.41 (with stock run) | Honest, stock | Camoufox beta.41 (with ML-off run) | Honest, ML autofill off |
| --- | ---: | ---: | ---: | ---: |
| Cold start, fresh profile (ms) | 1765.8 (1310.5–1867.0) | 1348.8 (1306.2–1375.6) | 1775.5 (1554.5–1832.8) | 1266.0 (1264.9–1487.6) |
| Cold start, reused profile, median (ms) | 1002.2 (908.4–1081.8) | 1489.1 (1486.3–1537.8) | 1042.5 (1007.1–1161.0) | 1456.4 (1304.3–1507.7) |
| 1 tab(s): footprint (MiB) | 458.5 (456.0–474.2) | 1021.3 (1018.6–1024.6) | 474.1 (459.3–476.5) | 544.4 (537.5–553.3) |
| 1 tab(s): summed RSS (MiB) | 1296.3 (1294.9–1312.7) | 2341.3 (2338.4–2342.8) | 1314.2 (1298.0–1315.7) | 1692.8 (1684.4–1700.7) |
| 1 tab(s): processes | 6 | 10 | 6 | 9 |
| 1 tab(s): idle CPU (% of a core) | 0.8 (0.7–1.4) | 8.0 (3.7–8.8) | 0.6 (0.5–0.8) | 2.5 (2.5–2.6) |
| 5 tab(s): footprint (MiB) | 771.8 (743.6–778.5) | 1322.5 (1314.6–1333.9) | 789.3 (766.3–796.1) | 853.0 (846.3–860.1) |
| 5 tab(s): summed RSS (MiB) | 2463.9 (2436.7–2468.3) | 3144.1 (3137.9–3156.3) | 2482.3 (2459.3–2489.2) | 2503.6 (2497.4–2512.1) |
| 5 tab(s): processes | 10 | 13 | 10 | 12 |
| 5 tab(s): idle CPU (% of a core) | 1.3 (1.3–1.4) | 1.7 (1.6–1.7) | 1.4 (1.3–1.4) | 1.7 (1.5–2.1) |
| 10 tab(s): footprint (MiB) | 1100.1 (1052.7–1103.1) | 1531.8 (1523.2–1541.4) | 1114.5 (1106.2–1147.2) | 1093.3 (1075.8–1109.3) |
| 10 tab(s): summed RSS (MiB) | 3432.5 (3385.5–3436.3) | 3358.4 (3351.5–3369.0) | 3447.5 (3440.7–3480.2) | 2750.2 (2732.1–2764.6) |
| 10 tab(s): processes | 13 | 13 | 13 | 12 |
| 10 tab(s): idle CPU (% of a core) | 3.2 (2.6–3.2) | 3.3 (3.2–3.3) | 3.3 (3.2–3.3) | 3.4 (3.4–3.4) |
| 20 tab(s): footprint (MiB) | 1578.0 (1567.5–1593.3) | 1989.4 (1981.0–2031.0) | 1617.7 (1606.8–1700.5) | 1562.1 (1545.1–1581.4) |
| 20 tab(s): summed RSS (MiB) | 3922.0 (3911.4–3937.1) | 3822.8 (3812.7–3863.5) | 3962.0 (3952.0–4044.7) | 3223.4 (3207.2–3241.6) |
| 20 tab(s): processes | 13 | 13 | 13 | 12 |
| 20 tab(s): idle CPU (% of a core) | 4.8 (4.8–5.5) | 5.7 (5.5–5.7) | 4.8 (4.7–4.9) | 5.8 (5.6–5.8) |
| Tabs per GiB, marginal | 17.7 (17.4–17.9) | 20.7 (19.9–21.0) | 17.2 (16.1–17.3) | 19.8 (19.2–20.1) |
| Tabs per GiB, total | 13.0 (12.9–13.1) | 10.3 (10.1–10.3) | 12.7 (12.0–12.7) | 13.1 (13.0–13.3) |
| `open` median (ms) | 15.7 (15.5–16.0) | 9.5 (8.9–9.6) | 15.9 (15.6–16.2) | 24.0 (23.7–24.0) |
| `open` p95 (ms) | 18.6 (18.4–19.2) | 11.4 (10.7–11.6) | 19.3 (18.9–19.5) | 29.0 (27.7–31.0) |
| `open_input_ready` median (ms) | n/a | 159.3 (159.0–159.8) | n/a | 160.7 (160.7–161.1) |
| `open_input_ready` p95 (ms) | n/a | 168.6 (168.4–184.0) | n/a | 164.8 (163.4–165.5) |
| `observe` median (ms) | 43.8 (43.2–44.0) | 6.7 (6.1–6.9) | 44.1 (43.4–44.1) | 9.3 (9.1–9.4) |
| `observe` p95 (ms) | 46.3 (45.3–48.1) | 8.8 (8.7–9.5) | 47.9 (46.5–48.0) | 10.4 (10.1–12.2) |
| `get_attribute` median (ms) | 1.9 (1.9–2.0) | 0.8 (0.8–0.8) | 1.9 (1.9–1.9) | 2.8 (2.7–3.0) |
| `get_attribute` p95 (ms) | 2.0 (2.0–2.1) | 2.1 (1.7–2.1) | 2.0 (2.0–2.2) | 3.7 (3.5–5.1) |
| `click` median (ms) | 977.9 (958.3–1000.5) | 167.9 (167.5–169.3) | 933.4 (927.1–940.6) | 171.1 (170.9–171.2) |
| `click` p95 (ms) | 1142.3 (1140.8–1166.9) | 176.2 (175.5–176.8) | 1088.4 (1079.7–1108.8) | 174.1 (173.3–174.7) |
| `type` median (ms) | 266.1 (258.6–342.4) | 169.9 (169.6–170.5) | 289.0 (254.9–297.0) | 179.1 (179.0–179.1) |
| `type` p95 (ms) | 387.0 (385.9–387.6) | 176.5 (176.1–179.1) | 388.7 (385.7–392.2) | 183.2 (182.4–183.7) |
| `fill` median (ms) | 339.4 (319.0–364.4) | n/a | 282.7 (275.7–305.5) | n/a |
| `fill` p95 (ms) | 384.6 (384.0–392.0) | n/a | 383.8 (383.1–386.3) | n/a |

### Reading

- **Memory: about level once one Firefox 159 default is off.**
  - **The default.** Stock Firefox 159 enables ML field classification for form autofill (`extensions.formautofill.useml`, on by default in `all.js`). The first time a form field takes focus, it starts an inference process of about 500 MiB. That process is a fixed cost of about 550 MiB that stays for the browser's lifetime. It is behind the honest 1-tab figure of 1,021 MiB, and it is why stock honest Firefox holds fewer tabs per GiB in total (10.3 against 13.0).
  - **Bisection.** Each variant was 31 rounds on the form page:
    - navigation, rAF waits, clicks, pointer moves or keys with no focused field: 597–631 MiB;
    - typing into the focused search field: 1,084–1,126 MiB, whichever input path was used;
    - typing with `useml` false: 567 MiB;
    - typing with `addresses.supported` "off": 1,133 MiB.
  - **Camoufox does not pay it.** Its `camoufox.cfg` turns address and card autofill off.
  - **With ML autofill off,** honest Firefox costs 15% more at 1 tab and 8% more at 5. It is level at 10 tabs and 1–3% lower at 20.
  - **Marginal cost.** About 52 MiB per further tab, against 58–60 MiB (19.8 against 17.2–17.7 tabs per GiB).
  - **Summed RSS** is 20% lower from 10 tabs up.
  - **E5's "less than half the memory" does not hold under E4's definitions.**
    - E5 summed `footprint`'s report rather than `ri_phys_footprint`.
    - E5's Camoufox baseline was beta.36 driven by its own Playwright script with a generated fingerprint, not live-web's driver.
    - The page sets differed.
- **Processes.** Honest Firefox runs 9 processes at 1 tab where Camoufox runs 6: the parent, five content-type processes, and the utility, socket and RDD processes. Honest Firefox reaches its cap of 12 at 5 tabs. Camoufox has 10 at 5 tabs and reaches 13 from 10.
- **Idle CPU.** About 2.5% of a core at 1 tab against 0.6–0.8%. At 5–20 tabs the two are within 0.1–0.9 points.
- **Cold start.**
  - With a fresh profile, honest is faster (1.27–1.35 s against 1.77 s).
  - With a reused profile, honest is slower (1.46–1.49 s against 1.00–1.04 s). The honest figure is from launch to the extension's WebSocket hello, a new window, and a loaded page. The prototype stops Firefox with SIGTERM between samples, and why a reused profile starts slower than a fresh one was not established.
- **Commands that do the same work.**
  - `open` (load only):
    - honest stock: 9.5 ms;
    - honest ML-off: 24.0 ms;
    - Camoufox: 15.7–15.9 ms.
  - `get_attribute`:
    - honest stock: 0.8 ms;
    - honest ML-off: 2.8 ms;
    - Camoufox: 1.9 ms.

  The two honest configurations differ by a factor of 1.5–3.5 on these rows, consistently across rounds, although the pref is their only configured difference. That gap is unexplained, so neither engine is clearly faster on these rows.
- **Commands that do different work. These are not compared:**
  - **`observe`.** Honest `observe` is an isolated-world walk that returned 19 lines (622 bytes) on the form page. live-web's `read` is an accessibility snapshot with refs that returned 9 lines (268 bytes). On this page E5's observer emits more, not less. The work differs, so 6.7–9.3 ms against 44 ms is not a like-for-like latency.
  - **`click`.** Honest `click` is a 12-step path at 8 ms spacing, a hover check and a 60 ms hold: about 170 ms. live-web's click runs its own glide and press delays: about 0.95 s.
  - **`type`.** Honest `type` is that click, then zero-delay keys through `nsITextInputProcessor`. live-web's `type` paces its keys.
  - **`fill`.** Honest has no `fill`.
  - **`open_input_ready`** adds the input-security settle wait (four frames and 150 ms) that honest input needs after a load. It has no Camoufox counterpart, because Juggler's dispatch is not subject to that guard.

A defect found on the way, not fixed: native synthesis never set `:hover` in the window that Firefox opens at startup, so E5's click spent 20 nudges (about 1.1 s) before pressing. Windows created through `windows.create` hover normally. The adapter therefore drives a window it creates and closes the startup window.

## Input discriminator

### Method

- **Same arms, same seeds.** E2's `generate_arm` ran unchanged on both engines. Each engine got the same seed per run, so both engines replayed identical plans, trajectories and key timings. Only the dispatch path differed:
  - honest: `sendNativeMouseEvent` into headless Firefox 159, and `nsITextInputProcessor` keys;
  - Camoufox beta.41: Juggler, through E2's own Playwright launcher.
- **Arms.** `glide`, `mj-human`, `mj-fast`, `hf-1.00`, `hf-0.80` and `hf-0.35`. Each ran 5 runs of 60 targets and 10 phrases.
- **One seed replaced.** With seed 116003, the `hf-0.80` plan misses a target and the capture page never advances. It stalled on both engines. Runs 3 and 4 of that arm were regenerated on both engines with seeds 216000 and 216001.
- **Scoring.** E2's `discriminate` scored all 12 arms in one invocation, so both engines faced the same human samples, folds and bootstrap:
  - SapiMouse: 11,572 hops from 120 users.
  - Aalto: 5,898 windows from 365 people.
  - KeyRecs: 12,321 windows from 99 people.
  - Each pointer row is 295 agent hops against 1,180 distance-matched human hops. Each key row is 50 agent windows against 400 human windows.
- **Controls** reproduce E2's:
  - Keys, Aalto split: 0.54. E2 had 0.44–0.48.
  - Keys, Aalto against KeyRecs: 0.81 boosting, 0.91 GRU. E2 had 0.79 and 0.88.
- **Pacing.** The generator's lateness p95 was 2.15–2.21 ms on every arm on both engines, so neither driver distorted the plan.

### Results

The E2 column is E2's published result on Camoufox beta.36, with different seeds and a different human draw. It is context, not a paired comparison.

| Arm | Engine | ms per click | Pointer AUC [95% CI] | with sampling | ms per char | Keys AUC [95% CI] | with sampling | Double Agent (5 runs) |
| --- | --- | ---: | --- | ---: | ---: | --- | ---: | --- |
| `glide` | Camoufox beta.41 | 608 | 1.000 [1.00–1.00] | 1.00 | 209.0 | 0.985 [0.97–0.99] | 0.99 | human 0.97 |
| | honest | 578 | 1.000 [1.00–1.00] | 1.00 | 203.6 | 0.989 [0.98–1.00] | 0.98 | human 0.97 |
| | E2, beta.36 | 570 | 1.000 [1.00–1.00] | 1.00 | 201.0 | 0.969 [0.94–0.99] | 0.98 | human 0.97 |
| `mj-human` | Camoufox beta.41 | 640 | 0.998 [0.99–1.00] | 1.00 | 201.8 | 0.993 [0.98–1.00] | 0.99 | human 0.99 |
| | honest | 651 | 0.995 [0.99–1.00] | 1.00 | 202.1 | 0.988 [0.98–0.99] | 1.00 | human 0.99–1.00 |
| | E2, beta.36 | 658 | 0.992 [0.98–1.00] | 1.00 | 201.2 | 0.991 [0.98–1.00] | 1.00 | human 0.99 |
| `mj-fast` | Camoufox beta.41 | 321 | 0.999 [1.00–1.00] | 1.00 | 97.5 | 1.000 [1.00–1.00] | 0.99 | human 0.98–0.99 |
| | honest | 322 | 0.999 [1.00–1.00] | 1.00 | 98.1 | 1.000 [1.00–1.00] | 1.00 | human 0.99–1.00 |
| | E2, beta.36 | 297 | 0.998 [1.00–1.00] | 1.00 | 101.1 | 1.000 [1.00–1.00] | 1.00 | human 0.98–0.99 |
| `hf-1.00` | Camoufox beta.41 | 588 | 0.965 [0.96–0.97] | 0.99 | 177.2 | 0.733 [0.46–0.91] | 0.80 | human 0.99 |
| | honest | 634 | 0.947 [0.93–0.96] | 0.99 | 167.7 | 0.724 [0.50–0.92] | 0.81 | human 1.00 |
| | E2, beta.36 | 627 | 0.960 [0.95–0.97] | 0.99 | 202.4 | 0.603 [0.44–0.73] | 0.74 | human 0.99 |
| `hf-0.80` | Camoufox beta.41 | 515 | 0.975 [0.97–0.98] | 1.00 | 140.1 | 0.920 [0.88–0.95] | 0.95 | human 0.99 |
| | honest | 562 | 0.964 [0.95–0.97] | 0.99 | 150.6 | 0.908 [0.87–0.94] | 0.93 | human 1.00 |
| | E2, beta.36 | 457 | 0.957 [0.92–0.99] | 1.00 | 158.0 | 0.780 [0.68–0.90] | 0.87 | human 0.99 |
| `hf-0.35` | Camoufox beta.41 | 246 | 0.994 [0.98–1.00] | 0.99 | 71.7 | 1.000 [1.00–1.00] | 1.00 | human 0.99 |
| | honest | 277 | 0.993 [0.98–1.00] | 1.00 | 75.8 | 1.000 [1.00–1.00] | 1.00 | human 1.00 |
| | E2, beta.36 | 262 | 0.987 [0.96–1.00] | 1.00 | 79.6 | 0.981 [0.95–1.00] | 0.96 | human 0.99 |

Notes on the table:
- Columns are defined as in E2: trace medians for speed, and "best behavioural" over boosting, logistic regression and the GRU.
- The honest `hf-0.80` row has 294 hops, because one click arrived without an approach.
- The `hf-*` speeds differ between engines because they are medians over five per-run personas. The plans are identical. ms per click also includes the engine's own dispatch time.

### Reading

- **The engine does not move the behavioural score.**
  - On every arm, the two engines' pointer CIs overlap or touch. The largest gap, `hf-1.00` at 0.947 against 0.965, is in honest Firefox's favour.
  - Key AUCs are within 0.01 on every arm. Key timing is set by the generator, and both engines report integer-millisecond timestamps.
  - The motor model, not the browser, is what E2's discriminator sees. E2's fix list (deceleration, path bend, interval spread, holds, digraphs) applies unchanged to honest Firefox.
- **The rate feature changes sides.**
  - On Camoufox, `raw_dt_median` is 8 ms and `raw_events_per_100ms` is 10.7–12.4, against the humans' 17 ms and 5.6. These are the top univariate features for `mj-human`, `hf-1.00` and `hf-0.80`, at AUC 0.92–0.95.
  - On honest Firefox, the same 8 ms plan arrives at a median of 16 ms and 5.2 events per 100 ms, because Firefox coalesces native moves to its 60 Hz refresh. `raw_events_per_100ms` falls to 0.67 univariate or less. `raw_dt_median` remains, at 0.84–0.88 univariate, from spread rather than level: honest quartiles are 15/16/18 ms against the humans' near-constant 17.
  - The "with sampling" column stays at 0.99–1.00 on both engines, because the behavioural features already separate.
- **Double Agent called every run on both engines human,** at p 0.97–1.00.
  - It fired the same signals on both engines, plus one extra on honest Firefox: `human.coalesced_samples` (−1.2), in all 30 honest runs and no Camoufox run.
  - Honest Firefox therefore looked more human to it. No Double Agent signal reacted to the zero-pressure presses described below.
- **Keys `hf-0.80` scored higher than in E2** (0.91–0.92 against 0.78).
  - It moved equally on both engines, so the generator and the draw caused it, not the engine.
  - This run's `hf-0.80` personas typed faster (140–151 ms per character against 158), and two of its runs came from replacement seeds.
  - Under E2's 0.79 threshold, `hf-0.80` typing is not clean in this draw. `hf-1.00` (0.72–0.73, CI to 0.46) still is.

## Engine-level separators

All 30 runs per engine come from the arms above. The capture page recorded the signals through its own listeners. `e9_separators.py` summarises them.

| Signal | Honest Firefox 159, headless | Camoufox beta.41, headless | E2, Camoufox beta.36 |
| --- | --- | --- | --- |
| rAF interval quartiles | 16.26 / 16.66 / 16.78 ms; median 16.66–16.68 ms in every run | 87.5 / 127.8 / 139.8 ms; per-run median 61–139 ms | about 100 ms |
| `pointermove` interval quartiles | 15 / 16 / 18 ms | 8 / 8 / 9 ms | 8 ms |
| Moves with `getCoalescedEvents()` > 1 | 75% (2 in 66%, 3 in 9%) | 0% | 0% |
| Interval between coalesced samples | 7 / 8 / 8 ms, the generator's clock | n/a | n/a |
| `pointerrawupdate` per `pointermove` | 1.84 | 1.00 | 1.00 |
| `pointermove` per frame | 1 (35,431 frames) or 2 (400) | 1 to 9 or more; 9+ in 3,377 frames | spread over a 100 ms frame |
| Move after frame quartiles | 9.2 / 11.5 / 14.0 ms | 27 / 58 / 93 ms | 23 / 51 / 85 ms |
| `screenX − clientX`, `screenY − clientY` | (0, 85) on every event | (4, 89) on every event | (4, 89) |
| `buttons` on `pointerdown` | **0** on all 1,800 | 1 | not reported |
| `pressure` on `pointerdown` | **0** on all 1,800 | 0.5 | 0.5 |
| `pressure` on move, width × height | 0, 1 × 1 | 0, 1 × 1 | not reported |
| `pointerType`, `mozInputSource` | mouse, 1 | mouse, 1 | mouse, 1 |
| `isTrusted` | all 121,360 events | all 145,930 events | all |
| Pointer and key timestamps | integer milliseconds | integer milliseconds | not reported |
| rAF timestamps | fractional in 98% | fractional in 98% | not reported |
| Wheel | `deltaMode` 0, pixel deltas | `deltaMode` 0, pixel deltas | mode 0 pixels |

### Readings

- **Honest presses are visibly unpressed.** Every honest `pointerdown` reports `buttons` 0 and `pressure` 0. A real mouse press reports 1 and 0.5.
  - The cause is in Gecko, at `FIREFOX_159_0_RELEASE`. `HeadlessWidget::SynthesizeNativeMouseEvent` (`widget/headless/HeadlessWidget.cpp`) sets `mButton` and `mClickCount` but never `mButtons`.
  - `WidgetMouseEventBase::ComputeMouseButtonPressure` (`widget/MouseEvents.h`) derives pointer pressure from `mButtons`, so it yields 0.
  - Headed macOS fills `mButtons` from the `NSEvent` (`nsCocoaWindow.mm`), and the click then reports 0.5. The tell is therefore specific to headless native synthesis, not to Firefox.
  - A page needs one line to see it: `e.buttons === 0` on `pointerdown`. Double Agent 0.4.1 does not check it.
  - Through native synthesis, fixing it needs a Gecko change (set `mButtons` in the headless widget) or a headed window. This experiment's rules allowed neither.
- **Honest Firefox's event stream is coherent with a 60 Hz device.** The pieces agree:
  - rAF at 16.7 ms;
  - one move per frame, landing 9–14 ms after the frame;
  - the 8 ms generator samples batched two to a move and exposed through `getCoalescedEvents()`;
  - `pointerrawupdate` firing for each underlying sample.

  That is how Firefox dispatches a real mouse that is faster than the display.
- **Camoufox's stream is not coherent.** Uncoalesced 8 ms moves arrive inside frames of 61–139 ms, up to nine or more per frame.
  - E2 attributed the slow rAF to its agent shell's timer throttling. This run contradicts that. Camoufox beta.41 ran at a median of 128 ms in the same session, on the same host, in the same minutes in which honest Firefox held 16.66 ms.
  - The throttling therefore belongs to Camoufox's headless configuration or build. Nothing in `camoufox.cfg` explains it, and its cause was not established.
- **Offsets.**
  - Honest Firefox reports `screenX`/`screenY` 0 and an 85 px chrome height, which agree with its events.
  - Camoufox's identity reports `screenX`/`screenY` 240/90 while its events show (4, 89). That is #240.
- **Honest Firefox's headless screen is a new tell.**
  - The headless screen is 1366 × 768, smaller than the 1440 × 900 window. A page can see a window larger than its screen.
  - Camoufox reports a 1920 × 1080 screen.
  - Whether `MOZ_HEADLESS_WIDTH` and `MOZ_HEADLESS_HEIGHT` resize the headless screen as well as the window was not tested.
- **Shared signals.** Pointer type, input source, contact size, trust, timestamp granularity and wheel mode are the same on both engines. They match a mouse, not a trackpad.

## Event-rate check: is 8 ms against 17 ms a hardware artefact?

**Partly. The 17 ms is a display rate, not a mouse rate. The 8 ms on Camoufox is a generator rate, not a hardware one.**

- **SapiMouse is a 60 Hz-display dataset.** Of 245 sessions, by session median move interval:
  - 216 fall at 13–20 ms (all quartiles 17 ms);
  - 22 at 9 ms or less;
  - 3 at 9–13 ms;
  - 4 above 20 ms.

  Browsers dispatch coalesced `pointermove`/`mousemove` once per refresh, so a 17 ms mode is the display's 60 Hz frame. It is not the mouse's polling rate, which is 125 Hz or more on almost any USB mouse. The 22 fast sessions are consistent with uncoalesced or higher-refresh setups.
- **On a 120 Hz display, real input dispatches near 8.3 ms.** The user's Mac has a ProMotion panel, so Zen on it would likely dispatch moves at about 8.3 ms, coalescing the faster samples beneath.
  - A real human there would therefore score "agent-like" on `raw_dt_median` against SapiMouse.
  - The 8 ms against 17 ms separator in E2 is partly an artefact of comparing a 60 Hz human population with an 8 ms generator.
- **The Camoufox 8 ms is not that hardware.** It is E2's generator step, dispatched one event per step by Juggler. It comes with no coalescing, one raw update per move and a 10 Hz frame clock. That combination matches no display.
  - What separates it is incoherence across signals, not the 8 ms alone.
  - E2's `mj-fast@16.6667ms` arm already showed that the rate feature leaves the top features when the clock moves to 16.7 ms.
- **Honest Firefox ties dispatch to its own refresh.** Headless Firefox runs a 60 Hz software vsync, so it presents a coherent 60 Hz device whatever the host display. That matches SapiMouse's majority. It would not match a ProMotion user whose own record shows 8.3 ms.

**What E3 will settle.** Running `python -m benchmark.input capture` in Zen records the same fields for the user's own hands and hardware:
- Zen's rAF interval on the user's display: 8.3 ms or 16.7 ms.
- Move interval and coalesced share, per device (mouse and trackpad). This settles whether 8 ms is the user's normal rate.
- `pointerrawupdate` per move.
- `buttons` and `pressure` on press, and `pointerType`/`mozInputSource`. This shows what a trackpad presents (`mozInputSource` 5, pressure variation).
- The screen-minus-client offsets and timestamp granularity in a headed browser.

Rerunning `discriminate --reference` with that record replaces the 60 Hz population with the user's own.

One caveat for E3. The 1280 × 800 @ 60 Hz display that appears to be E5's leftover virtual display is still attached. If Zen's window sits on it, E3 records 60 Hz. Whether to remove it before capture is the user's call. This run did not touch it.

## Limits

- **Headless only.** Every honest number is headless native synthesis. A headed honest Firefox would have `mButtons` set, the host's refresh rate and a real screen. None of that was measured.
- **One host, one session.** Medians over three rounds; the load average stayed at 1.2–2.5.
- **Command latency.** Only `open` and `get_attribute` do the same work on both engines. The 1.5–3.5× gap between the two honest configurations on those rows is unexplained and larger than the gap between the engines.
- **The ML-autofill finding is from one bisection.** It was 31 rounds per variant on one page, typing into one field. Whether other ML features in 159 start similar processes on other pages was not tested.
- **The discriminator inherits E2's limits.** That covers the public human populations, the in-sample `hf` calibration and the copy-typing task. The E2 column is a different draw and is not paired.
- **The Camoufox rAF cause is open.** The throttling is reproducible in this session, but its source was not found.
