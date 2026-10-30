# E2b: agent input scored against the user's own record

Date: 2026-10-30. Evidence, not requirements.

E2 ([#255](https://github.com/grisetio/live-web/pull/255)) scored agent input against public corpora. E9 ([#256](https://github.com/grisetio/live-web/pull/256)) drove the same arms through an honest Firefox. E2b re-scores every arm against one reference: the user's E3 capture, a single 52-second trackpad and keyboard session in Zen. It then fits the motor model's timing to that capture.

The capture was read locally. This report, the branch and the PR contain only aggregate statistics from it.

| Component | Identifier |
| --- | --- |
| live-web | `main` at `bbc5b28`, with #255 and #256 merged locally (`2c8ebe8`) |
| Camoufox | 158.0.1-beta.41, the pinned Nix build (`5200w2lc…-camoufox-browser-158.0.1-beta.41`) |
| Honest Firefox | Firefox 159.0 aarch64, Taskcluster task `dYlbPqihRfu2WgiEiDKyfQ`, driven through E9's adapter |
| Models | the `input-discriminator` group from #255 |
| Reference | 23 usable hops, 81 keystrokes in 8 ten-key windows; targets section 35.3 s, typing 21.1 s |

**Build verification.** The Firefox DMG was downloaded into an empty `.work/e2b/`:
- Its SHA-512 matched the task's `target.checksums`.
- Its SHA-256 matched `chain-of-trust.json`.
- The ed25519 signature on that file verified against scriptworker's docker-worker key `Kz/aZIVe…flwik=`.

**Run conditions.**
- Every page was a loopback fixture, every profile was temporary, and both engines ran headless.
- No input was posted to the desktop.
- `.work/e2b/` was deleted at the end.

## Method

**Arms.**
- From #255: glide, mj-human, mj-fast, hf-1.00, hf-0.80 and hf-0.35.
- Today's broker primitives:
  - `today-click-type`: Playwright click, then type.
  - `today-click-fill`: Playwright click, then fill.
- Two arms fitted here: `fit-1.00` and `fit-fast`.

**Runs.**
- Each arm ran 5 times per engine, one launch per run, with 40 targets and 6 phrases.
- Honest Firefox has no fill, so `today-click-fill` ran on Camoufox only.
- On honest Firefox, `today-click` is E9's 12-step, 8 ms glide followed by a 60 ms press. On Camoufox, Playwright's click produces no movement at all.

**Groups.**
- Human pointer data is split into 8 groups of 3 consecutive hops.
- Human key data is split into 8 ten-key windows, each window its own group.
- Each agent run is a single group.
- Agent hops are distance-matched to the human hops, at up to 6 agent hops per human hop.

**Model.** The primary model is logistic regression under grouped stratified CV. E2's gradient boosting cannot split with 23 human rows (`min_samples_leaf` is 20), so it is reported in the JSON but not used for verdicts.

**Feature sets.** Each action is scored twice:
- **motion**: E2's shape and timing features plus landing error.
- **all**: motion plus the engine features. These are the move interval, per-hop coalesced share, raw updates per move, frame interval, moves per frame and move phase after the frame for pointers, and E2's sampling features for keys.

**Baselines.**
- **Split-half (human vs human).** The capture's own groups are split in half 60 times, and each half is scored against the other. This is the 95th-percentile AUC that this person reaches against themselves.
- **Design-matched permutation null.** Group labels are permuted 200 times under the same design. An arm is *detected* when p < 0.05.

**Power.** Hanley–McNeil standard error, inflated by the design effect implied by the observed group-bootstrap CI. Two figures are given:
- `n detect`: the number of human examples (hops or ten-key windows) from this person at which the CI would exclude 0.5.
- `n split`: the number at which it would exclude the split-half q95.

A value of 2 means the verdict is already settled at the smallest size.

### Baselines and the power they allow

| Action | Split-half q95, motion | Split-half q95, all | Permutation null q95 |
| --- | ---: | ---: | ---: |
| Pointer (23 hops, 8 groups) | 0.773 | 0.773 | 0.743 |
| Keys (8 windows) | 0.938 | 1.000 | 0.591 |

**Pointer.** The pointer split-half is usable. The person's own halves separate at up to 0.77, so "indistinguishable from the user" can only mean an AUC at or below about 0.77 with this record.

**Keys.** The key split-half is uninformative. Four windows against four reach an AUC of 0.94–1.0 by chance, so every key result counts as "within" it.

For keys, read the permutation p-value and `n detect` instead. Without clustering, the windows needed for a CI to exclude 0.5 are:

| True AUC | Windows needed |
| ---: | ---: |
| 0.55 | 141 |
| 0.6 | 33 |
| 0.7 | 7 |

## Goal 1: AUC per arm and engine

Each cell gives the linear AUC with its 95% group-bootstrap CI, the permutation p-value, then `n detect / n split`. Pointer values come from distance-matched hops; key values from ten-key windows.

### Camoufox beta.41

| Arm | Pointer motion | Pointer all | Keys motion | Keys all |
| --- | --- | --- | --- | --- |
| fit-1.00 | 0.83 [0.73–0.92] p 0.020, 2/63 | 1.00 [1.00–1.00] p 0.005 | 0.66 [0.44–0.87] p 0.110, 17 | 0.59 [0.38–0.82] p 0.159, 50 |
| fit-fast | 0.84 [0.73–0.94] p 0.025, 2/50 | 1.00 [1.00–1.00] p 0.005 | 0.89 [0.79–0.97] p 0.025, 2 | 0.81 [0.66–0.94] p 0.040, 2 |
| glide | 1.00 [1.00–1.00] p 0.005 | 1.00 [1.00–1.00] p 0.005 | 0.78 [0.64–0.92] p 0.055, 2 | 0.81 [0.68–0.93] p 0.045, 2 |
| mj-human | 1.00 [1.00–1.00] p 0.005 | 1.00 [1.00–1.00] p 0.005 | 0.87 [0.72–0.97] p 0.045, 2 | 0.90 [0.76–0.98] p 0.035, 2 |
| mj-fast | 1.00 [1.00–1.00] p 0.005 | 1.00 [1.00–1.00] p 0.005 | 1.00 [1.00–1.00] p 0.010 | 1.00 [1.00–1.00] p 0.010 |
| hf-1.00 | 0.97 [0.94–1.00] p 0.010 | 1.00 [1.00–1.00] p 0.005 | 0.61 [0.34–0.85] p 0.159, 50 | 0.59 [0.32–0.81] p 0.164, 62 |
| hf-0.80 | 1.00 [1.00–1.00] p 0.005 | 1.00 [1.00–1.00] p 0.005 | 0.62 [0.38–0.85] p 0.279, 32 | 0.61 [0.39–0.83] p 0.284, 35 |
| hf-0.35 | 1.00 [1.00–1.00] p 0.005 | 1.00 [1.00–1.00] p 0.005 | 0.99 [0.99–1.00] p 0.015 | 0.99 [0.98–1.00] p 0.015 |
| today-click-type | no movement: 195 clicks with no approach | same | 1.00 [1.00–1.00] p 0.015 | 1.00 [1.00–1.00] p 0.010 |
| today-click-fill | no movement | same | no key events | same |

### Honest Firefox 159

| Arm | Pointer motion | Pointer all | Keys motion | Keys all |
| --- | --- | --- | --- | --- |
| fit-1.00 | 0.80 [0.67–0.91] p 0.015, 3/350 | 0.93 [0.84–0.99] p 0.025 | 0.61 [0.38–0.86] p 0.080, 41 | 0.61 [0.37–0.91] p 0.050, 55 |
| fit-fast | 0.83 [0.73–0.91] p 0.025, 2/59 | 0.97 [0.93–1.00] p 0.020 | 0.93 [0.86–0.98] p 0.020, 2 | 0.89 [0.81–0.96] p 0.030, 2 |
| glide | 1.00 [1.00–1.00] p 0.005 | 1.00 [1.00–1.00] p 0.005 | 0.75 [0.54–0.92] p 0.045, 5 | 0.82 [0.66–0.95] p 0.030, 2 |
| mj-human | 1.00 [1.00–1.00] p 0.005 | 1.00 [1.00–1.00] p 0.005 | 0.80 [0.64–0.92] p 0.045, 2 | 0.84 [0.69–0.95] p 0.050, 2 |
| mj-fast | 1.00 [1.00–1.00] p 0.005 | 1.00 [1.00–1.00] p 0.005 | 1.00 [1.00–1.00] p 0.005 | 1.00 [1.00–1.00] p 0.010 |
| hf-1.00 | 0.96 [0.91–0.99] p 0.010 | 0.98 [0.95–1.00] p 0.010 | 0.63 [0.39–0.83] p 0.219, 27 | 0.68 [0.48–0.86] p 0.169, 10 |
| hf-0.80 | 0.97 [0.91–1.00] p 0.010 | 0.98 [0.94–1.00] p 0.005 | 0.58 [0.35–0.83] p 0.313, 82 | 0.57 [0.34–0.80] p 0.338, 94 |
| hf-0.35 | 1.00 [1.00–1.00] p 0.005 | 1.00 [1.00–1.00] p 0.005 | 1.00 [0.99–1.00] p 0.010 | 1.00 [0.98–1.00] p 0.010 |
| today-click-type | 1.00 [1.00–1.00] p 0.005 | 1.00 [1.00–1.00] p 0.005 | 1.00 [1.00–1.00] p 0.005 | 1.00 [1.00–1.00] p 0.005 |
| today-click-fill | not run (no fill) | | | |

### Reading

**Pointer.**
- Every arm is detected on pointer motion in both engines.
- Only the fitted arms come near the user's split-half: 0.80–0.84 against 0.77.
- hf-1.00, E2's human-pace arm, scored 0.96 against the public corpora and scores 0.96–0.97 against this person. Its tell is `speed_cv` (0.96–0.99 alone): its speed profile is far smoother than this trackpad's.
- glide and mj-human are separated by `speed_cv` alone at an AUC of 1.0.
- The fitted arms are separated by:
  - start-of-movement shape: `start_speed_share` and `acceleration_peak`, about 0.82 each alone;
  - path texture: `turning_sd`, `submovements` and `max_deviation`, 0.73–0.75 each alone.

**Engine features.**
- Adding engine features makes every Camoufox arm separable at 1.0. Each of `frame_ms`, `moves_per_frame` and `move_phase_ms` gives 1.0 alone.
- On honest Firefox, engine features add less: the fitted arm goes from 0.80 to 0.93. The remaining engine tell is `frame_ms` (0.95 alone; see Goal 3).

**Keys.**
- Arms at human pace (fit-1.00, hf-1.00 and hf-0.80) are not detected with 8 windows: AUC 0.57–0.68, p 0.05–0.34.
- 17–94 windows would settle them, which is 170–940 keystrokes against the 81 captured.
- Faster arms are detected, by `hold_p90` and `dd_p50`.

**Engines and today's primitives.**
- The two engines agree on motion verdicts to within the CI for every arm. The motor model, not the engine, sets the motion AUC.
- Today's click, type and fill are separable at 1.0 by construction in both engines:
  - A click with no approach has no hop.
  - Typed characters arrive at 2.4 ms per character on Camoufox and 0.1 ms per character on honest Firefox.
  - Fill produces no key events.

## Goal 2: fitted timing and the fastest clean setting

### Capture aggregates

| Quantity | Capture |
| --- | --- |
| Click hold | median 75 ms, log sd 0.11 |
| Settle (stop to press) | median 114 ms, log sd 0.28 |
| Key hold | median 89 ms, log sd 0.25 |
| Inter-key, down to down | median 135 ms, log sd 0.42 |
| Pauses in typing | 2.6% of intervals; none tied to spaces |
| Speed profile | 186 ms/bit, peak at 10% of the movement, speed CV 1.63, 2% of peak speed at the end, straightness 0.89, 1.35 pauses and 1.65 submovements per hop |
| Landing | median radius 0.24 of target size |

### Fitted parameters

The fit is a coordinate descent on the medians of the shape features. Each candidate is replayed offline on the human's own 23 (start, target) tasks and 2 phrases. The result is `fit-1.00`:

| Parameter | Value |
| --- | --- |
| Click hold / settle | 75 ms / 114 ms, with the capture's log spreads |
| Key hold | 89 ms, log sd 0.25 |
| Key interval | 137.8 ms, log sd 0.42; no word pauses |
| Movement base | 94.9 ms/bit. The rest of the 186 ms/bit comes from dwells and corrections. |
| Dwell before correction | probability 0.6, 100–500 ms |
| Correction | probability 0.75, 80–220 ms |
| Speed profile | profile sigma 0.7, spread 0.5, cap 1.5 |
| Path | tremor 0.1 px, bend 0.05, primary lateral error 0.03 |
| Per-person timing spread | 0.05 for movement, hold and keys |

The fitted model's timing is made available as `HumanFit` fields: `dwell_probability`, `word_pause_ms`, `persona_timing_sigma` and `profile_sigma_cap`. Their defaults leave the behaviour of the existing arms unchanged.

### Does the fit close the gap?

| Action | fit-1.00 offline | fit-1.00 Camoufox | fit-1.00 honest | E2's hf-1.00, both engines |
| --- | ---: | ---: | ---: | ---: |
| Pointer motion | 0.82 [0.71–0.93] | 0.83 | 0.80 | 0.96–0.97 |
| Keys motion | 0.63 [0.44–0.82] | 0.66 | 0.61 | 0.61–0.63 |

**Pointer.**
- The fit roughly halves the distance to chance, from 0.97 to 0.80–0.83, but does not close it.
- The arm remains detected (p ≤ 0.02) and sits 0.03–0.06 above the person's own split-half.
- A held-out check fitted on even segments and scored on odd, and vice versa. It gave 0.82 and 0.91, so part of the in-sample gain is overfitting to 23 hops.
- Settling whether 0.80–0.83 is beyond this person's own variation needs 50–350 hops.

**Keys.** Timing was never the gap for key motion at human pace. hf-1.00 was already undetected, and the fit stays undetected.

### Fastest setting per action

Each component of `fit-1.00` was scaled offline toward machine speed, with every other component held at the fit. A component scaled to 0.7 runs in 70% of the human time. Three tests apply:
- **Split-half clean**: AUC ≤ the split-half q95.
- **Below null**: AUC ≤ the permutation-null q95.
- **No added separation**: AUC ≤ the upper CI bound of fit-1.00.

| Action | 0.5 | 0.6 | 0.7 | 0.8 | 0.9 | 1.0 | Split-half clean | Below null | No added separation |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | --- | --- | --- |
| Click (movement, settle and hold together) | 1.00 | 1.00 | 0.95 | 0.94 | 0.90 | 0.82 | none | none | 0.9 |
| Movement only | 0.95 | 0.95 | 0.84 | 0.88 | 0.87 | 0.82 | none | none | 0.7 |
| Settle only | 0.99 | 0.97 | 0.93 | 0.88 | 0.84 | 0.82 | none | none | 0.8 |
| Click hold only | 0.98 | 0.96 | 0.91 | 0.86 | 0.83 | 0.82 | none | none | 0.7 |
| Typing (interval and hold together) | 1.00 | 1.00 | 1.00 | 1.00 | 0.93 | 0.57 | 0.9 | 1.0 | 1.0 |
| Key interval only | 1.00 | 1.00 | 0.97 | 0.90 | 0.74 | 0.55 | 0.8 | 1.0 | 1.0 |
| Key hold only | 1.00 | 1.00 | 1.00 | 0.97 | 0.88 | 0.62 | 0.9 | none | 1.0 |

The `fit-fast` arm used 0.9 for both click and typing. In browsers it scored 0.83–0.84 on pointer motion, statistically the same as fit-1.00. On keys it scored 0.89–0.93 and was detected (p 0.02–0.025), confirming the null rather than the uninformative key split-half.

**Recommendation.** Machine speed stays the default, and slowing down applies only to what a page can observe:
- **Pointer: up to 0.9 overall.** No pointer setting is clean at any speed against this person. The obstacle is movement shape, not duration. Up to 0.9 overall, or 0.7 for movement time alone, costs no measured separation beyond the fit. Slowing further buys nothing.
- **Keys: human pace.** Any speed-up is detected. A 10% faster key interval moves the AUC from 0.55 to 0.74; a 10% shorter hold moves it from 0.62 to 0.88. Key hold and interval should run at the fitted human values whenever key events are observable.
- **Fill.** Fill emits no key events. It is detectable only by pages that expect keystrokes, which this experiment does not measure.

## Goal 3: impossible-device signals (for #260)

Signals are read from all capture records per engine (Camoufox 50, honest 45). Ranges are p5 / p25 / p50 / p75 / p95.

| Signal | Capture (Zen, trackpad) | Camoufox beta.41 headless | Honest Firefox 159 headless |
| --- | --- | --- | --- |
| rAF interval (ms) | 7.66 / 8.18 / 8.32 / 8.44 / 9.02 | 16.66 / 38.1 / 67.5 / 77.3 / 79.3 | 7.68 / 8.24 / 8.34 / 8.36 / 8.94 |
| Move interval (ms) | 7 / 8 / 8 / 9 / 9 | 7 / 7 / 8 / 9 / 16 | 7 / 8 / 8 / 9 / 16 |
| Moves per frame | 1: 95.6%, 2: 4.4% | 1: 16%; up to 9 | 1: 97.7%, 2: 2.3% |
| Move delay after frame (ms) | 0.8 / 2.1 / 4.3 / 6.4 / 7.6 | 4.9 / 12.9 / 29.7 / 49.1 / 64.0 | 1.0 / 2.3 / 4.2 / 6.2 / 7.4 |
| Dispatch latency, `now − timeStamp` (ms) | 2 / 4 / 6 / 8 / 9 | 0 / 0 / 1 / 1 / 1 | 1 / 2 / 4 / 6 / 8 |
| Moves with more than 1 coalesced event | 3.6%, inner gaps 6–9 ms | 0% | 6.7%, inner gaps 2–8 ms |
| `pointerrawupdate` per move | 1.036 | 1.000 | 1.071 |
| `pointerdown` buttons / pressure | 1 / 0.5 | 1 / 0.5 | **0 / 0 on every press** |
| `pointerup` buttons / pressure | 0 / 0 | 0 / 0 | 0 / 0 |
| Move pressure, width, height | 0, 1, 1 | 0, 1, 1 | 0, 1, 1 |
| `pointerType` / `mozInputSource` | mouse / 1, trackpad included | mouse / 1 | mouse / 1 |
| Predicted events | 0 | 0 | 0 |
| Timestamps with fractional ms | frames 98.5%; pointer, key and wheel 0% | 98%; 0% | 98%; 0% |
| Wheel `deltaMode` | 0 | 0 | 0 |
| Screen offsets per record | 1 | 1 | 1 |
| devicePixelRatio / moves on half pixels | 2 / 73% | 1 / 0% | 1 / 0% |

**Impossible combinations.**
- **Camoufox headless: fast input, slow frames.** Input arrives at about 125 Hz while frames arrive at 15–60 Hz. Up to 9 moves land in one frame, moves arrive up to 64 ms after a frame, and events are dispatched 0–1 ms after their timestamp. A physical 125 Hz mouse on a 60–120 Hz display cannot produce that pattern. Any one of the three frame features separates every hop at an AUC of 1.0. Coalescing never occurs (0%), and raw updates match moves exactly (1.000).
- **Honest Firefox headless: the press.** It matches the capture on frame cadence, phase, latency, coalescing and raw updates. Its remaining impossible signal is the press: `buttons` 0 and `pressure` 0 on all 2,070 `pointerdown` events. By the Pointer Events spec, an active primary-button press reports `buttons` 1 and `pressure` 0.5. Camoufox gets this right.
- **Honest Firefox headless: weaker tells.**
  - Its vsync is slightly more regular than the user's. Per-hop `frame_ms` separates at 0.95 alone.
  - Coalesced inner gaps reach 2 ms, below the 6–9 ms seen in the capture.
- **Both engines: display identity.** Both report devicePixelRatio 1 with integer coordinates. The user's display is DPR 2, with 73% of moves on half pixels. This is not impossible on its own, but it is inconsistent with a Retina Mac identity.

**Why E9 measured 60 Hz.** E9 recorded honest Firefox frames at about 16.7 ms. That host then had a 1280×800 @ 60 Hz virtual display left by E5. That display was gone during E2b, only the built-in display was listed, and honest headless frames ran at 8.3 ms. The 17 ms figure was very likely the virtual display's rate, not a property of honest Firefox. Camoufox's 17–80 ms cadence did not change with the display. It is Camoufox's own headless frame scheduling.

## Limits

- **One session.** The reference is one 52-second trackpad session by one person, with 23 usable hops and 81 keystrokes.
  - "Human" here means this person on this device on this day.
  - The key split-half baseline cannot discriminate at 8 windows.
  - Mouse hands, other days and other people are not represented.
- **In-sample fit.** The fit was tuned on the same 23 hops it is scored against. The held-out pointer AUC was 0.82–0.91, against 0.82 in sample.
- **Synthetic paths and timing.** Agent hops come from synthetic layouts whose distances are matched to the human's. The human's actual targets were replayed only in the offline fit and sweep.
- **Replaced launches.** Some launches failed and were replaced with a new seed:
  - Camoufox: 4 runs, all `BrowserType.launch` timeouts.
  - Honest Firefox: 7 runs, timeouts mid-run.

  Every arm has 5 complete runs per engine.
- **Pacing.** Lateness p95 was at most 2.0 ms on every arm.
- **Single host.** The engine-signal figures come from one host (Apple M4 Pro, built-in 120 Hz display). They are headless-mode values, not headful.
