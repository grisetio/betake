# Ideas: input generation

Date: 2026-10-30. Ideas round for the October 2026 vision. This report holds evidence and recommendations, not requirements.

The question is how live-web should generate clicks, drags, scrolls and typing so that event heuristics (L2) and behavioural ML (L3) see a person, at the highest speed that stays clean. Options are chosen by chance of success: how well they cover each detection level today, and how durable that coverage is. Runtime cost and detection risk count. Simplicity only breaks ties.

## Recommendation in brief

- **L1 (environment):** input generation cannot reach L1, but two L1-adjacent input tells remain. Event screen offsets (#240) need a launch or identity fix. Uncoalesced pointer moves, measured below, need the planned engine change.
- **L2 (event heuristics):** use one parametric human model for every pointer and key action:
  - Fitts's-law timing
  - minimum-jerk submovements with a fixed-rate sample clock
  - occasional overshoot and correction
  - Gaussian off-centre aim scaled to the target
  - log-normal holds and settles
  - log-normal key timing with variation per digraph
  - a cursor that persists continuously across actions

  On loopback this already removes every Double Agent signal, at about 200 ms per click. Today's glide, by contrast, keeps the shadow signal `no_deceleration` and sits at 0.997 straightness, just under the `linear_mouse_paths` line.
- **L3 (behavioural ML):**
  - Fit the parametric model's distributions to the user's own input, recorded locally during handoffs, which needs explicit opt-in and a decision change.
  - Before that data exists, fit them to public data: SapiMouse (Apache-2.0) and the Aalto 136M keystrokes.
  - Gate every release on a "be your own detector" discriminator in CI.
  - Keep each action's timing inside the human population's fast tail, not at the floor of an open detector.
- **Learned generators (diffusion, GAN, transformer)** are a later tier, used only if the CI discriminator shows that the parametric model is separable. Published results say one fixed generator becomes learnable once a defender sees enough of it. A model of the user's own input defends better than a model of the crowd.
- **Speed:** on the open detectors, the clean floor is about 0.1–0.2 s per click and 45 ms per typed character. A fast real person needs about 0.25–0.5 s per click and about 100–120 ms per character. Ship the person's fast tail by default, and loosen it only on evidence from the discriminator and the per-site journal.

## What live-web does today

Read at `dfa0dd9`:

- **`click_at` and `drag_at`** (`src/live_web/camoufox_driver.py`, `_glide_to` and `_drag_between`) use `challenge_input.glide`:
  - a quadratic Bézier with one random bend
  - 14–22 points whatever the distance
  - uniform 8–24 ms step delays
  - a settle, then a 40–120 ms hold

  The first action in a tab jumps the pointer to a random point 120–320 px away (`approach_start`) and glides from there. Later actions start from the tab's last pointer position.
- **Ref clicks, `check` and `uncheck`** use Playwright's `element.click()`, `check()` and `uncheck()`. The pointer jumps to the centre and is held for 0–6 ms (#237).
- **`fill` and `type`** use `element.fill()` and `element.type()`: one `insertText` with no keys, or keys about 1 ms apart (#238). The #238 thread records an accepted design and a measured pace: holds with a median of 85 ms, gaps with a median of 70 ms, so `type` adds about 0.18 s per character and `fill` about 1.6 s per call.
- **`scroll`** jumps the pointer to a scroll point, then sends wheel bursts. The steps are about 100 px with ±jitter, 16–45 ms apart, with flick pauses.

## Loopback measurements, 2026-10-30

### Method

- A loopback page on `127.0.0.1` held six buttons and two text fields, with Double Agent `a523214` (MIT) bundled in, as in `offline-detectors-2026-10.md`.
- A probe of my own recorded trusted pointer and key events, with `getCoalescedEvents()` counts.
- A harness drove pinned Camoufox `156.0.1-beta.36` headless, with a temp profile, live-web's identity generator, add-ons off and isolated-world evaluation.
- Each run: 10 actions (8 clicks and 2 fields of 16 and 22 characters), with 0.3–0.6 s think time, or about 20 ms in the `nothink` arms.

Arms:

| Arm | Pointer | Press | Keys |
| --- | --- | --- | --- |
| `today` | `element.click()` | Playwright | `fill`, then `type` with no delay |
| `glide237` | live-web's `glide` and `aim_inside`, unchanged | settle 80–200 ms, hold 40–120 ms | #238 pace |
| `mj-human` | Fitts timing (a = 80 ms, b = 120 ms/bit), minimum-jerk submovements, 8 ms clock, tremor noise, a bend of 6 % of distance, 30 % overshoot with a correction submovement, Gaussian aim with σ = ⅙ of the box | log-normal hold, median 95 ms | holds with a median of 85 ms, gaps with a median of 70 ms |
| `mj-fast` | the same, with movement time ×0.5 | median 30 ms | about 60 ms per key |
| `mj-floor` | ×0.25, 6 ms clock | median 14 ms | about 37 ms per key |
| `mj-ultra` | ×0.1, 2 ms clock | median 10 ms | about 35 ms per key |

Botscent was not re-run: `botscent/botscent` no longer resolves on GitHub, and Botscent raised no input signal in the earlier report.

### Results

| Arm | Runs | Double Agent | Every non-zero behaviour signal (one run with full signal export) | Click, median per action | Per typed character | Move Δt (median) | Hold (mean) |
| --- | --- | --- | --- | --- | --- | --- | --- |
| `today` | 2 | agent 0.962 ×2 | `click_dead_centre`, `zero_press_duration`, `insert_text_without_keys`, `instant_field_fill`, `superhuman_typing` | 72–107 ms | about 15 ms | n/a | 3 ms |
| `glide237` | 4 | human 0.90–0.97 | `bio.no_deceleration` (shadow); straightness 0.997, end/peak speed 0.80 | 566–669 ms | 176–182 ms | 21 ms | 77–93 ms |
| `mj-human` | 4 | human 0.98–0.995 | none; straightness 0.93, end/peak speed 0.12 | 814–909 ms | 165–177 ms | 9 ms | 96–104 ms |
| `mj-fast` | 4 | human 0.98–0.995 | none | 337–435 ms | 70–79 ms | 9 ms | 34–46 ms |
| `mj-floor`, `nothink-floor` | 5 | human 0.98–0.995 | none | 195–214 ms | 41–49 ms | 7 ms | 18–24 ms |
| `mj-ultra`, `nothink-ultra` | 5 | human 0.91–0.96 | `bio.burst_dispatched_moves` (+2), outweighed by human signals | 85–94 ms | 39–49 ms | 2 ms | 14–16 ms |

Other measurements:

- **Juggler round-trip:** `page.mouse.move` took a median of 0.4–0.8 ms, and one key event 0.3–0.4 ms. Dispatch is not the bottleneck at any realistic sample rate.
- **No coalescing (new finding):** every trusted `pointermove` had `getCoalescedEvents().length == 1`. This held when moves were awaited back to back with no delay, and when 4 or 8 moves were pipelined into the same millisecond: 44 of 320 events in the 8-move test carried identical timestamps. Juggler-dispatched moves are never merged into one frame's event. A real mouse polled faster than the display refreshes produces coalesced samples, and Double Agent already counts more than 20 % of moves with coalesced samples as human evidence (`human.coalesced_samples`). Input timing cannot produce coalescing on this engine path.
- **Hidden signals:** Double Agent's `reasons` lists only signals that agree with the winning class. Bot signals stay hidden behind a human verdict unless the full `payload().signals` is read. Any regression gate on this detector must read the full signal list, not the verdict.
- **Throttling:** this shell was timer-throttled (#85). A rAF probe ran at 10 Hz. Pointer and key timestamps matched the intended timing within about 1 ms, so the input results stand. Page-side timers are slowed, though, so absolute think-time effects are not authoritative.

### Reading

- **Double Agent's L2 rules are thresholds a script clears easily:**
  - a hold mean of at least 8 ms with an SD of at least 1
  - more than one move in the second before a press
  - an absolute offset from centre of at least 0.02 × width
  - a key flight mean of at least 30 ms with a CV of at least 0.15
  - a move median Δt of at least 3 ms

  The `mj-floor` arm clears all of them at about 200 ms per click and 45 ms per character. Those speeds are faster than most people can point or type. Optimising against this detector alone would ship input that is impossible for a person, which is the overfitting risk in concrete form.
- **The current glide passes today, but on the margin.** Its paths are nearly straight lines (0.997, against Double Agent's 0.995 line for `linear_mouse_paths`, which also needs jitter under 0.5 px). It arrives at 80 % of its peak speed and has a fixed point count. These are the "same number of steps, machine-grade regularity" tells Arkose reported for Muse in #232. A minimum-jerk model with a fixed sample clock fixes all three at no extra runtime cost.

## Ideas

Each idea lists the levels it covers, its mechanism, runtime cost, risks, data needs and the cheapest decisive validation. Costs are wall time added per action on top of today's CLI and report overhead, which is about 0.3–1 s per command.

### 1. One parametric human motor model for every input

**Levels:**
- L2, fully and durably: it removes every rule-based signal in both open detectors, and the rules are about physics, so they change slowly.
- L3, partly: population models see plausible marginals, but the joint structure across a session is untested.

**Mechanism:**
- **Timing.** Movement time from Fitts's law, MT = a + b·log₂(D/W + 1), with per-session a and b drawn from a population range and per-movement log-normal noise. The point count follows from a fixed sample clock (about 8 ms, close to a 125 Hz mouse), so it grows with distance, as human paths do.
- **Trajectory.** Minimum-jerk submovements, or sigma-lognormal strokes after Plamondon, with:
  - a bend proportional to distance
  - first-order tremor noise
  - a primary submovement that over- or undershoots by 3–8 % in about a third of long moves, followed by a 60–150 ms correction submovement

  Sigma-lognormal gives asymmetric bell-shaped velocity and a parameter space that published mouse and handwriting extractors fit (iDeLog, arXiv 2401.15473). That makes it the better choice once real data is available to fit. Minimum-jerk is the simpler start and already cleared every signal.
- **Aim.** A 2-D Gaussian around the centre with σ about ⅙ of each box side, clipped inside the target. It never clamps to a margin box: today's `aim_inside` draws uniformly in the middle 50 %, which gives a flat, bounded scatter no person produces.
- **Press.** A settle after arrival (log-normal, 20–250 ms), then a log-normal hold (median about 90 ms, σ about 0.3). Drags hold longer before moving. Today's 0.55–0.75 s is plausible.
- **Cursor continuity.** The pointer starts where the last action left it, in every tab, and is never teleported. The first entry into a fresh tab comes in from the viewport edge nearest the previous pointer position. Today's `approach_start` jump is one discontinuity per tab. Scroll's `page.mouse.move(point)` is another: it should glide to the scroll point.
- **Keys:**
  - holds log-normal (median about 85 ms)
  - flights log-normal, scaled per digraph class: same hand vs alternating hands, same finger, row distance
  - a lead before Shift
  - longer pauses at word boundaries and after punctuation
  - occasional pauses of 300–900 ms between words
- **`fill`:** keep the accepted paste-like design. At the `mj-fast` pace, one click plus one chord should cost about 0.3–0.5 s, against the 1.6 s measured in #238. Where the rest of that time goes was not profiled in this round.

**Runtime cost:**
- The generator itself: microseconds.
- A click at a human median: about 0.8 s. At a fast person's pace (the p10 of movement time): about 0.3–0.45 s. Today's glide: 0.55–0.67 s.
- A typed character: 70–180 ms, depending on the chosen typist percentile.
- No extra CPU or memory beyond one `mouse.move` call per 8 ms of movement (0.5–0.8 ms each).

**Risks:**
- Any fixed parametric family is one "structurally distinct generator". QUACK (arXiv 2604.15845, 2026) found that lightweight timing-only classifiers separate human from synthetic keystrokes across generators, and that sophistication does not improve evasion monotonically.
- BeCAPTCHA-Mouse (arXiv 2005.00890) detected its own function-based and GAN trajectories at 93 % accuracy from one trajectory, when trained on them.
- Durability therefore depends on the defender not having a labelled sample of live-web's generator. A small user base helps. Being open source hurts, because a defender can generate unlimited labelled samples.

**Data needs:** population ranges for Fitts parameters, holds and flights. These are in the literature and public datasets (table below).

**Cheapest decisive validation:**
- Already done on loopback against Double Agent (`mj-human`, `mj-fast`, `mj-floor`).
- The next decisive step is idea 4: a discriminator trained on SapiMouse plus Aalto human data against the generator's output. If the discriminator's AUC stays near 0.5 with the generator's parameters hidden from it, the model holds at L3. If not, its top features name the fix.

### 2. Input-path integrity: what timing cannot fix

**Levels:** L1 and L2 tells that sit below generation. These are the most durable to fix, because a mismatch in the event stream is binary evidence, not a statistic.

**Mechanism:**
- **Coalesced samples.** Juggler dispatches every move as its own widget event, so `getCoalescedEvents()` is always 1, as measured above. A real Mac mouse or trackpad reporting faster than 60 Hz gives samples greater than 1 on a share of events.
  - On this engine there is no fix without patching Camoufox, which `docs/decisions.md` forbids.
  - On the planned Chromium switch, check whether CDP `Input.dispatchMouseEvent` events are coalesced by the renderer when sent faster than a frame. This is unverified.
  - Record it as a requirement for the engine decision, not for this layer.
- **Screen coordinates (#240).** Event `screenX − clientX` contradicts `window.screenX`. This is a launch or identity fix, already filed.
- **Pointer type and device constants:**
  - `pressure`: 0.5 on press, 0 on move without a button
  - `width` and `height`: 1
  - `mozInputSource`: mouse
  - wheel `deltaMode` and the delta quantum

  These must match the device the identity claims. A Mac identity should look like a trackpad or a Magic Mouse: many small fractional pixel deltas with momentum decay, not 100 px integer notches. The user's own recording (idea 3) gives the exact constants.

**Runtime cost:** none.

**Risks:** without the engine change, coalescing is a permanent tell for any detector that reads it. One open detector does today, and only as human evidence.

**Data needs:** one recording of each real input device class on a Mac in Firefox: coalesced counts, wheel deltas and timestamps. The opt-in recorder can capture this. So can a one-off fixture the user drives by hand for a minute.

**Cheapest decisive validation:** the user drives the loopback fixture in their own Firefox for 60 s while the probe records it. Compare coalesced counts, wheel deltas and pressure with live-web's. This takes one person-minute.

### 3. Model the user's own input (opt-in, local only)

**Levels:** L3, the most durable option available. The agent's traces come from the same distribution as the account's real owner, so a per-account behavioural model sees its usual person. A population model also sees a real person rather than a generator.

**Mechanism:**
- **Capture point.** The handoff viewer already forwards the user's real pointer and keys to a headless tab through the broker. It is the natural place for opt-in capture, with no new process watching the user's desktop.
- **What is kept.** Derived features only, in memory, folded into fixed distributions:
  - Fitts a and b
  - submovement count
  - overshoot rate
  - curvature
  - tremor amplitude
  - hold and settle histograms
  - wheel quantum and momentum constants
  - typing flights and holds per digraph class (hand, finger, row), never per key pair

  The profile is a few KB of histograms, written owner-only to live-web's state, like the journal.
- **What is never kept:**
  - key identities
  - typed text
  - raw coordinates
  - URLs and page content
  - anything from password, one-time-code or credit-card fields (all their key events are dropped before feature extraction)
  - anything from a field whose `autocomplete` names a credential
- **Minimum counts.** Each histogram bin needs a minimum count before use (for example 50 events), so that a short session cannot be inverted back into what was typed.
- **Choice and erasure.** The user can see and delete the profile. Without one, live-web uses the public-data fit.

**Runtime cost:** none at action time; parameters are read from memory. Capture adds about 1 µs per event during handoff.

**Risks:**
- This changes an accepted decision. `docs/decisions.md` says the journal never records handoff input. Even derived timing is input, so this needs the user's explicit agreement and a decision record.
- Handoff traffic arrives through the viewer page in the user's default browser, so device constants (coalescing, wheel) come from that browser's event model. Timing and kinematics transfer; device constants need idea 2's one-off Firefox capture.
- Handoffs are rare, so it may take weeks to gather enough events. Until then, the public-data fit fills the gap.

**Data needs:** about 200 pointing movements and about 2,000 keystrokes to fit stable marginals, based on the sample sizes in mouse-dynamics and keystroke-authentication work (arXiv 2208.09061, TypeNet arXiv 2004.03627). This is an estimate, to be confirmed by watching the fitted parameters stabilise.

**Cheapest decisive validation:** two minutes of the user driving the loopback fixture under the probe. Fit the model, then train the idea 4 discriminator to separate the user's traces from (a) the population-fit generator and (b) the user-fit generator. User-fit should be closer to chance. If it isn't, personalisation is not worth the decision change.

### 4. Be your own detector, as a CI regression metric

**Levels:** measures L2 and L3. It covers nothing by itself, but it decides every other choice and catches regressions.

**Mechanism:**
- One harness records trusted events on the loopback fixture through the real CLI.
- Three scorers read it:
  1. Double Agent's full signal list, not only its verdict.
  2. A rules file with every published tell: the step-count/distance correlation and straightness from #232, centre clicks, holds, `insertText` without keys, and Fitts conformance (the r² of MT against ID, and b within the human range).
  3. A gradient-boosted or small 1-D CNN discriminator, trained on human traces (public data now, the user's own later) against live-web's traces, on features that do not need key identity.
- **Outputs:**
  - per-action AUC and the top features, which become the fix list
  - pass or fail thresholds: no rule fires, and discriminator AUC ≤ 0.65 on held-out traces
- **Schedule:**
  - The deterministic pinned-Camoufox suite runs the rules and Double Agent on every input change.
  - The discriminator runs nightly or on demand, because training is minutes on CPU.

**Runtime cost:** none in production. CI cost is about 1–3 minutes.

**Risks:**
- **Overfitting to our own discriminator.** If the generator is tuned until the in-house model fails, a defender's model trained with more data may still succeed. Mitigations:
  - retrain the discriminator on each new generator version (adversarial retraining)
  - report AUC against an untouched held-out human set
  - always keep the population-plausibility bounds of idea 6
- Public datasets were recorded on other hardware and browsers, so domain shift may make the discriminator find "different device" rather than "machine". Normalise or drop device-specific features (sample rate, quantum) when training on public data.

**Data needs:**
- public human traces (table below)
- live-web traces, generated for free on loopback

**Cheapest decisive validation:** train once on SapiMouse movements against 300 `glide237` hops and 300 `mj-human` hops. If `glide237` is separable at an AUC near 1 on point-count and velocity-profile features, and `mj-human` scores much lower, the metric discriminates and the parametric fix is confirmed. This is a one-day experiment that needs no external target.

### 5. Adversarial optimisation for the speed and detectability front

**Levels:** L2 and L3, measured against the ensemble.

**Mechanism:**
- Parameterise the motor model by a speed vector: Fitts a and b, settle, hold, flight, think pause. Each element is a percentile of the human population, not a raw value.
- Minimise expected time per action subject to:
  - (a) no rule-based signal in the open-detector ensemble
  - (b) own-discriminator AUC ≤ threshold
  - (c) every timing at or above the population's p5 for its index of difficulty

  Constraint (c) is what stops the optimiser from finding `mj-ultra`.
- Sweep the speed vector and keep the Pareto front of time against detectability. The front from this round on Double Agent alone:

  | Point | s per click | ms per typed character | Double Agent | Plausible for a person |
  | --- | --- | --- | --- | --- |
  | `today` | 0.07–0.11 | about 15 | agent | no |
  | `mj-ultra` | 0.09 | about 45 | human, with a hidden bot signal | no |
  | `mj-floor` | 0.20 | about 45 | human, no signal | no: movement time is below Fitts predictions for ID ≈ 3–4 |
  | `mj-fast` | 0.34–0.44 | 70–80 | human | yes, a fast person |
  | `mj-human` | 0.81–0.91 | 165–180 | human | yes, a median person |

**Runtime cost:** none at run time; this is an offline search.

**Risks:** without (c), this optimises against one detector's thresholds. Double Agent shows how easy that is: its whole L2 rule set clears at speeds no person produces. Treat open detectors as necessary, never sufficient.

**Data needs:** the population percentiles from public data or the user's profile.

**Cheapest decisive validation:** the sweep above, extended with the discriminator from idea 4. Report the front on loopback, then validate the chosen point on per-site journal outcomes (decisions: "measured per site").

### 6. The machine-speed budget per level

The vision: machine speed by default, slower only where a measured signal shows that speed costs reach. Applied per level:

| Level | Evidence | Minimum clean time per click | Per typed character | Per `fill` |
| --- | --- | --- | --- | --- |
| L1 | none of the timings matter | 0 | 0 | 0 |
| L2, open detectors measured | this round | about 0.1–0.2 s (needs move steps ≥ 3 ms, hold ≥ 10 ms with variance, at least 2 approach moves in the last second, off-centre) | about 40–50 ms (flight mean ≥ 30 ms, CV ≥ 0.15) | one click and a chord, about 0.2 s |
| L3, behavioural ML (estimate) | Fitts and typing populations; no measured classifier yet | about 0.25–0.5 s for typical web targets: a fast person's movement time for ID 2–4, plus about 50 ms settle and about 80 ms hold | about 100–120 ms (the fast tail of the Aalto population, whose mean is about 52 wpm, ≈ 230 ms per character) | as for L2, plus the click |
| L4 and L5 | not reachable by input timing | n/a | n/a | n/a |

Recommendation:
- Ship the L3 estimate as the default.
- Keep the L2 floor as a measured fallback and baseline, never as the default, because no evidence today shows that commercial L3 ignores Fitts conformance.
- **Biggest saving:** cut the number of slow actions, not the speed of each one. `fill` is accepted as paste-like and costs one click. Agents should use `fill` and reserve `type` for fields that need per-key input (autocomplete, search-as-you-type).
- **Second biggest saving:** remove dead time. Today's settle (80–200 ms) and the 1.6 s measured for `fill` include slack that a fast person does not have.

### 7. Generative models trained on human data

**Levels:**
- L3: potentially stronger than parametric, by capturing joint structure such as the coupling between curvature and speed and correction patterns.
- L2: no gain over idea 1.

**Mechanism:** a conditional sequence model on (start, target, target size, urgency) that outputs (Δx, Δy, Δt) sequences. Candidates:
- **Diffusion:** DMTG (arXiv 2410.18233) reports 4.75–9.73 % lower bot-detection accuracy than other generators, plus "slow initiation and directional force differences".
- **GAN:** BeCAPTCHA-Mouse found its own GAN output detectable at about 93 % by a model trained on it.
- **A small transformer or GRU,** sampled autoregressively.

For keys, a conditional model over (digraph class, position in word) gives flight and hold. BeCAPTCHA-Type (arXiv 2207.13394) trained on Aalto and found synthetic keys detectable with large labelled data, but hard to detect few-shot.

**Runtime cost:**
- **Bank variant, recommended if this tier ships:** about 0 ms. Precompute about 10,000 trajectories offline, then pick one by (D, W) and warp it by rotation and scale.
- **Live sampling:** a GRU or transformer of 1–5 MB on CPU, about 1–5 ms per trajectory; diffusion with 20–50 denoising steps, about 20–100 ms per trajectory. Both are estimates, not measured.
- **Memory:** a few MB.

**Risks:**
- Detectors learn one fixed generator, so the published results all point the same way.
- A model trained on public data inherits that data's hardware and population, which may not match a Mac trackpad user.
- Licences constrain training data (table).
- It adds an ML dependency to the broker, unless the bank variant is used.

**Data needs:** thousands of labelled movements (SapiMouse, Balabit, BeCAPTCHA-Mouse) and Aalto for keys.

**Cheapest decisive validation:** idea 4's discriminator scores the parametric model and a bank of 2,000 trajectories from a quickly trained model at equal speed. Build this tier only if the parametric AUC is clearly above the learned AUC.

### 8. Context-aware behaviour

Each behaviour below needs a measured signal before it ships. Most add time.

| Behaviour | Detection evidence today | Verdict |
| --- | --- | --- |
| Idle micro-movement between actions | Double Agent's `rhythm.think_then_act`: more than 80 % of gaps over 2 s with zero motion, then a precise action, raised it against the raw-Playwright arm with harness sleeps. Agents have multi-second think gaps by nature. | **Ship.** It costs no time, because it runs while the agent thinks: a few low-amplitude drifts in a gap. It needs the broker to emit moves between commands, which is a new background activity per tab. It applies only to the visible session tab, and only while a command is pending or within about 10 s of the last one. |
| Reading time before acting | No open detector checks it. Cloudflare's Precursor post speaks of the session "rhythm". | Do not ship blind. Measure through the journal per site. |
| Hesitation before consequential clicks | No detector evidence | Do not ship. It is imitation for its own sake. |
| Scroll before reading below the fold | Double Agent's `drive.programmatic_scroll` flags scrolls with no input, which live-web already avoids | Already covered |
| Typing corrections (backspaces) | Human evidence only (`human.corrections`); no tell for their absence | Do not ship: it corrupts input and costs time |

### 9. Scrolling

**Levels:** L2 today, where live-web is already clean. L3 for wheel kinematics.

**Mechanism:**
- **Approach.** Glide to the scroll point instead of jumping.
- **Wheel stream.** Emit the device the identity claims. For a Mac trackpad, that is a stream of small, fractional deltas at about 60–120 Hz:
  - momentum decays exponentially after release
  - flick lengths follow a log-normal
  - the next flick starts only after the reader would have finished the visible text, which is idea 8's reading time and stays unshipped until measured

  The user's one-minute capture gives the constants.

**Runtime cost:** a 1,000 px scroll takes about 0.4–0.8 s at a fast person's flick rate, about the same as today's bursts.

**Risks:** today's 100 px integer steps are not trackpad-like, but no detector reads it yet.

**Cheapest decisive validation:** the idea 2 capture.

## Public datasets and licences

The licence is from the GitHub API on 2026-10-30 unless marked otherwise.

| Dataset | Content | Licence | Use here |
| --- | --- | --- | --- |
| SapiMouse (`margitantal68/sapimouse`) | Mouse movements from 120 users in a browser task | Apache-2.0 (repository licence) | Best first choice for discriminator training and Fitts and kinematic fits |
| Balabit Mouse Dynamics Challenge (`balabit/Mouse-Dynamics-Challenge`) | Remote-desktop mouse sessions from 10 users | No licence file: all rights reserved by default | Research reading only, unless permission is obtained |
| BeCAPTCHA-Mouse benchmark (`BiDAlab/BeCAPTCHA-Mouse`) | 15,000 trajectories, 58 users plus synthetic bots | No licence file; the repository holds only a README, so data is presumably on request | Valuable, because it has human and synthetic labels. Ask the authors |
| Chao Shen, DFL and other mouse sets (`margitantal68/mouse_dynamics_balabit_chaoshen_dfl`) | Preprocessed mouse sets | No licence file | Reading only |
| Aalto 136M keystrokes (Dhakal et al., CHI 2018; used by TypeNet and BeCAPTCHA-Type) | 136M keystrokes from 168,000 users, free text | Terms on the Aalto site, **not verified** in this round | Key timing population, digraph flights |
| CMU Keystroke Dynamics benchmark (Killourhy and Maxion, 2009) | 51 users typing a fixed password | Free for research with citation, **not verified** | Holds and flights only; fixed text |
| `ntwaijry/BKSD` | Bilingual keystroke dataset | MIT | Small, free-text |
| The user's own recording (idea 3) | Derived timing only | The user's own data, local only | The L3 target distribution |

Generators to read rather than copy:

| Project | Licence | What it does |
| --- | --- | --- |
| `Xetera/ghost-cursor` | MIT | Bézier paths, Fitts timing, overshoot |
| `riflosnake/HumanCursor` | MIT | Bézier paths with noise |
| `JoonasVali/NaturalMouseMotion` | NOASSERTION | Deviation and noise providers |
| WindMouse (in `BenLand100/SMART`) | GPL-3.0 | Physics-style wind and gravity |

Most of these are Bézier generators, which is the family #232 found detectable. Any code copied must go into `UPSTREAM.md`.

## Recommended stack per level

| Level | Ships | Fallback and baseline | Gate |
| --- | --- | --- | --- |
| L1 | #240 screen-coordinate fix; device constants matching the identity (pointer and wheel); coalescing listed as an engine-switch requirement | none | the deterministic pinned-Camoufox probe |
| L2 | Parametric motor model (idea 1) for every pointer and key action, cursor continuity, glide to scroll points, paste-like `fill` as accepted in #238 | today's glide as a measurement baseline | no Double Agent signal in the full signal list; a rules file of published tells; on every input change |
| L3 | The same model with distributions fitted to public human data, then to the user's own handoff-derived profile (opt-in, decision change); idle micro-movement during agent think time; timing at a fast person's p10, not the detector floor | public-data fit; learned trajectory bank (idea 7) only if the discriminator shows the parametric model is separable | own discriminator AUC ≤ 0.65 against held-out human traces; Fitts conformance; per-site journal outcomes |
| L4 | Not input: site pacing and cooldowns (`docs/decisions.md`) | none | journal |
| L5 | Not input: handoff | none | none |

## Limits

- One open detector was run, with 1–4 runs per arm on one fixture, in a timer-throttled shell (#85).
- No human drove the fixture. Population claims rest on literature, not on a measurement in this round.
- No discriminator was trained. The L3 budget is an estimate.
- The `nothink` arms differ from the others only in think time.
- The harness drove Playwright directly with live-web's own `challenge_input` functions, not through the broker or CLI.
- Runtime costs for learned models are estimates.
- Dataset licences other than those read through the GitHub API are not verified.

## Sources

- `docs/research/offline-detectors-2026-10.md` (PR #241), issues #237, #238 and #240, PR #232 (Arkose agent tests, Cloudflare Precursor), PR #227.
- Double Agent `a523214`: `src/behavior/features.ts`, `kinematics.ts`, `collector.ts`, `signatures.ts` (shadow list), `fusion.ts` (reasons filter).
- arXiv:
  - 2005.00890 (BeCAPTCHA-Mouse)
  - 2207.13394 (BeCAPTCHA-Type)
  - 2410.18233 (DMTG)
  - 2604.15845 (QUACK, HID keystroke-injection detection)
  - 2004.03627 (TypeNet, the Aalto dataset)
  - 2208.09061 (mouse dynamics survey)
  - 2401.15473 (iDeLog, sigma-lognormal extraction)
