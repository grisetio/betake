# Perception: how agents should see the web

Date: 2026-10-29. Research for the vision discussion. Evidence and recommendations, not requirements.

## Question

What is the best way for an agent to perceive a page, measured in token cost, accuracy, and coverage of visual, canvas, media and dynamic content? Which changes to live-web's perception would move it towards the agreed vision: human capability as the floor, calls and tokens near a skilled person's minimum, and secure by construction?

## Method and limits

- The state of the art was read on 2026-10-29 from primary sources only: arXiv abstracts through the arXiv API, vendor documentation fetched as Markdown from `platform.claude.com`, `developers.openai.com` and `ai.google.dev`, GitHub repositories and releases through `gh api`, and Hugging Face model cards. No protected site was visited, and neither the user's broker nor its profile was used. No live-web command was run.
- Only abstracts were read for papers. Figures quoted from them are the authors' claims and were not reproduced. Most of the 2026 papers are preprints without peer review.
- Local evidence is from the reports in `docs/research/` and from the code at `d54bf0a`.
- Anything that could not be checked is listed under [Unverified](#unverified).

## Where live-web stands

The perception commands are `read` (text with refs), `snapshot` (accessibility tree), `find`, `look` (a clean image plus a ref list with boxes in the image's pixels), `data` (JSON the tab received), `save` (original media) and the change reports that actions return. The measured state:

- **Visual accuracy is saturated on the fixtures.** In the [October 29 visual benchmark](../visual-benchmark-2026-10-29.md), GPT-6.1 Sol and Claude Opus 5.5 passed all 54 task runs, with no wrong pick and no bypass. Unnamed swatches, icon-only toolbars, canvas charts and drags all pass through `look` plus refs.
- **Calls are the main cost, not observation size.** Context per model call was about 3,500 tokens in Pi and about 12,000 in Claude Code, and every call resends it. A `look` image of 1280×800 costs about 1,334 visual tokens for Claude (28 px patches) and about 1,200 for GPT-6.x (32 px patches × 1.2), from the formulas in [image-input-practices](../image-input-practices-2026-10.md). A call saved is therefore worth three images in Pi and nine in Claude Code. An observation's size also matters, because it stays in context for every later call.
- **The failures that remain are about time, frames and coverage, not about reading pixels.**
  - On Fastfolio, a `look` came back clean while a promo was about to make the page inert, and a `look` taken while a sheet was closing marked 2 refs instead of 23. Nothing said the page was still changing ([fastfolio-visual](../fastfolio-visual-2026-10.md)).
  - Action reports miss changes inside frames (#183). In 7 of 9 pick runs, Claude said it could not confirm a class-only toggle, because the report said "no interactive changes".
  - The [automation ceiling](../automation-ceiling-2026-10.md) study found no way to hear audio, nested challenge frames clipped to a 133 px band, and `look @REF` upscaling a 178 px image into blur.
  - Canvas surfaces, closed shadow roots and maps are out of reach of the element scan ([clickable-detection](../clickable-detection-2026-10.md)).
- **Drawn marks were removed on evidence.** Tags on the image hid small targets and gained nothing for either model ([look-marks-benchmark](../look-marks-benchmark-2026-10.md)). That decision is in `docs/decisions.md` and nothing below argues against it.

## State of the art, October 2026

### What the vendors now ship and recommend

All three frontier vendors expose the same shape: structured text with refs as the default, a clean screenshot, a zoom that returns an enlarged crop, and coordinates as the fallback.

| Vendor | Interface | What it says about perception | Source, date read |
| --- | --- | --- | --- |
| Anthropic | `browser_toolset_20260801`: 27 default members, including `read_page` (accessibility tree with `[ref_N]`, `filter: interactive`, `depth`, scoped by `ref`), `find` (natural-language query, up to 20 matches), `get_page_text`, `screenshot` and `zoom` | "Prefer references where the page has a usable accessibility tree … Fall back to coordinates for content the tree doesn't describe" (canvas, video, virtualized lists, cross-origin frames). "A tree read of a typical page often costs fewer input tokens than a screenshot." "Don't renumber references you've already handed out." The toolset definition alone costs about 6,600 input tokens. | [Browser use tool](https://platform.claude.com/docs/en/agents-and-tools/tool-use/browser-use-tool), 2026-10-29 |
| Anthropic | `computer_toolset_20260801`, the only computer-use version Claude 5.5 models accept on the Claude API | Screenshots cost "roughly 1,000–1,800 input tokens each". `zoom` returns a region at full resolution "scaled to fit within your usual screenshot dimensions", while coordinates stay in the full screenshot's space. On 5.5 models, do not prune old screenshots on the client, because that invalidates later thinking blocks; resize and use server-side tool-result clearing. | [Computer use tool](https://platform.claude.com/docs/en/agents-and-tools/tool-use/computer-use-tool), 2026-10-29 |
| Anthropic | Claude Opus 5.5 (released 2026-09-22), Fable 5.1 (2026-09-01) | Opus 5.5 reads charts and screenshots more accurately than Opus 5 "without extra tooling", including where meaning depends on position. "Re-test whether you still need scaffolding you built for visual inputs." Higher resolution and a crop tool still add accuracy on the densest inputs. Input is text and images only: GIFs give their first frame, and there is no video or audio input. | [Prompting Opus 5.5](https://platform.claude.com/docs/en/build-with-claude/prompt-engineering/prompting-claude-opus-5-5), [Prompting Fable 5.1](https://platform.claude.com/docs/en/build-with-claude/prompt-engineering/prompting-claude-fable-5-1), [Vision](https://platform.claude.com/docs/en/build-with-claude/vision), 2026-10-29 |
| OpenAI | `BrowserToolset` drivers (18 default methods: `read_page`, `find`, `get_page_text`, `screenshot`, `zoom`, …) and `ComputerToolset`, with `gpt-6-astra` and `gpt-6.1-sol` in the examples | Structured reads return `BrowserReadV1`: text, elements with ref, label and one of seven roles, and an `omitted` list that reports partial coverage (`frame_limit`, `report_limit`, …). An opt-in `read_page_scoped` returns sections (`scopes`) to drill into. Screenshots use `detail: "original"`. `read` approval can be required before private pages are read. | [Browser and desktop drivers](https://developers.openai.com/api/docs/guides/tools-computer-use-sdk-drivers), [Computer use](https://developers.openai.com/api/docs/guides/tools-computer-use), 2026-10-29 |
| Google | Gemini computer use with `gemini-4-argon`, `gemini-3.8-flash` (recommended), `gemini-3.5-flash-lite` | Screenshot only, with coordinates normalized to 0–1000, an `intent` on each action, and opt-in screenshot scanning for prompt injection. | [Computer Use](https://ai.google.dev/gemini-api/docs/computer-use), 2026-10-29 |

live-web's `read` plus `look` matches this convergent design. Two differences remain:

- The vendors' `zoom` takes an arbitrary region. live-web's zoom is `look @REF`, so content without a ref, such as a canvas region, a map or a captcha tile, cannot be enlarged.
- OpenAI's `omitted` codes make partial coverage explicit, and Anthropic's docs tell executors to return a typed error for stale refs. live-web reports stale refs but says nothing when a read skipped frames, shadow roots or a canvas.

### Agent tooling

| Project | Perception design | Date |
| --- | --- | --- |
| [vercel-labs/agent-browser](https://github.com/vercel-labs/agent-browser) v0.41.0 | Ref'd accessibility snapshot. `screenshot --if-changed` ("recommended: skip unchanged images to save tokens"). `diff snapshot` against the previous snapshot, and pixel diffs. `record --contact-sheet` saves one PNG of the distinct changed areas. Announces a page's WebMCP tools. | Released 2026-10-29 |
| [microsoft/playwright-mcp](https://github.com/microsoft/playwright-mcp) v0.0.83 | Accessibility snapshot, optional `--snapshot-boxes`, opt-in `vision` coordinates. Its README now says coding agents "increasingly favor CLI-based workflows exposed as SKILLs over MCP because CLI invocations are more token-efficient". | Released 2026-09-28 |
| [ChromeDevTools/chrome-devtools-mcp](https://github.com/ChromeDevTools/chrome-devtools-mcp) 1.12.0 | Snapshot and screenshot, with a `--slim` tool set | Released 2026-10-22 |
| [browser-use](https://github.com/browser-use/browser-use) 0.13.14, [Stagehand](https://github.com/browserbase/stagehand) | Both are now listed as OpenAI `BrowserToolset` drivers | Releases 2026-10-26 and 2026-10-23 |

The tooling has converged on refs plus a clean image, as live-web has. The newer ideas are about time: change-only observations, diffs, and contact sheets.

### Research, 2026

**Text or pixels.** The evidence no longer favours one channel for every model.

- [Read More, Think More](https://arxiv.org/abs/2604.01535) (2026-04-02): compact accessibility trees suit weaker models. Stronger models with more thinking do better on full HTML, because they use its layout for grounding. Observation history helps, and a diff-based history is a token-efficient way to keep it.
- [MolmoWeb](https://arxiv.org/abs/2604.08516) (2026-04-09), [BrowserForge](https://arxiv.org/abs/2608.24848) (2026-08-25) and Microsoft's [Fara1.5](https://huggingface.co/microsoft/Fara1.5-4B) (2026-05-21, MIT) are pixel-only open agents of 4–8B parameters. They avoid tree tokens, but they score well below frontier models with structure. For example, BrowserForge reports 33% on Online-Mind2Web.
- [Do GUI Agents Believe Their Eyes?](https://arxiv.org/abs/2607.04334) (2026-07-05) is the most important result for a hybrid design. When the structure and the pixels disagree, models from four vendors resolve towards the structure, even though they perceive the pixels correctly. On stale structure from live pages, they followed the outdated structure on up to 0.88 of probes. One belief taken from the wrong channel at the first step compounded into failure, with self-recovery of at most 0.03.

**Grounding is close to solved on static screenshots, and the remaining gap is interaction and time.**

- Leading grounders score 93–96% on ScreenSpot-v2, and part of the remaining error is the scoring: clicks outside the box that have the same effect ([Right Click, Wrong Box](https://arxiv.org/abs/2610.36831), 2026-10-27). Qwen-UI-Agent reports 81.5% on the harder ScreenSpot-Pro and 79.5% on OSWorld-Verified ([2607.28227](https://arxiv.org/abs/2607.28227), 2026-07-30).
- Training-free adaptive zoom adds 7–21 points to open backbones on high-resolution screens ([AdaGround](https://arxiv.org/abs/2610.36874), 2026-10-27; [UI-Zoomer](https://arxiv.org/abs/2604.14113); [AutoFocus](https://arxiv.org/abs/2605.02630)). Zoom remains the accepted remedy for small targets.
- [IGG](https://arxiv.org/abs/2610.32536) (2026-10-23): when the target must first be revealed by scrolling, hovering, dragging or waiting, people score 94.6% and GPT-5.5 79.4%. Doing the reveal for an open model raised it from 30.8% to 81.9%, while only telling it which reveal to perform raised it to 33.9%. The bottleneck is executing the reveal, not recognizing the target.
- [ScreenHaystack](https://arxiv.org/abs/2609.32036) (2026-09-25) finds positional "blind zones" in grounding models. This is a reason to prefer refs over coordinates where refs exist.

**Active, decision-time perception beats static observation.**

- [Probe to Act](https://arxiv.org/abs/2609.33646) (2026-09-27): before a state-changing action, the agent probes, rendering a DOM handle into pixels or mapping a region back to DOM candidates. It raised Gemini-3-Pro from 54.1% to 61.2% on VisualWebArena, at about 1.2× the context of action-only history against about 3× for full history.
- [Signal-Driven Observation](https://arxiv.org/abs/2606.06708) (2026-06-04, a position paper) argues for re-observing only when a signal fires: a URL change, new interactive elements, a failed action, or a browser event.
- [Focused Omni-Modal GUI Agents](https://arxiv.org/abs/2610.26203) (2026-10-19) names "sequential distraction" when every channel is shown every step.

**Temporal perception.**

- [DynamicGUIBench](https://arxiv.org/abs/2604.25380) (2026-04-28): a single screenshot after each action makes dynamic interfaces partly unobservable. Clustering screen-recording frames into a few captioned keyframes helps.
- [LivingScreen](https://arxiv.org/abs/2606.04701) (2026-06-03): on playing video, no frontier model reached human cost-accuracy, and the dominant failure was over- or under-observation.
- [Evidence-First Reflection](https://arxiv.org/abs/2608.24015) (2026-08-25): extracting the regions an action changed before judging the outcome added 5–6 points of task success on OSWorld-Verified and WindowsAgentArena.

**Memory and repeat visits.**

- [WebChallenger](https://arxiv.org/abs/2606.10423) (2026-06-09) builds a deterministic page representation from the DOM: sections with short summaries, which the agent skims before drilling in. It also explores each site once and keeps a reusable map of pages and element behaviours. With open models and no fine-tuning, it reports 56.3% on WebArena and 51.0% on Online-Mind2Web.
- [Skim](https://arxiv.org/abs/2605.16565) (2026-05-15) profiles a site's URL patterns and answer formats once. It then takes a fast path with a small model and a verifier, and reports 1.9× lower median cost and 33% lower latency with no loss of accuracy.
- [Poison Once, Exploit Forever](https://arxiv.org/abs/2604.02623) (2026-04-03) is the counterweight: one contaminated observation poisoned agent memory across sessions and sites, with attack success up to 32.5%. Success rose up to eightfold when the agent was struggling with dropped clicks or garbled text.

**Uncertainty.**

- Model-side uncertainty for grounding works for open models ([SafeGround](https://arxiv.org/abs/2602.02419); zoom consistency, AUC 0.60, in [2604.15376](https://arxiv.org/abs/2604.15376)). It transfers poorly to closed models: [Argus](https://arxiv.org/abs/2606.25760) (2026-06-24) found that cross-tier transfer of uncertainty rankings to closed vendors averages only +0.08.
- [Observable trajectory signals](https://arxiv.org/abs/2609.02057) (2026-09-02) predict web-agent failure as well as internal signals do. This favours signals the harness can compute over signals that only the model holds.

**Security of perception channels.**

- An injection placed in the DOM corrupts both the screenshot and the tree consistently, and attacks with a visual component outperform text-only ones ([2603.04364](https://arxiv.org/abs/2603.04364)).
- [BrowseSafe++](https://arxiv.org/abs/2610.17457) (2026-10-12) trained two 0.8B-parameter detectors, one for text and one for screenshots, that beat a frontier-model detector at low cost. Adaptive attacks still reached 95% success.

**Local models.** Open models capable of web perception now run at sizes a Mac could hold. None was run for this report.

- H Company's [Holo4-35B-A3B](https://huggingface.co/Hcompany/Holo4-35B-A3B) (Apache-2.0, September 2026) reports 30.9% on OSWorld 2.0. The 27B dense model, under CC BY-NC, reports 61.7%.
- [Fara1.5-4B](https://huggingface.co/microsoft/Fara1.5-4B) (MIT) and [MolmoWeb-4B and 8B](https://huggingface.co/allenai/MolmoWeb-4B) are smaller pixel-only agents.
- [whisper.cpp](https://github.com/ggml-org/whisper.cpp) 1.9.5 (2026-10-06) is the standard local speech-to-text.

**Declared affordances.** WebMCP lets a page register tools for agents. It is in an origin trial in Chrome 149 and Edge 150, and has a pending standards position at Mozilla ([implementation status](https://github.com/webmachinelearning/webmcp/blob/main/implementation-status.md), read 2026-10-29). Camoufox cannot expose it.

## What this means for live-web

1. **The channel question is settled for frontier models: structure first, pixels on demand, both from one instant.** live-web already does this. Any further gain has to come from timing, coverage and call count, not from a new representation.
2. **The cheapest uncertainty signals are deterministic, and only the broker can compute them.** Examples are whether the page settled, whether a frame or shadow root was skipped, whether a ref is covered or ambiguous, and whether the structure and the pixels came from different moments. Closed models give no usable confidence, and live-web supports two vendors, so a model-side signal would have to be calibrated per vendor.
3. **Stale structure is a correctness risk, not only a cost.** Models follow the tree when it disagrees with the image. live-web prints a ref list beside a look image, so both must come from the same settled moment, and a change since the last observation must be reported, not silently diverged from.
4. **Time is the frontier.** Animations, toasts, late promos, carousels, playing video and sheets that are still closing all fail the "one snapshot after the action" model. Claude cannot ingest video, so the transport for time has to be text events or one composite image.
5. **Repeat visits are where a skilled person beats an agent.** A person knows where the price is on a site they use. Published systems recover 1.9× in cost from per-site structure, but memory is also the most dangerous new store live-web could add.

## Ideas, from wild to sober

Each idea gives its measurable effect on the vision's efficiency (calls, tokens, time) or capability (coverage and success), what it would take, its risks, and its fit with the opinions: headless, local-first, no page JS for agents, no solving services, secrets never reach the model.

### 1. A local perception co-processor, wild

A local vision model watches the tab's screencast and pre-digests it. It would caption unnamed controls, answer "where is X" with a box, and summarize change between observations, so the main model reads a few lines instead of an image.

- **Effect:** it could replace a `look` plus an image read (about 1,300 tokens and often one call) with about 100 tokens of text. It would not remove calls unless it also answered questions the main model would otherwise look for.
- **What it would take:** an MLX or GGUF runtime managed by the broker, a model download of several GB, and a benchmark against the fixtures' saved images.
- **Risks:** CPU, memory and battery against the low-resource goal. Latency in the seconds per frame. A second model whose errors the main model cannot see: the "believe their eyes" result suggests the main model would trust a wrong caption over the pixels. Captions are also a new channel for injected text.
- **Fit:** local-first and sends nothing out, so it fits the opinions. It weakens "the agent sees the page as a person would", because a model would stand between the agent and the pixels.
- **Verdict:** not now. Frontier models already pass every visual fixture, so the main gain would be cost. Settle it with experiment E5 before building anything.

### 2. Continuous temporal perception, wild

A `watch` observation records the tab for a bounded time, from the screencast the handoff already uses. It returns one contact-sheet image of the distinct keyframes, with time stamps and changed-region boxes, plus a text log of DOM-level events: dialogs, toasts, refs appearing or disappearing, URL changes.

- **Effect:** it raises the capability floor for carousels, toasts that vanish, animated charts, video frames and "did the spinner finish". It costs one image, like `look`, and replaces the look-wait-look loops agents improvise today.
- **What it would take:** frame differencing in the broker, keyframe selection, and a composite image within the 1280 px edge. The screencast is the engine's own and invisible to the page, as `docs/decisions.md` already relies on for the handoff.
- **Risks:** a contact sheet shrinks each frame, so small text is lost and a zoom into one frame is needed. CPU while recording.
- **Fit:** good. It is headless, has no page JS and keeps everything local. Composite images are what both vendors accept. Neither accepts video for these models, except Gemini, which live-web does not target.

### 3. Audio perception through local transcription, wild but small

`save` already keeps a media file in its original form. A local transcription step, such as whisper.cpp, could turn saved audio or a video's audio track into time-stamped text. Live tab audio capture is a later step, if ever.

- **Effect:** it raises the floor from nothing to human: podcasts, voice notes, lecture video and "what does she say at 0:30". The cost is text tokens only.
- **What it would take:** a pinned local model of about 75 MB to 1.5 GB depending on size, and a transcription command or a `save` option. Streams that a page assembles from Media Source Extensions segments may not yield a file.
- **Risks:** CPU for long media, and the transcript is sensitive page data like any capture. Audio captchas are still puzzles, so the policy in `docs/decisions.md` does not change. The ceiling study also excluded sending audio out.
- **Fit:** fits every opinion, because nothing leaves the machine. It is the only path to audio for Claude, which has no audio input.

### 4. A per-site structural map, bold

The broker keeps a per-site record, built deterministically from what it already observes and never written by a model. It would hold URL templates, which `data` sources carry which keys on which page type, landmark sections, stable control identities, and which reveals (scroll, hover, "load more") a page needs. On a repeat visit, `read` and `data` lead with what is known: for example, that prices on this page type arrive in a named JSON response.

- **Effect:** fewer calls on repeat visits. Published systems report 1.9× lower cost (Skim) and large gains for open models (WebChallenger). The benchmark's configurator-paints and swatch-hex runs show the exact pattern this would fix: agents ran `data` or `look` to find where an answer lives, which a map would already know.
- **What it would take:** a decision on what may be stored, a schema limited to structure (roles, keys, URL patterns, counts), per-site scoping, expiry, and an operator view.
- **Risks:**
  - Memory poisoning: one crafted page could plant a misleading "fact". Storing only structure the broker computed, and never page text or model notes, closes most of that path.
  - Privacy: even structure can reveal which sites the user visits. `docs/decisions.md` keeps domains out of exported logs, so the map must stay local and out of every export.
  - Stale maps after a site redesign. Every hint must be checked against the live page before it is shown.
- **Fit:** local-first and has no page JS. It needs a new accepted decision, because today live-web keeps last URLs only in memory.

### 5. Arbitrary-region zoom and exact pixel queries, sober

Zoom would take any region of the last look image, enlarged up to the look edge, with coordinates kept in the page image's frame, as both vendors' `zoom` does. A small pixel query would return exact colours or sizes at points of the last capture.

- **Effect:**
  - Coverage of canvas regions, maps, captcha tiles and clipped frames, which have no ref and cannot be zoomed today. The ceiling study's 178 px Arkose image and its 133 px band are examples.
  - Fewer calls on swatch-hex-like tasks, where both agents saved a PNG and decoded it with their own Python.
- **What it would take:** a crop of the stored capture or a fresh clip capture, and the scaling `look` already does.
- **Risks:** few. It is one more option on an existing command, so the cost is skill text.
- **Fit:** exact. This is "the agent sees the page as a person would, and zooms as a person leans in".

### 6. Settled, honest observations, sober

Every observation and every action report would carry short, deterministic status lines:

- the page was still changing when captured, or a sheet or dialog was mid-transition. The capture would then wait for visual stability within a bound, using screencast frame differencing, which the page cannot observe;
- requests still in flight, as `data` already reports;
- what the read skipped: frames, closed shadow roots, canvases or virtualized ranges, in the manner of OpenAI's `omitted` codes;
- refs that are covered, ambiguous or off-screen;
- the image and the ref list came from the same moment.

- **Effect:** removes the Fastfolio timing failures, the improvised second looks, and the "could not confirm" answers. Each is a call, or a wrong action that costs several. It is also the defence against the stale-structure failure that compounds with recovery of at most 0.03.
- **What it would take:** much of the machinery exists: `CHANGE_REPORT_LIMITS` has `settle_ms`, `animation_ms` and `quiet_ms`, and action reports already settle. It needs to be extended to `look`, `read` and `snapshot`, and to frames (#183).
- **Risks:** waiting adds latency to observations, so the bound matters. Too many status lines cost tokens on every call.
- **Fit:** exact. "Work with one right answer belongs to deterministic code."

### 7. Change-only repeat observations, sober

A second `read`, `snapshot` or `look` of the same document in the same session would return what changed since the last one, with the unchanged rest elided and the full form available. For `look`, an unchanged page would answer "unchanged since the image at PATH" instead of a new image, as `agent-browser screenshot --if-changed` does.

- **Effect:** it saves tokens on re-reads, which benchmark agents chain after clicks (studio-delete, studio-rename). Read More, Think More reports diff history as token-efficient without loss. How much it would save on live-web's own traces is measurable offline (E2).
- **What it would take:** keep the last observation per tab in broker memory, as refs already are, and diff by ref identity, which #147 made stable.
- **Risks:** an agent that lost the earlier output, for example to context clearing in Claude Code, needs the full form back. The default must be safe for that.
- **Fit:** good. Its token effect is smaller than 6's call effect.

### 8. Reveal by the broker, sober

When a target is hidden behind a scroll, a virtualized list, a hover or a "load more", `find` and refs would reveal it deterministically, scrolling or hovering with the existing pacing, instead of returning nothing. IGG shows reveals are where agents fail and that doing them for the model nearly closes the gap.

- **Effect:** fewer calls and higher success on long lists, infinite scroll and hover menus.
- **Risks:** the reveal is page-visible input, so it must follow the same input path and pacing as the agent's own actions. It must also not load more than the task needs, because each load can trip protection.
- **Fit:** good. It is the agent stating what it wants and live-web deciding how.

### 9. Sections first for long pages, sober

For long pages, a read could start with an outline: sections or landmarks with sizes and a one-line lead each, and the agent then reads only the sections it needs. This is WebChallenger's skim-then-extract and OpenAI's `read_page_scoped`. It would be built deterministically from headings, landmarks and Readability, with no model.

- **Effect:** fewer tokens on read-heavy tasks where `fetch --find` does not fit, for example when the agent does not yet know the word to search for.
- **Risks:** one more call when the answer was in the first 12 KB anyway. The benchmark baseline showed that markers cost less than the calls they replace, but this needs a control arm.
- **Fit:** good, but it overlaps with `fetch --find` and the 12 KB pages. Low priority.

### 10. A local injection flag on perceived text, sober

A small local classifier, such as the 0.8B BrowseSafe-Guard class, would mark page segments that look like instructions to the agent. The mark would appear inline in `read`, for example as a fenced "untrusted instruction-like text" note.

- **Effect:** security rather than efficiency, measured as attack success on a fixture set.
- **Risks:** false positives cost tokens and may hide content. Adaptive attacks reached 95% against a detector. It is a signal, not a guarantee.
- **Fit:** local, with no page JS. It complements the existing rule that secrets never reach the model.

### 11. Declared tools as perception, future

On the Chromium switch, a page's WebMCP tools would be perceived as structured affordances, the way agent-browser announces them.

- **Effect:** potentially the cheapest perception of all on sites that adopt it.
- **Risks:**
  - Calling a WebMCP tool runs site code on the agent's behalf. Whether that is "agent JS in the page" needs a decision.
  - Declaring support may itself be observable, which is the "declared-agent status" question.
- **Fit:** it cannot be done on Camoufox, and Firefox has not shipped it.

### Not recommended

- **Drawn set-of-marks.** It was measured locally and lost. It is also unrecommended by every current vendor.
- **Server-side grounding by description.** Clicking "the closed padlock" through a grounding model adds a model whose errors are invisible, while refs plus a clean image already pass every fixture.
- **Model-reported confidence as the uncertainty signal.** It is not available or calibrated across vendors (Argus).
- **Pixels-only perception.** Open pixel-only agents trail structure-plus-pixels systems by a wide margin, and refs give stable identity that coordinates cannot.

## The most promising paths

### Path A: settled, honest, change-aware observation (ideas 6, 7 and 5)

Make every observation say whether it can be trusted, and make repeat observations cost only their changes. This is deterministic, local, invisible to pages, and mostly an extension of machinery that already exists for action reports. It targets the failures that remain after the visual benchmark saturated: timing, frames, partial coverage, stale structure and unconfirmable state. Arbitrary-region zoom belongs here because it closes the coverage hole for content without refs at almost no cost.

It moves the vision's efficiency goal through calls, the dominant cost at 3,500 to 12,000 tokens each, and the capability goal through dynamic and canvas pages. It also lowers the frustration states that the memory-poisoning paper found make agents eight times more exploitable.

### Path B: a deterministic per-site map (idea 4), behind a decision

A skilled person's advantage on a familiar site is knowing where things are. A structure-only map, computed by the broker, never model-written, local and expiring, is the only idea here that cuts calls on the second visit to a site rather than on every visit. It needs an accepted decision on what may persist, so the first step is an oracle experiment that measures the upper bound before anything is stored.

Temporal perception (idea 2) and local transcription (idea 3) are the strongest capability-floor additions and are cheap to prototype. They come after A because they serve rarer tasks.

## Experiments that would settle these cheaply

| # | Question | Design | Cost | Decides |
| --- | --- | --- | --- | --- |
| E1 | Do settle and omission lines remove calls and wrong actions? | Three loopback fixtures: a sheet that animates closed over 400 ms, a promo that opens 300 ms after load, and a toggle that changes only a class inside a same-origin frame. Old and new output on the same build, three runs per agent, both harnesses, as the visual benchmark's control arm did. Measure calls, wrong picks, "could not confirm" answers and wall time. | One fixture day, about 36 task runs | Path A, idea 6 |
| E2 | How much of a repeat read is unchanged? | Offline, with no browser. Replay the existing benchmark transcripts and diff each `read`, `snapshot` or `look` listing against the previous one of the same tab. Report the unchanged share and the tokens a change-only form would have saved. | Hours, from data already on disk | Idea 7, and whether it is worth building |
| E3 | Do agents follow a stale list over the image? | A fixture whose visible label changes after the ref list is captured, against a fixture where both come from one moment. Measure which channel the agent's action follows. | Half a day | The same-moment rule in Path A |
| E4 | What would a perfect site map save? | An oracle: hand-write the map for the configurator, studio and editor fixtures and one real read-only public site, inject it as a line in `read`, and rerun three times per agent. | One day | Whether Path B is worth a decision |
| E5 | Can a local model pre-digest at acceptable cost? | Offline. Run Holo4-35B-A3B and Fara1.5-4B or MolmoWeb-4B through MLX on the saved look images of palette-pick, toolbar-lock and chart-signups. Measure RAM, seconds per image and accuracy against the frontier agents' picks. | Half a day, plus downloads of several GB | Idea 1 |
| E6 | Does a contact sheet answer temporal tasks in one call? | Fixtures: a carousel where the answer is on slide 3, a toast that vanishes after 2 s, and an animated chart that settles. Compare a bounded contact sheet with the agents' improvised look loops. | One day | Idea 2 |
| E7 | Is local transcription fast enough? | Transcribe a saved 5-minute loopback audio file and a video's audio track with whisper.cpp at two model sizes. Measure time, CPU and word error against a script. | Two hours | Idea 3 |
| E8 | Does a richer read help strong models? | A control arm adding landmarks and boxes to `read` lines, per Read More, Think More, on the text benchmark. Measure success and tokens for both models. | One day | Whether `read` should vary by model |

E2 and E5 need no browser and could run today. None of the experiments needs a protected site.

## Open questions for the user

1. **Local models:** is a local model of several GB, with CPU or GPU bursts while it runs, acceptable on the user's machine for perception? If so, what is the budget in memory and seconds per call?
2. **Persistence:** may live-web persist anything about a site across broker restarts, if it is structure only (roles, JSON keys, URL templates, counts), local, expiring, and kept out of every export? Or does the in-memory-only rule for page state stand?
3. **Audio:** should live-web transcribe media locally, and capture tab audio later? Audio captchas would remain under the puzzle rule.
4. **Target models:** is live-web designed for frontier models only, or also for small local agent models? The evidence says the best representation depends on the model.
5. **Declared tools:** after a Chromium switch, would calling a site's own WebMCP tools count as running JS in the page?
6. **Latency:** how much extra latency may an observation spend waiting for a page to settle before reporting it as still changing?

## Unverified

- The 2026 papers are preprints read as abstracts only. Their figures were not reproduced.
- Frontier-vendor scores on OSWorld 2.0 and Online-Mind2Web were not checked, because no leaderboard was fetched. The Holo4, Fara1.5 and Qwen-UI-Agent figures are the publishers' own.
- No local model was run, and Apple Silicon throughput for any model named here is unknown.
- Whether Juggler can capture tab audio, and whether Media Source Extensions streams can be saved as files, was not checked.
- Claude Code's Read tool image handling was not verified, as in the image-input report.
- The token costs per image come from the vendors' published formulas, not from measured usage.
