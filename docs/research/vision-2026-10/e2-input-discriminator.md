# E2: an input discriminator sets the input speed

Date: 2026-10-30. Evidence, not requirements.

| Component | Identifier |
| --- | --- |
| live-web | branch base `d54bf0a`; harness in `benchmark/input/` |
| Camoufox browser | 156.0.1-beta.36 (`/nix/store/g67jjhnqapmazldrp70my3c2z41nb0jx-…`), headless, add-ons disabled, fresh temp profiles |
| Python camoufox / Playwright | 0.5.8 / 1.62.0 |
| Models | scikit-learn 1.9.1, torch 2.15.0, numpy 2.5.4 (opt-in `input-discriminator` group) |
| Double Agent | `@doubleagent-so/agent-detector` 0.4.1, MIT, built locally, loaded by the fixture only when asked |
| Host | macOS arm64, agent shell (timer-throttled, rAF about 100 ms) |

## Question

[#249](https://github.com/grisetio/live-web/pull/249) asked for a measured speed default in place of [#248](https://github.com/grisetio/live-web/pull/248)'s "fast person", which rested on Double Agent alone. E2 asks: what is the fastest input setting that an offline discriminator trained on human data cannot separate from humans? It also asks which features separate agent from human input, and which of those input generation can't fix.

## Answer

For pointer input, no setting reached the threshold. For typing, one did, but only at human pace.

- **Pointer: no setting was clean.**
  - The least separable arm was the human-fitted model at 0.8× human time: about 457 ms per click (move, settle and hold), AUC 0.957 [0.92–0.99].
  - At full human pace (627 ms per click) it was no better (0.960), and #248's minimum-jerk model at human pace scored 0.992.
  - Below about 0.65× human time, speed itself becomes the top feature: Fitts ms per bit is about 150 for humans and 90 for hf-0.80.
  - Above that, the remaining separation is in trajectory shape, not speed. Slowing down buys almost nothing for the pointer.
- **Typing: clean only at human pace.**
  - The fitted model at 1.0× (about 202 ms per character, about 60 wpm) scored AUC 0.60 [0.44–0.73]. Logistic regression scored 0.55 and the GRU 0.42.
  - The interval includes the 0.55 noise floor, though the point estimate sits above it.
  - The model was calibrated against these same human sets, so the true figure is likely higher (see Limits).
  - At 0.8× (158 ms per character) it scored 0.78 [0.68–0.90]. That is the level at which two human key datasets already separate (0.79), so it is clean only under that looser, justified threshold.
  - At 0.65× (130 ms per character) it scored 0.92 and separated.
  - #248's minimum-jerk typing scored ≥ 0.99 at every speed, including human pace.
- **Double Agent stays a weak check.**
  - Double Agent called every minimum-jerk and human-fitted arm human (p 0.94–0.995) at every speed down to mj-ultra (78 ms per click, 49 ms per character). It called only today's `element.click()` paths agent. It raised `bio.burst_dispatched_moves` for Camoufox `humanize` and mj-ultra but still called them human.
  - Speed limits taken from Double Agent are therefore not supported. The offline discriminator separates everything Double Agent passes.
- **Recommendation.**
  - Keep `mj-fast` (about 300 ms per click, about 100 ms per character) as the default only for reach against Double Agent-class checks, where it is clean and faster than any human-like setting.
  - Spend effort on trajectory shape and the browser-level signals below, not on slowing the pointer. Slowing buys at most 0.04 AUC.
  - Slow typing to the fitted human pace only where a measured signal shows keystroke-dynamics scoring.

## Method

- **Agent traces.**
  - Pinned Camoufox, loopback only.
  - The fixture page `benchmark/input/capture.html` records every event through its own listeners: pointer, coalesced and predicted lengths, rAF timeline, wheel, scroll, and key timing by position.
  - Each run covers 60 targets, a scroll section and 10 typed phrases.
  - Each arm has 5 runs with distinct seeds.
  - Target distances follow the SapiMouse log-normal fit (median 468 px, σ 0.77), so agent and human distances overlap.
- **Arms.**
  - Today's paths: `element.click()` with `type` or `fill`; live-web's `challenge_input` glide; Camoufox `humanize`.
  - #248's minimum-jerk model at the named speeds, a geometric sweep from human pace to the floor, and a 60 Hz clock variant.
  - A human-fitted model (`hf-*`), calibrated offline against the human marginals, swept by a time scale applied to movement, settle and typing intervals. Holds stay at human values.
- **Human data.** Each set was fetched into its own empty directory under `.work/e2/` and read as untrusted data. None is committed.

  | Set | Use | Licence |
  | --- | --- | --- |
  | SapiMouse (Sapientia, 120 users, browser task) | pointer | Apache-2.0 in the authors' repository (`margitantal68/sapimouse`); no licence on the data host |
  | KeyRecs (Zenodo 7886743, 99 people, free text) | keys | CC-BY-4.0 |
  | Aalto 136M keystrokes (first 400 participant files by HTTP range, 357 with usable windows) | keys | non-commercial research with attribution (readme) |

- **Features.**
  - Pointer: 25 rate-invariant features computed after linear resampling to a 60 Hz grid, for example Fitts ms per bit, settle and hold, speed-profile shape, straightness and deviation, overshoot, turning, pauses and jitter.
  - Pointer sampling features (raw interval, events per 100 ms) are kept apart and reported but excluded from "best behavioural".
  - Keys: 20 features per 32-stroke window after a 16 ms grid with random phase, for example hold and down-down quantiles, rollover, log-interval spread and skew, digraph-class ratios, pauses and Shift lead.
- **Models.**
  - Gradient boosting, logistic regression, and a GRU over the resampled sequence.
  - Cross-validation is grouped by user or run, and confidence intervals come from a group bootstrap.
  - The reported AUC is the best of the three model families.
  - Human samples are histogram-matched to each arm's distance range.
  - A key cross-dataset check trains on KeyRecs and tests on Aalto.

## Artefact controls

| Control | Result (best model AUC) | Reading |
| --- | --- | --- |
| Pointer, human vs human, user split | 0.44–0.54 | no leak through grouping |
| Pointer, SapiMouse 125 Hz vs 60 Hz users | raw sampling features 1.00; invariant features 0.71 (GRU 0.72) | resampling removes the rate. The residual is behavioural: its top features are ms per bit and hold, not rate |
| Pointer, 60 Hz users vs same-size 60 Hz users, 3 draws | 0.43–0.51 | the 0.71 above comes from population, not rate |
| Keys, Aalto split | 0.44–0.48 | no leak |
| Keys, Aalto vs KeyRecs | 0.79 boosting, 0.88 GRU | two human populations and tasks already separate this well |

So **0.55 is the in-population noise floor**, and between human populations the floor is **0.7–0.9**. A setting at or below about 0.79 against these sets would be indistinguishable from "a different group of humans".

- For the pointer, no arm came near either bound.
- For keys, the threshold decides the answer:
  - At 0.55, the fastest clean setting is `hf-1.00`, at 202 ms per character.
  - At 0.79, it is `hf-0.80`, at 158 ms per character.

## Results

| Arm | ms per click | Pointer AUC [95% CI] | with sampling | ms per char | Keys AUC [95% CI] | with sampling | Double Agent (5 runs) |
| --- | --- | --- | --- | --- | --- | --- | --- |
| `today-click-fill` | 0 (no approach) | **1.00 by construction** | – | 0 (fill) | 1.00 by construction | – | agent 0.97 |
| `today-click-type` | 0 (no approach) | **1.00 by construction** | – | 3.5 | **1.000 [1.00–1.00]** | 1.00 | agent 0.77 |
| `cursory` | 762.0 | 1.000 [1.00–1.00] | 1.00 | 100.9 | 1.000 [1.00–1.00] | 1.00 | human 0.95 |
| `glide` | 570.0 | 1.000 [1.00–1.00] | 1.00 | 201.0 | 0.969 [0.94–0.99] | 0.98 | human 0.97 |
| `mj-human` | 658.0 | 0.992 [0.98–1.00] | 1.00 | 201.2 | 0.991 [0.98–1.00] | 1.00 | human 0.99 |
| `mj-sweep-0.15` | 497.0 | 0.995 [0.99–1.00] | 1.00 | 162.0 | 0.996 [0.99–1.00] | 1.00 | human 0.98–0.99 |
| `mj-sweep-0.30` | 323.0 | 0.996 [0.99–1.00] | 1.00 | 139.8 | 0.998 [1.00–1.00] | 0.99 | human 0.98–0.99 |
| `mj-fast` | 297.0 | 0.998 [1.00–1.00] | 1.00 | 101.1 | 1.000 [1.00–1.00] | 1.00 | human 0.98–0.99 |
| `mj-fast@16.6667ms` | 309.0 | 0.999 [1.00–1.00] | 1.00 | 101.3 | 0.998 [0.99–1.00] | 1.00 | human 0.98 |
| `mj-sweep-0.45` | 222.0 | 1.000 [1.00–1.00] | 1.00 | 109.8 | 1.000 [1.00–1.00] | 1.00 | human 0.94–0.99 |
| `mj-sweep-0.60` | 197.0 | 1.000 [1.00–1.00] | 1.00 | 87.8 | 1.000 [1.00–1.00] | 1.00 | human 0.94–0.99 |
| `mj-floor` | 161.0 | 1.000 [1.00–1.00] | 1.00 | 61.2 | 1.000 [1.00–1.00] | 1.00 | human 0.94–0.99 |
| `mj-floor@16.6667ms` | 156.0 | 1.000 [1.00–1.00] | 1.00 | 58.7 | 1.000 [1.00–1.00] | 1.00 | human 0.94–0.99 |
| `mj-sweep-0.80` | 113.0 | 1.000 [1.00–1.00] | 1.00 | 66.4 | 1.000 [1.00–1.00] | 1.00 | human 0.94–0.99 |
| `mj-ultra` | 78.0 | 1.000 [1.00–1.00] | 1.00 | 48.6 | 1.000 [1.00–1.00] | 1.00 | human 0.69–0.91 |
| `hf-1.00` | 627.0 | 0.960 [0.95–0.97] | 0.99 | 202.4 | **0.603 [0.44–0.73]** | 0.74 | human 0.99 |
| `hf-0.80` | 457.0 | **0.957 [0.92–0.99]** | 1.00 | 158.0 | **0.780 [0.68–0.90]** | 0.87 | human 0.99 |
| `hf-0.65` | 466.0 | 0.967 [0.96–0.98] | 1.00 | 129.9 | **0.923 [0.89–0.96]** | 0.95 | human 0.99 |
| `hf-0.50` | 364.0 | 0.989 [0.98–0.99] | 1.00 | 93.1 | 0.987 [0.96–1.00] | 0.98 | human 0.99 |
| `hf-0.35` | 262.0 | **0.987 [0.96–1.00]** | 1.00 | 79.6 | **0.981 [0.95–1.00]** | 0.96 | human 0.99 |

In the table, "ms per click" and "ms per char" are trace medians. A click is approach, settle and hold. A character is the down-to-down time over a 32-stroke window. Bold marks the Pareto front for each action.
- The "with sampling" column adds raw event-rate features. It shows what a rate-aware detector would see. "Best behavioural" excludes them.
- Pointer rows have 295 agent hops against 1,180 distance-matched SapiMouse hops. Key rows have 50 agent windows against 400 human windows.
- The `hf-*` speed medians come from five per-run personas each. That is why hf-0.80 and hf-0.65 overlap in ms per click.

No Double Agent shadow signal (weight 0) fired in any run. Its full signal list per arm:

| Arms | Signals that fired (log-likelihood weight × runs out of 5) |
| --- | --- |
| `today-click-fill` | `drive.insert_text_without_keys` +3.5×5, `drive.click_dead_centre` +2×5, `drive.zero_press_duration` +2×5, `human.click_approach` −1×5 |
| `today-click-type` | `bio.superhuman_typing` +2.5×5, `drive.click_dead_centre` +2×5, `drive.zero_press_duration` +2×5, `human.click_approach` −1×5 |
| `cursory` | `bio.burst_dispatched_moves` +2×5, `human.mouse_kinematics` −1.5×5, `human.typing_rhythm` −1.2×5, `human.click_approach` −1×5 |
| `mj-ultra` | `bio.burst_dispatched_moves` +2×5, `human.mouse_kinematics` −1.5×4, `human.click_approach` −1×5, `human.click_scatter` −0.6×5 |
| `glide` | `human.typing_rhythm` −1.2×5, `human.click_approach` −1×5 |
| `mj-*` other speeds | `human.click_approach` −1×5, `human.click_scatter` −0.6×5, `human.mouse_kinematics` −1.5 in 1–5 runs (fewer as speed rises), `human.typing_rhythm` −1.2×5 down to `mj-sweep-0.45`, then absent |
| `hf-*` all speeds | `human.mouse_kinematics` −1.5×5, `human.typing_rhythm` −1.2×5, `human.click_approach` −1×5, `human.click_scatter` −0.6×5 |

## Fix list: the features that separate

Medians are human first, then agent. Feature ranks come from univariate AUC and permutation importance in the boosting model.

**Pointer**

| Feature | Evidence | Fix in the generator |
| --- | --- | --- |
| Raw event rate (`raw_events_per_100ms` 5.7 vs 11–12, `raw_dt_median` 17 vs 8 ms) | Top univariate in every 8 ms arm, at 0.92–0.95. It is absent from the top features of `mj-fast@16.6667ms` | Emit on a device-like clock (16.7 ms, or a 125 Hz grid with jitter), not 8 ms |
| Speed-profile shape (`speed_cv` 1.11 vs 0.58 mj, 0.88 hf; `peak_speed` 2.8 vs 1.3 mj, 2.0 hf; `peak_time_share` 0.25 vs 0.44 mj; `start_speed_share`) | Top permutation feature for `hf-1.00`, `hf-0.65` and the mj arms | Peakier, earlier-peaking primary strokes with a slower homing tail. The fitted log-normal stroke closed most of the gap but not all of it |
| Glide end speed (`end_speed_share` 0.04 vs 0.73), `turning` 0.17 vs 0.03 | Glide pointer AUC 1.00 | Glide arrives at speed on a ruler-straight path. Decelerate into the target |
| Path shape (`straightness` 0.90 vs 0.99 mj, `max_deviation` 0.11 vs 0.04 mj, `jitter` 0.76 vs 0.32 mj, 1.9 hf-0.80) | mj too straight and too smooth. hf at short durations too jittery | Larger bend. Scale tremor with movement time rather than per sample |
| `submovements`, `pauses` | Humans make 2 at the median and sometimes pause. mj makes 1 and never pauses | Correction submovement after most primaries, with an occasional dwell |
| Fitts `ms_per_bit` (about 150 human), `hold_ms` (79) | Dominant once movement time is below about 0.65× human. `mj-fast` hold 34 ms | Keep hold at human values at every speed. Below 0.65× time, speed itself is the signal |

**Keys**

| Feature | Evidence | Fix in the generator |
| --- | --- | --- |
| Hold quantiles (human p10/p50/p90 64/96/128 ms) | Top feature, AUC 1.00, for every mj arm faster than `mj-human` (holds 16–48 ms) | Keep holds human |
| Down-down quantiles (96/160/384 ms) | Top feature for `hf-0.65` and faster | This is what speed costs. No shape fix removes it |
| Rollover (`rollover_share` 0.13; mj 0.03, hf-0.50 0.53) and `ud_p50` | Shrinking down-down while holds stay human overlaps keys more than humans do | Shrink holds with intervals, as fast typists do, or cap overlap |
| Interval spread (`log_dd_sd` 0.56 vs 0.42, `dd_cv` 0.68 vs 0.44, `log_dd_skew` 0.56 vs 0.16) | mj and glide too regular. hf skew still too low | Heavier right tail on down-down |
| `same_finger_ratio` 0.86 vs 1.41 mj, `alternate_ratio` | mj's same-finger penalty is far too strong. It is a top permutation feature for hf-0.80 | Near-neutral digraph scaling |
| `pause_share` 0.065 vs 0–0.03 | Top permutation feature for `hf-1.00` | More within-phrase pauses over 500 ms |
| Raw key timing distinctness (`raw_hold_distinct` 0.75 vs 0.87) | Lifts `hf-1.00` from 0.60 to 0.74 with sampling features | Camoufox reports integer-ms key times with no keyboard scan grid. A grid hides it from the behavioural models, but a rate-aware detector sees it |

## What input generation alone can't fix

These held in every arm, including the human-fitted one. Each is a property of the browser or driver, not of the motor plan.

- **Coalescing.** `getCoalescedEvents()` always returned one event, and `getPredictedEvents()` returned none. Each Juggler-dispatched move is its own event. On Firefox, a real mouse at 60 Hz rAF coalesces whenever the device rate exceeds the frame rate. The fix belongs in Juggler dispatch (batching moves per frame), not in the motor model.
- **Frame timing.**
  - rAF ran at a median of about 100 ms in this shell, the throttling seen in [#85](https://github.com/grisetio/live-web/issues/85).
  - Move-after-frame quartiles of 23, 51 and 85 ms are spread across that 100 ms frame. They describe the throttled host, not the generator.
  - A rAF-relative detector would see a 10 Hz page before it saw any motor feature.
- **Constant screen offset.** `screenX − clientX, screenY − clientY` was (4, 89) on every event of every run. This is the identity-versus-event mismatch tracked in [#240](https://github.com/grisetio/live-web/issues/240).
- **Pointer properties.** Pressure 0.5 on every press and `mozInputSource` 1 on every event, with no tilt or width variation. These match a mouse, but the driver has no way to present a trackpad: no `mozInputSource` 5, and wheel deltas are always mode 0 pixels.
- **One raw update per move.** `pointerrawupdate` fired exactly once per `pointermove`, so the raw-versus-coalesced ratio is fixed at 1.
- **Integer timestamps.** Pointer and key event times are whole milliseconds, with no device scan grid.
  - The generator can choose its emission clock, which removes the event-rate signal (see `mj-fast@16.6667ms`).
  - But scheduling lateness (p95 2–32 ms here, worst under parallel load) and the missing hardware grid remain visible to rate-aware features.

## Limits

- The human pointer set is one browser task on one site's layout (SapiMouse). The key sets differ in task from the fixture's copy typing. Population effects are as large as 0.7–0.9 AUC, which E3's own-device reference is meant to remove.
- Agent runs ran in a throttled agent shell, headless. Lateness of scheduled events is recorded per run (`pacing_late_ms_p95`). One mj-human run reached a 32 ms p95 under parallel load.
- **The human-fitted model is calibrated in-sample.** Its parameters were tuned offline against the same SapiMouse and Aalto marginals it is scored against. Its AUCs are therefore optimistic. A held-out human set (E3) is the honest test.
- **Key results rest on 50 agent windows per arm** (5 runs × 10 phrases), hence the wide intervals. `hf-1.00`'s 0.60 is consistent with both 0.5 and 0.7.
- The fixture records page-visible events only. Server-side timing and network signals are out of scope.
- `camoufox`'s fingerprint generator downloaded its model from GitHub on first use in each environment. Install-time package fetches came mostly from the uv cache.

## Next

- Run E3 in Zen (kit in this PR), then rerun `discriminate --reference` with the user's own record to set a population-free bound.
- Treat Double Agent's verdict as a floor, not a target. Every minimum-jerk and human-fitted arm passed it, while the offline discriminator separated all of them except `hf-1.00` and `hf-0.80` typing at AUC ≥ 0.92.
- Port the trajectory-shape fixes into the production glide only after E3 gives an own-device bound. Until then, more fitting against public sets risks fitting their populations.
