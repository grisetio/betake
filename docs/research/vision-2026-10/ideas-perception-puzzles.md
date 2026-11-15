# Ideas: perception and puzzles

Date: 2026-10-30. Evidence and recommendations, not requirements.

Part of the October 2026 vision ideas round. Theme: how agents see pages (visual, canvas, media and dynamic content) and how they solve challenges themselves. It builds on the [automation ceiling](../automation-ceiling-2026-10.md), [tab handoff spike](../tab-handoff-spike-2026-10.md), and the open PRs [#219](https://github.com/grisetio/live-web/pull/219) (perception), [#227](https://github.com/grisetio/live-web/pull/227) (puzzles), [#232](https://github.com/grisetio/live-web/pull/232) (detection) and [#234](https://github.com/grisetio/live-web/pull/234) (models). Their evidence is used here; their policy conclusions are not.

## Question

Which implementation gives live-web the best chance to perceive any page a person can see, and to clear any puzzle a person can clear, locally and unnoticed? Chance of success counts first: coverage of each challenge level today, and durability over the next 12–24 months. Runtime cost and detection risk count next. Simplicity only breaks ties. Tiers stack: the strongest ships, and simpler tiers remain as fallback and measurement baseline.

## Answer in brief

- **Perception is a capture problem before it is a model problem.** The pinned engine can capture a region in about 2 ms, eight times inside one 60 Hz frame, with no effect the page can measure. Motion, settling, zoom and frame-level verification all follow from that one primitive. A frontier model reading a well-made image beats any local model in the loop.
- **Motion captchas fall to temporal composites.** A loopback motion-defined captcha was unreadable in any single frame. A composite of 16 consecutive frames, computed in under 0.1 s of CPU, read cleanly, and even a 4B local model read it. The published 16.8 % agent ceiling (MVCAP) measures screenshot agents, not the channel.
- **Puzzles need a router of specialists, not one solver.** The frontier model is best on semantic types: grids, icon order, novel games. Local computer vision is better on geometry: slider gaps came out at 300/300 within 2 px in 3 ms, where a 4B VLM answered with coordinates outside the image. Local ASR handles audio. The best tier per type differs, and the router is deterministic registry data.
- **Acceptance, not recognition, decides the outcome.** Correct answers are rejected for their traces (HLL, SolveBind), and hCaptcha rejects every token from the pinned build, human-solved ones included (camoufox#847). The input the page sees from live-web has two tells today. The path shape is a Bézier at near-constant speed. More basically, every move is dispatched individually, at arbitrary phase to the frame clock and never coalesced. The pinned build already ships Cursory, which replays recorded human paths, but it does not remove the dispatch tell. That needs an engine change.
- **Avoidance stays the first tier.** Every vendor now decides on the session; the puzzle is the fallback. What lowers the challenge rate is the environment (#847's fix, the warm profile, pacing), not solving skill.

The recommended stack is at the [end](#recommended-stack).

## Method and conditions

- **Sources.** arXiv, GitHub, Hugging Face and Hacker News Algolia through their APIs with `curl` or `gh`, read 2026-10-30. One article page, the Proof of Human post on captcha process signals, was read with `live-web fetch --private`. No `live-web search` was run. No vendor site, demo page or #102 target was loaded, and no puzzle was attempted anywhere.
- **Local experiments.** Loopback fixtures only, on the pinned Camoufox `156.0.1-beta.36` (`/nix/store/g67jjhnqapmazldrp70my3c2z41nb0jx-…`) with Playwright 1.62.0 and camoufox 0.5.8, headless, each with a temporary profile and `layout.frame_rate` 60 as live-web sets it.
  - Browser runs ran under a temporary launchd job with `ProcessType = Interactive`, as the broker runs. A first run from the agent shell saw `requestAnimationFrame` at 8–11 Hz, the throttling the [handoff spike](../tab-handoff-spike-2026-10.md) and #85 describe, and was discarded.
  - Host: Apple M4 Pro, 24 GiB.
  - Model runs used MLX through `uv run --no-project`. Scratch files lived in `.work/` and were removed.
- **The fixtures are mine, not the vendors'.** They test mechanisms, such as whether frames can be captured and composited, or whether a gap can be located. They do not measure acceptance by any vendor.

## What the local experiments measured

| # | Experiment | Result |
| --- | --- | --- |
| L1 | Clip screenshot of a 400×140 canvas, loop for 3 s | 1,249 captures, p50 2.1 ms, p95 3.1 ms. Of 90 consecutive captures, 16 were distinct frames |
| L2 | Page-observable cost of capture | The page's rAF interval: idle 16.67 ± 0.13 ms; during the screencast 16.67 ± 0.15; during the unthrottled clip loop 16.67 ± 0.31 (p95 17.2). No dropped frames. The spike already showed no visibility, focus, resize or DOM change |
| L3 | Screencast as the frame source | 55 frames in 3 s, interval p50 54 ms (about 18 fps), 79 KB per 1280×800 JPEG. Too slow and too lossy for motion analysis |
| L4 | Motion-defined captcha: 5,200 dots, glyph dots move down and background dots up, 6-frame dot lifetime, answer `K7XP` | A single frame shows noise. Motion-energy and optical-flow composites from 16 frames show `K7XP` legibly. Energy took 10 ms and flow 76 ms. My fixture also leaks the glyph edges into a plain mean of frames, which a real MVCAP instance would not, so only the energy and flow composites count as evidence |
| L5 | Pointer trace the page receives for a 237 px drag | The table under [drag trajectories](#z9-drag-trajectories-and-input-acceptance) |
| L6 | Media body of an `<audio>` element served in 64 KiB Range chunks | Three `206` responses, all readable through Playwright `response.body()`. Reassembled by `Content-Range`, they gave exactly the file's 133,212 bytes. The tail chunks loaded only after play |
| L7 | Canvas with a 540×180 backing store at 180×60 CSS px | An element capture and a `scale="device"` clip both returned 180×60. The 14 px and 10 px backing-store text was illegible after 3× Lanczos upscaling. Juggler's screenshot renders `drawSnapshot` at the device pixel ratio, which the identity fixes at 1 |
| L8 | Local ASR on 20 synthetic digit clips (`say`, 5 voices), clean and with babble at 3 dB plus white noise at 8 dB SNR | Whisper-small (MLX): clean 20/20 at 0.16 s per clip; noisy 15/20 at 0.51 s; 1.3 GB peak. Parakeet-TDT-0.6B-v3 (MLX): clean 20/20 at 0.12 s; noisy 1/20, returning empty text; 2.4 GB peak |
| L9 | Slider gap on 300 synthetic jigsaws: macOS wallpaper crops, darkened hole with a light rim, a fainter decoy hole | Edge template matching alone: 165/300 within 3 px. Edges plus the hole's darkness: 300/300 within 2 px, median error 1 px, 2.9 ms p50 |
| L10 | Qwen3-VL-4B-Instruct 4-bit (MLX) | Read `K7XP` from both composites, at 0.27 s warm. On a single frame it invented `张三`. Asked for the slider gap's x, it answered 728 and 422 for truths 225 and 130, both outside the 320 px image. 4.4 GB peak, 0.3–0.4 s per image warm |

## Perception

### P1. A frame-accurate capture primitive

**What it covers and how durable it is.** This is the base under P2–P5 and the puzzle tiers: settledness, region zoom, temporal composites, and checking that a click landed. It does not depend on any vendor's behaviour, so it does not decay. The compositor capture path is engine-internal and stays available on the Chromium switch (CDP `Page.captureScreenshot`, screencast).

**Mechanism.** The broker captures a region of the tab at up to the frame rate (L1), removes duplicate frames by hash, and keeps a short ring of distinct frames per tab in memory. Every observation that needs time draws on that ring. A burst of 1–2 s is enough for every use below, so the loop does not run continuously.

**Runtime cost.** About 2 ms per region capture. A 1 s burst at 60 distinct frames of 400×140 is about 4 MB of raw frames. The spike measured an unthrottled full-viewport loop at about one core and a 30 fps loop at about 43 % of a core, so bursts must stay bounded and region-sized.

**Risks.** The jitter rose from 0.13 to 0.31 ms under an unthrottled loop (L2). This is far below any published timing signal, but it is not zero, so bursts should be capped near 60 Hz. Full-viewport bursts compete with the page for one core.

**Cheapest decisive validation.** L1 and L2 settle feasibility. Next, run the same probe on a GPU-heavy WebGL fixture to check the render-timing channel of [arXiv 2607.23389](https://arxiv.org/abs/2607.23389) (GPU frame jitter as a passive signal).

### P2. Event-driven observation with diffs

**What it covers and how durable it is.** Toasts that vanish, late promos, sheets still closing, and requests in flight. It closes the timing failures #219 documents (Fastfolio's 2-of-23 refs, and "could not confirm" in 7 of 9 runs before #183). It is not adversarial, so it is durable.

**Mechanism.** The broker already runs MutationObservers in its isolated world (`camoufox_driver.py`) and sees every network and navigation event. Each tab keeps a bounded change journal: refs added or removed, dialogs, URL changes, response arrivals, and the last frame-diff time from P1. A repeat observation returns the changes since the agent's last view of that tab, with the full form one flag away, as #219 idea 7 proposes. A bounded watch returns the events of the next N seconds plus a P4 contact sheet. The journal stays in broker memory, like refs.

**Runtime cost.** Observer callbacks are coalesced per animation frame. Memory is kilobytes per tab. Tokens fall on re-reads, by an amount #219's E2 can measure offline.

**Risks.** An agent whose context was cleared needs the full form back, so a diff is offered only when the broker knows the agent saw the base. On mutation-storm pages the observer costs CPU, which coalescing bounds.

**Cheapest decisive validation.** #219's E2 (offline replay of benchmark transcripts) for the token effect, plus one toast fixture that vanishes after 2 s, comparing calls to the answer.

### P3. Views that say when they cannot be trusted

**What it covers and how durable it is.** This guards the failure that compounds most: models follow stale structure over pixels, and recover at most 0.03 of the time ([2607.04334](https://arxiv.org/abs/2607.04334)). Being deterministic, it is durable.

**Mechanism.** Each image and ref list carries short status lines:
- whether the region changed during capture, by P1 frame diff;
- whether the image and the ref list came from the same frame;
- what the read skipped: cross-origin frames, closed shadow roots, canvases, virtualized ranges, and frames rendered smaller than their content (the 133 px band in the ceiling study);
- whether a zoom is upscaled beyond its source pixels, and by how much (L7).

**Runtime cost.** One or two settle captures at 2 ms each, plus a bounded wait. A few dozen tokens per status line.

**Risks.** Status lines on every call cost tokens, so they appear only when not clean.

**Cheapest decisive validation.** #219's E1 and E3 fixtures.

### P4. Temporal and video perception

**What it covers and how durable it is.** Carousels, animated charts, video frames, "did the spinner finish", and every motion-defined challenge. MVCAP reports humans at 99.6 % against the best agent at 16.8 % ([2609.27461](https://arxiv.org/abs/2609.27461)). L4 shows that the gap closes once the channel carries time.

Durability is good. Anything a person perceives from motion is in the frames, so a vendor cannot hide it from frame analysis without hiding it from people. Of MVCAP's levels, coherent and structural motion fall to energy and flow maps. Biological motion (point-light walkers) needs trails: one image with time coded as colour, read by the frontier model. That last step is unvalidated.

**Mechanism.** The broker takes a P1 burst of the region, then produces one of:
- a keyframe contact sheet, for content that changes in discrete steps;
- a motion map, for motion-defined content: motion energy over candidate shifts plus Farneback flow, coloured by direction (L4);
- a trail image, for trajectories.

The agent receives one image, as with `look`. Neither Claude nor GPT ingests video, so a composite is the only transport.

**Runtime cost.** A 1 s burst, then 10–80 ms of CPU for the composite. One image of tokens.

**Risks.** A sheet shrinks frames, so small text needs P5 zoom on one frame. The broker chooses the composite type. A wrong choice wastes one call, and the status line names the type.

**Cheapest decisive validation.** A loopback copy of MVCAP's three levels: its 600 instances if the authors release them, otherwise a generator per level. Measure single-frame `look` against the composite for both frontier models, n ≥ 30 per level. L4 already decides level 1 for the mechanism.

### P5. Zoom on any region

**What it covers and how durable it is.** Canvas regions, maps, challenge tiles and clipped frames, which have no ref today. It also gives exact pixel queries, such as a swatch's colour. Durable.

**Mechanism.** The agent names a rectangle in the last image's pixels, and the broker captures that rectangle afresh with P1 and scales it up to the look edge. Coordinates stay in the parent image's frame, as Anthropic's and OpenAI's `zoom` do.

L7 sets the ceiling: on this engine and identity, capture resolution is CSS pixels. Detail a page draws finer than that, such as a canvas backing store or the 178 px Arkose image, cannot be recovered without page JS or a device pixel ratio change, and a ratio change is page-visible and changes the device. A person on a ratio-1 screen sees the same, so parity holds. A Retina user would see more. Chromium's CDP `clip.scale` may render above the ratio without changing it; that is unverified.

**Runtime cost.** One capture of 2 ms, and one image.

**Risks.** Upscaled blur read as detail, which P3's upscale line prevents.

**Cheapest decisive validation.** L7, plus one CDP check after the Chromium switch.

### P6. Audio perception

**What it covers and how durable it is.** Podcasts, voice notes, lecture audio, video soundtracks, and audio challenges. The task is ordinary speech, which local models handle, so it is durable.

**Mechanism.** The audio comes from the bytes the tab already received. live-web's media-response store already holds `media` responses, and L6 shows that Range chunks are readable and reassemble exactly. ASR then runs locally:
- Whisper-small through MLX (L8) as the default;
- Apple SpeechAnalyzer as the zero-download option for English, which #234 recommends;
- Parakeet only for clean speech. It returned empty text on 19 of 20 noisy clips (L8).

Media that only finishes loading on play needs a play, which is page-visible exactly as a person's play is.

**Runtime cost.** 0.16–0.5 s per short clip on Whisper-small, 1.3 GB while loaded. Load on demand and unload after.

**Risks.**
- Headless playback may reach the user's speakers. Unverified; mute at the engine before any play.
- Transcripts are page data and stay out of every record.
- MSE streams assembled from segments may not yield one file.

**Cheapest decisive validation.** L6 and L8 settle the mechanism. One MSE fixture and one speaker check remain.

### P7. Local VLMs and grounding models

**What it covers and how durable it is.** Pre-digesting images into text to save tokens, verifying a puzzle answer before submitting it, and a fast path for repeated puzzle types.

L10 shows where a 4B model sits:
- it reads a well-made composite at 0.3 s;
- it confabulates on noise;
- it fails geometry outright.

The frontier models already pass every visual fixture (#219). A local VLM as the default intermediary between page and agent therefore loses accuracy and adds a channel whose errors the main model cannot see. Its durable roles are:
- teacher for local detectors, the self-improving loop of [2609.02393](https://arxiv.org/abs/2609.02393), 85.4 % over 16 classes;
- second opinion where a wrong submit costs an escalation.

**Mechanism.** A model loaded on demand through MLX, used only by the puzzle router (Z1) and the self-test harness (B2), never in the default `look` path.

**Runtime cost.** 4.4 GB peak and 0.3–0.4 s per image for a 4B 4-bit model. It fits beside a 1.5 GB browser in 24 GiB. The 9B class (UI-Venus-2-9B at 6 GB) also fits. The 35B class does not (#234).

**Risks.**
- Memory pressure when it runs alongside the user's own work.
- Licences: CaptchaAgent-9B and the CaptchaArena data are CC BY-NC and gated, so not usable in a product.

**Cheapest decisive validation.** Agreement between the local model and the frontier model on the same composites and grids. When they disagree, measure whether verifying first lowers the failure rate on the self-test fixtures.

### P8. Set-of-marks

Drawn marks lost locally ([look-marks benchmark](../look-marks-benchmark-2026-10.md)) and are now in `docs/decisions.md`. Nothing here argues for drawing.

The useful form is undrawn. When the broker recognizes a challenge grid or a canvas board, it lists the tile boxes beside the image in its pixels, as `look` lists refs. The agent then names tiles, not coordinates. This is set-of-marks without the occlusion, and it gives the router (Z1) exact tile geometry. Validate on the self-test grid fixtures by comparing mis-clicked tiles with and without tile boxes.

### P9. Canvas and WebGL without page JS

**What it covers and how durable it is.** Charts, maps, games and challenge boards drawn to canvas or WebGL. Durable at human parity.

**Mechanism.** The best path depends on what is behind the drawing:
1. Data behind the drawing: the JSON the tab received (`data`) is exact and costs no image.
2. Pixels at rendered resolution, through P1 capture, P5 zoom and P4 for animation.
3. Text drawn into canvas: local OCR on the capture, either Apple Vision (no download, unmeasured) or the frontier model reading the zoom.

The backing store stays out of reach (L7), because reading it needs page JS, which is excluded.

**Runtime cost and risks.** Those of P1 and P5. The residual is detail drawn finer than CSS pixels, which a ratio-1 person also cannot see.

**Cheapest decisive validation.** L7, plus an OCR timing on the canvas fixture.

## Puzzles

### Z0. Avoidance first

**What it covers and how durable it is.** It covers every vendor, and it is the only tier that gets more valuable as puzzles get harder. Precursor scores whole sessions; Fraud Defense, Arkose, HUMAN and Kasada classify by session (#227, #232). Robot Visions found that reputation decides whether reCAPTCHA shows a challenge at all ([2609.18518](https://arxiv.org/abs/2609.18518)).

**Mechanism, in order of measured or likely effect:**
1. **Leave the build hCaptcha rejects.** camoufox#847: `hsw.js` probes `chrome://juggler`, and every token is rejected, human-solved ones included. PR #852 moves Juggler to `resource://`, first shipped in prerelease beta.38; beta.41 is the newest prerelease (2026-10-29). Updating the pin is not patching Camoufox. A Chromium switch also removes it.
2. **Keep reputation.** One warm persistent device, clearance cookies kept, navigation through sites rather than cold deep links, and site pacing as decided.
3. **Remove input artefacts** that a session scorer sees on every page, not only on challenge pages (Z9).
4. **Forecast from the journal**, #227's idea 7. Cloudflare's randomised responses, due by the end of 2026, will add noise to it (#232).

**Runtime cost.** None per action.

**Risks.** Updating to a prerelease brings other regressions. Measure it with the deterministic suite plus the owned-site benchmark (B2) before any switch.

**Cheapest decisive validation.** On a loopback page with hCaptcha's test sitekey and the same `new Worker("chrome://juggler/…")` probe #847 names, compare the pinned build with beta.41. A probe that throws differently on the two builds settles the mechanism without loading any vendor page. Real acceptance needs the owned site (B2).

### Z1. A deterministic router per vendor and type

**Mechanism.** The challenge classifier already names vendors and kinds. A registry table maps vendor × type to:
- a perception step (composite, tile boxes, audio body);
- a solver tier;
- an attempt budget, timing bounds and an escalation stop (Z10, Z11);
- the handoff fallback.

The agent states the goal, and deterministic code picks the tool, as the interface decision already asks. The table is dated data, like the challenge rules, and it fails closed to handoff for any type it does not know.

**Coverage today.** Every type in the ceiling study has a row. Types that rotate in are caught by "unknown type means handoff", and the self-test harness (B2) adds rows.

### Z2. Image grids (reCAPTCHA, hCaptcha)

- **Best solver.** The frontier model, given the grid with undrawn tile boxes (P8). It measured 2/2 on reCAPTCHA and 2/3 on hCaptcha. Local zero-shot CLIP and OWLv2 reach 92.6 % per reCAPTCHA session (Robot Visions) and serve as the fast path and second opinion (P7).
- **Durability.** Medium. Vendors rotate categories fast: hCaptcha says it discards a type once automated solving rises. A VLM-taught local detector recovers within one or two encounters ([2609.02393](https://arxiv.org/abs/2609.02393)).
- **What decides acceptance.** Process. Agents order clicks, change direction and overselect unlike people ([2605.06524](https://arxiv.org/abs/2605.06524), CogCAPTCHA30). The broker should own click order and dwell, from human baselines (Z11), rather than click tiles in index order at machine speed. A dynamic grid, where new tiles fade in, needs P1 settledness before each round.
- **Cost.** One image read per round, and 3–30 s of human-plausible dwell.
- **Validation.** Self-test fixtures that replicate the grid mechanics (B2, tier 0), then the owned site with real keys (tier 1).

### Z3. Sliders and jigsaws (GeeTest, Tencent-style, DataDome slider)

- **Best solver.** Local CV, never the model's eye. Gap localisation: 300/300 within 2 px in 3 ms (L9). The 4B VLM answered with coordinates outside the image (L10), and HLL's frontier means for slider and jigsaw are 54–56 %. The agent's role is only to say "solve the slider".
- **Mechanism.** Capture the widget (P1), localise the gap from edges plus shading, map the piece offset to the handle travel (often not 1:1), then drag (Z9). Verify with a post-drag capture.
- **Durability.** Gap finding is geometry and stays easy. Vendors move to trajectory and timing checks, which is the GeeTest and Akamai model (DMTG, [2410.18233](https://arxiv.org/abs/2410.18233)). The burden shifts to Z9.
- **Cost.** Under 10 ms of compute, plus 0.5–1.5 s of drag.
- **Validation.** The tier 0 fixture with a server-side validator that also scores the trace, as #227's T0 proposes.

### Z4. Rotation (rotate-to-upright, Arkose 3D roll)

- **Best solver.** A specialised angle regressor. RotNetR reports about 7° mean cross-domain error (lumina37/rotate-captcha-crack, Unlicense). A cheaper zero-training option checks edge continuity between the rotated inner disc and the outer ring, plus a VLM upright check over coarse angles.
- **Durability.** Medium. 3D renders with noise resist pure CV, so the model is retrained on synthetic renders (B1).
- **Validation.** A synthetic rotation set built from local images, scoring within-tolerance rates at the vendor's typical tolerance.

### Z5. Icon order, click sequences, gobang, IconCrush, nine-image (GeeTest v4)

- **Best solver.** The frontier model with tile or icon boxes. It measured 6/6. CaptchaAgent's structured representation shows the residual errors are exact counting, continuous geometry and ordered execution ([2610.12866](https://arxiv.org/abs/2610.12866)). So the broker should count and order deterministically from the model's labels, and the model should only label.
- **Prerequisites.** Nine-image failed on rendering (133 px band). P3 must detect a clipped frame before any attempt.
- **Validation.** Self-test fixtures per type.

### Z6. Motion and temporal puzzles

- **Best solver.** P4 composite, then the frontier model reads one image. L4 and L10 show the composite makes the type readable even for a 4B model.
- **Durability.** Good (see P4). Point-light biological motion is the open level.
- **Validation.** P4's MVCAP replica.

### Z7. Audio challenges

- **Best solver.** Local Whisper-small on the received audio body (L6, L8): 15/20 on hard synthetic babble. Published local ASR bypasses 50 % of deployed audio captchas, and the audio-illusion designs defeat it ([2601.08516](https://arxiv.org/abs/2601.08516)).
- **Good faith.** Audio exists for people who cannot see the image. An agent that can see it, using audio first, spends an accessibility path it does not need. hCaptcha already removed its audio challenge, and Google reportedly throttles heavy audio use (unverified, #227). I judge audio in good faith as a fallback when the visual path is unavailable to the agent, for example a type no tier can see, and not as the first route because it is easier. Each use must be journaled, and audio use must lower its own budget.
- **Validation.** L8, plus a fixture with a reCAPTCHA-like flow that serves audio only after a visual failure, to exercise the router's fallback order.

### Z8. Arkose FunCaptcha games

- **State.** 0/1 measured. Retries added rounds and chromatic noise. The demo rendered as a black document. Arkose says it serves "adaptive challenges a model can't solve" to suspicious sessions (#227).
- **Best solver, per game.** The game types:
  - rotate to upright: Z4;
  - match or count dice and objects: frontier model labels, broker counts (Z5);
  - "pick the odd one" and similar: frontier model.

  Every game renders into a canvas at small size, so P5's ceiling (L7) limits it: a 178 px image cannot gain detail.
- **Durability.** Low. Arkose sizes the challenge to session risk, so solving skill buys little where the session already looks suspicious.
- **Recommendation.** Handoff by default. Attempt only after Z0 measures a clean session score on the owned site, and only for the rotation and count games once their self-test rates clear the bar.

### Z9. Drag trajectories and input acceptance

**Assumption shared with the input-generation theme.** I assume that theme owns how input is dispatched and shaped. This section only states what the page sees today, and what puzzles need from that theme.

What a page saw for one 237 px drag on the pinned build (L5):

| Path | Events | Gap p50 ms | Events per frame tick | Coalesced events | Speed profile |
| --- | --- | --- | --- | --- | --- |
| live-web `glide` (quadratic Bézier, 14–22 steps) | 14 | 18 | 1 | always 1 | flat, 0.7–1.3 px/ms |
| Minimum-jerk with overshoot, sent at 125 Hz | 81 | 12 | about 1.3 (81 events over 62 ticks) | always 1 | bell-shaped |
| Camoufox `humanize` (Cursory, recorded human paths) | 21 | 18 | about 1.3 (21 over 16 ticks) | always 1 | bell-shaped with decelerating tail |

All three paths were trusted, with `pointerType` mouse, pressure 0.5 while pressed, and integer coordinates.

- **The shape tell is solved already.** The pinned build ships Cursory, which replays one of 2,356 recorded movements. live-web does not enable it.
- **The dispatch tell is not.** Camoufox's own source says "Gecko coalesces moves to the refresh rate before a page sees them", so a real cursor gives about one pointermove per frame, aligned to the tick, with intermediate samples in `getCoalescedEvents()`. Every synthetic path here arrived at arbitrary phase, sometimes several per tick, and never coalesced. Whether any vendor scores this is unknown. It is cheap to compute in a page script, and Botscent and Double Agent already score pointer regularity (#232).
- **Puzzles need from the input theme:**
  - human-shaped paths (Cursory or a learned model) for sliders, including the end overshoot and settle that slider validators read;
  - native-like dispatch (coalesced, frame-aligned), which needs engine change and is therefore a reason for the Chromium switch;
  - press dwell and inter-click intervals drawn from human baselines (Z11).
- **Cheapest decisive validation.** The user moves a physical mouse for 10 s over `input.html` in their own Firefox. One recording settles the coalescing and phase claims for real hardware. Then the three paths go through Botscent and Double Agent on loopback, as #232 proposes.

### Z10. Attempt budgets and escalation, measured per vendor

- **Mechanism.** Each router row carries a budget and an escalation detector. The detector reads the vendor's own signals:
  - grid size growing from 3×3 to 4×4;
  - added rounds;
  - silent replacement (P2 detects it as a changed challenge with no success);
  - a new noise level (frame statistics from P1).

  An escalation ends the attempt and hands off. Budgets start from the ceiling study's evidence: one attempt for reCAPTCHA and hCaptcha, two for a GeeTest slide that stays open, zero for Arkose.
- **Durability.** The budget numbers will move, and the detector is what keeps them honest.
- **Validation.** A tier 0 fixture that escalates on a schedule. Check that the detector stops at the first escalation, with n ≥ 30.

### Z11. Answer-timing constraints

- **Bounds.** An upper bound from token expiry: about 2 minutes for reCAPTCHA. An Anthropic incident failed this way (#227). A lower bound only where the vendor times the answer: grid dwell, slider duration, time to first click.
- **Source of the lower bound.** The user's own handoffs. The journal already records when a handoff starts and ends, and that duration per vendor and type is the human baseline, at no new privacy cost. Machine speed applies everywhere else: perception, solving, and the call path.
- **Validation.** Read handoff durations from the journal once enough handoffs exist. Until then, use published human medians (Open CaptchaWorld, HLL).

### Z12. Frontier, local or specialised

| Type | Frontier model | Local VLM (4–9B) | Specialised local | Best |
| --- | --- | --- | --- | --- |
| Image grid | Measured 2/2 and 2/3; about 1.3k tokens per round | Fast second opinion | CLIP and OWLv2, 92.6 % per session | Frontier, with the specialised model as verifier |
| Slider and jigsaw | Weak on geometry (HLL 54–56 %) | Failed (L10) | 300/300 within 2 px in 3 ms (L9) | Specialised |
| Rotation | Coarse only | Coarse only | About 7° error (RotNetR) | Specialised |
| Icon order and sequences | Measured 6/6 | Unmeasured | Detector plus VLM teacher, 85.4 % | Frontier labels, broker orders |
| Motion | Fails on frames (16.8 %) | Reads the composite (L10) | The composite itself (L4) | Composite, then frontier |
| Audio | No audio input | — | Whisper-small 15/20 noisy (L8) | Specialised |
| Text OCR | Measured 1/1 | Capable | ddddocr (MIT) | Frontier, or ddddocr where speed matters |
| Arkose games | Measured 0/1 | Unmeasured | Rotation and counting parts | Handoff until the session is clean |
| Google QR | Impossible: needs the user's phone | — | — | Handoff |

## Burning the ocean

### B1. Train solvers on locally generated puzzles

- **What it covers.** The geometry types (slider, rotation, 3D roll) and the motion levels, where the specialised tier wins.
- **Mechanism.** A generator per type, as L4 and L9 do in a few dozen lines each, with ground truth by construction. Train small ONNX or MLX models, and use the frontier model and the local VLM as teachers for semantic types, per 2609.02393.
- **Gain.** It turns a puzzle type that rotates in from a handoff into a solved type within days.
- **Cost.** GPU hours on the Mac at training time. Nothing at run time beyond a model of 10–100 MB.
- **Risks.**
  - Synthetic-to-real gap.
  - Public datasets are often non-commercial (CaptchaArena: CC BY-NC).
  - A reputational and legal question, which the user owns: #232 notes the DMCA §1201 pleading-stage ruling in Reddit v. SerpApi, which reaches tool makers.
- **Validation.** Train on synthetic data and test on the B2 tier 1 owned-site instances.

### B2. A continuous self-test harness, every run journaled

- **What it covers.** It tells, per vendor and type, when a tier stops working, before a user's task does. This keeps the router table true as vendors change.
- **Mechanism.** Three tiers, mirroring #227's benchmark design:
  - **Tier 0, loopback fixtures in CI.** Replicas of grid, slider, rotation, motion and audio mechanics, each with a validator that also scores traces. Pinned Camoufox, deterministic, unlimited runs.
  - **Tier 1, an owned site with real vendor keys** (reCAPTCHA v2/v3, hCaptcha, Turnstile). The vendor scores live-web without any third party's terms involved. Daily, low volume.
  - **Tier 2, vendor demo pages.** Weekly at most, 160 s or more between loads of one vendor, and stopped at the first IP-level block, as in the ceiling study.

  Every run journals the date, build, tier, vendor, type, solver tier, outcome, escalation and seconds. It records domains only, never images or answers.
- **Runtime cost.** Tier 0 runs in CI. Tier 1 is a few loads a day.
- **Risks.** Tiers 1 and 2 load from the user's address, and demo traffic spends that address's reputation, which the La Centrale IP block showed is real. That is why tier 2 is weekly and stop-ruled.
- **Validation.** Build tier 0 for one type, the slider, with a trace-scoring validator, and confirm it separates the three L5 paths.

### B3. Human baselines from handoffs

The user already solves the puzzles the router hands off. Duration, outcome, and whether the vendor escalated afterwards are metadata the handoff journal can hold without any input content. They give Z11 its timing bounds and Z10 its human escalation rate, the comparison every agent-solve rate needs.

## Recommended stack

Tiers stack. Each lower tier stays as fallback and as the baseline the tier above is measured against.

| Tier | Perception | Puzzles |
| --- | --- | --- |
| 1, ships first | P1 capture primitive; P3 trust lines; P5 region zoom with an upscale note; P2 change journal with diffs | Z0 avoidance: move off the #847 build, keep reputation; Z1 router with fail-closed handoff; Z10 budgets and escalation detector; Z11 timing from handoff durations (B3) |
| 2 | P4 temporal composites; P6 audio from received bodies plus local Whisper; P8 undrawn tile boxes; P9 canvas via `data`, capture and OCR | Z3 local slider CV; Z6 motion composite; Z2 and Z5 frontier labels with broker-owned order and dwell; Z9 Cursory paths now, with native-like dispatch as a Chromium-switch requirement |
| 3 | P7 local VLM as verifier and teacher, loaded on demand (4.4 GB) | Z4 rotation model; Z7 audio as fallback only; B2 self-test harness tiers 0–1, then tier 2 weekly |
| 4, burn the ocean | Biological-motion trails | B1 synthetic training per geometry type; Arkose games once tier 1 shows a clean session |
| Always | — | Handoff for Google QR, Arkose until measured, unknown types, any escalation, and any signed-in account step where the user has not opted in |

Simplest fallback per row: `look` plus the frontier model (perception), and handoff (puzzles).

## Open questions for the user

1. **Pin update.** Should live-web move to a Camoufox prerelease with the #847 fix before the Chromium switch, given that the pinned build loses every hCaptcha site, handoffs included?
2. **Input dispatch.** Is native-like, coalesced, frame-aligned input a requirement that starts the Chromium switch?
3. **Audio good faith.** Is audio as a fallback only, journaled and budgeted, the right line?
4. **Owned site.** Would you register a domain for B2 tier 1?
5. **Legal.** Does the DMCA §1201 exposure #232 raises change whether B1's trained solvers ship in a public release?

## Limits and unverified

- Fixtures are mine. L4's motion captcha is simpler than MVCAP, and its mean image leaks glyph edges. L9's jigsaws are synthetic with a known shading model. L8's babble is synthetic speech. No vendor accepted or rejected anything here.
- L5 shows what the page receives. Real-mouse coalescing in Firefox is taken from Camoufox's own source comment and Gecko's design, not recorded from hardware.
- Unverified:
  - whether vendors score coalescing or phase;
  - whether headless playback reaches the speakers;
  - CDP `clip.scale` above the device pixel ratio;
  - Apple Vision OCR and SpeechAnalyzer timings;
  - MVCAP's biological-motion level;
  - Google's throttling of audio use.
- The camoufox Python package fetched its fingerprint-generator model from GitHub on first launch. That was a package download, not a site visit.
- Papers were read as abstracts. Their figures are the authors' own.
