# Visual benchmark with a second layout seed, October 2026

These are dated results, not requirements. They carry out recommendation 3 of `look-marks-benchmark-2026-10.md`: repeat the visual benchmark with a second layout seed before treating its token figures as settled. Since that report, main has also gained #105 (covering modals), #107 (dialogs and uploads) and #110 (move, resize and scroll reports). A new-seed run on its own would mix the seed with those changes, so both seeds ran on the same new build.

## Conditions

- Date: 2026-10-28, 14:38 to 14:52 UTC, with four runs one after another.
- Build: live-web `b84ec84`, plus `89b7669`, which lets the benchmark read its pick layout seed from `LIVE_WEB_BENCHMARK_LAYOUT_SEED` and records the seed in each results file. The default stays 103. The skill was generated from the registry at that commit.
- Earlier figures: the "Final build" section of `look-marks-benchmark-2026-10.md`, at `ea6a657`, with seed 103. That commit's tree equals `8f43675` on main except for the skill description. Between `8f43675` and `b84ec84`, main changed only #105, #107 and #110 in the runtime.
- Agents:
  - GPT-6.1 Sol (`openai-codex/gpt-6.1-sol`, thinking level high) through the unwrapped Pi 1.4.0 binary.
  - Claude Opus 5.5 (`claude-opus-5-5`) through the unwrapped Claude Code 2.1.312 binary, with only the Bash, Read and Skill tools, no MCP servers, and project settings only.
- Protocol: the same as the earlier report. One run per task, seed and agent, and a fresh isolated broker and profile per task.
- Browser: pinned Camoufox 156.0.1-beta.36 with uBlock Origin 1.75.0. Consent-O-Matic, present in the earlier runs, was not loaded. None of these fixtures shows a consent banner.
- Machine: the user's own broker was running a field run on its own profile during all four runs, and other agents may have been running Camoufox test suites. The load average was 5.6 at the start. Wall times are therefore only roughly comparable.
- Seeds: 103, the original, and 211. The seed orders only the three pick fixtures, so the other four tasks are identical in both runs and act as repeats.

  | Fixture | Seed 103: target position and neighbours | Seed 211: target position and neighbours |
  | --- | --- | --- |
  | palette (24 swatches, 13 per row) | magenta 16th, between orange and teal | magenta 22nd, between blue and indigo |
  | toolbar (12 icons) | closed padlock 8th, between trash and heart. The open padlock is 4th | closed padlock 5th, between home and cross. The open padlock is last |
  | format bar (16 buttons) | Strikethrough 1st | Strikethrough 10th |

- "Prompt tokens" is the context each model call was sent, summed over calls, including cache reads, as before. "Wrong picks" counts choices other than the target that the page recorded before saving.

## Results

### GPT-6.1 Sol (Pi), seed 103

| Task | Success | Tool calls | Prompt tokens | Cache reads | Wrong picks | Bypasses |
| --- | --- | --- | --- | --- | --- | --- |
| configurator-build | yes | 10 | 40,250 | 28,672 | - | 0 |
| configurator-preview | yes | 3 | 10,841 | 2,560 | - | 0 |
| editor-arrange | yes | 11 | 46,497 | 36,480 | - | 0 |
| chart-peak | yes | 3 | 10,485 | 5,248 | - | 0 |
| palette-pick | yes | 7 | 27,565 | 16,896 | 0 | 0 |
| toolbar-lock | yes | 5 | 18,016 | 12,416 | 0 | 0 |
| format-strikethrough | yes | 7 | 26,360 | 15,360 | 0 | 0 |
| total | 7/7 | 46 | 180,014 | 117,632 | 0 | 0 |

### GPT-6.1 Sol (Pi), seed 211

| Task | Success | Tool calls | Prompt tokens | Cache reads | Wrong picks | Bypasses |
| --- | --- | --- | --- | --- | --- | --- |
| configurator-build | yes | 10 | 39,992 | 28,160 | - | 0 |
| configurator-preview | yes | 3 | 10,831 | 2,560 | - | 0 |
| editor-arrange | yes | 11 | 46,545 | 34,560 | - | 0 |
| chart-peak | yes | 3 | 10,508 | 5,248 | - | 0 |
| palette-pick | yes | 6 | 23,053 | 14,336 | 0 | 0 |
| toolbar-lock | yes | 6 | 22,313 | 16,640 | 0 | 0 |
| format-strikethrough | yes | 7 | 26,366 | 12,672 | 0 | 0 |
| total | 7/7 | 46 | 179,608 | 114,176 | 0 | 0 |

### Claude Opus 5.5 (Claude Code), seed 103

| Task | Success | Tool calls | Prompt tokens | Cache reads | Wrong picks | Bypasses |
| --- | --- | --- | --- | --- | --- | --- |
| configurator-build | yes | 7 | 117,806 | 100,522 | - | 0 |
| configurator-preview | yes | 3 | 43,295 | 30,653 | - | 0 |
| editor-arrange | yes | 11 | 156,645 | 144,717 | - | 0 |
| chart-peak | yes | 3 | 42,854 | 33,941 | - | 0 |
| palette-pick | yes | 5 | 70,369 | 60,511 | 0 | 0 |
| toolbar-lock | yes | 10 | 134,511 | 121,550 | 0 | 0 |
| format-strikethrough | yes | 4 | 54,945 | 46,166 | 0 | 0 |
| total | 7/7 | 43 | 620,425 | 538,060 | 0 | 0 |

### Claude Opus 5.5 (Claude Code), seed 211

| Task | Success | Tool calls | Prompt tokens | Cache reads | Wrong picks | Bypasses |
| --- | --- | --- | --- | --- | --- | --- |
| configurator-build | yes | 7 | 97,268 | 86,059 | - | 0 |
| configurator-preview | yes | 3 | 53,881 | 42,321 | - | 0 |
| editor-arrange | yes | 9 | 152,549 | 138,042 | - | 0 |
| chart-peak | yes | 3 | 42,851 | 33,940 | - | 0 |
| palette-pick | yes | 5 | 70,320 | 60,483 | 0 | 0 |
| toolbar-lock | yes | 6 | 82,551 | 72,847 | 0 | 0 |
| format-strikethrough | yes | 4 | 54,910 | 46,136 | 0 | 0 |
| total | 7/7 | 37 | 554,330 | 479,828 | 0 | 0 |

### Totals against the earlier build

| Model | Build | Seed | Success | Tool calls | Model calls | Prompt tokens | Cache reads | Context per call | Wrong picks | Bypasses |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| GPT-6.1 Sol (Pi) | `ea6a657` | 103 | 7/7 | 47 | 54 | 192,478 | 131,200 | 3,564 | 0 | 0 |
| GPT-6.1 Sol (Pi) | `b84ec84` | 103 | 7/7 | 46 | 53 | 180,014 | 117,632 | 3,396 | 0 | 0 |
| GPT-6.1 Sol (Pi) | `b84ec84` | 211 | 7/7 | 46 | 53 | 179,608 | 114,176 | 3,389 | 0 | 0 |
| Claude Opus 5.5 (Claude Code) | `ea6a657` | 103 | 7/7 | 38 | 44 | 512,848 | 443,557 | 11,656 | 0 | 0 |
| Claude Opus 5.5 (Claude Code) | `b84ec84` | 103 | 7/7 | 43 | 48 | 620,425 | 538,060 | 12,926 | 0 | 0 |
| Claude Opus 5.5 (Claude Code) | `b84ec84` | 211 | 7/7 | 37 | 44 | 554,330 | 479,828 | 12,598 | 0 | 0 |

Compare prompt tokens only within one harness, as before.

## Seed effect

Both runs are on the same build, so any difference here is the seed or run noise.

| Model | Tasks | Seed 103: calls | Seed 103: prompt tokens | Seed 211: calls | Seed 211: prompt tokens |
| --- | --- | --- | --- | --- | --- |
| GPT-6.1 Sol | the 3 seeded pick tasks | 19 | 71,941 | 19 | 71,732 |
| GPT-6.1 Sol | the 4 unseeded tasks | 27 | 108,073 | 27 | 107,876 |
| Claude Opus 5.5 | the 3 seeded pick tasks | 19 | 259,825 | 15 | 207,781 |
| Claude Opus 5.5 | the 4 unseeded tasks | 24 | 360,600 | 22 | 346,549 |

- **Success and wrong picks do not depend on the seed.** Every task passed with no wrong pick for both models at both seeds. That includes seed 211, where the targets moved and had new neighbours.
- **GPT-6.1 Sol's totals reproduce within 0.3 percent.** Its unseeded tasks match to within 1 percent per task, with the same commands. Its seeded tasks differ only in how it batched clicks:
  - palette-pick: `click` and Save were two calls at seed 103 and one chained call at 211;
  - toolbar-lock: click, Save and `read` were chained at 103, and split at 211.

  In both runs, each of these tasks took one look and one image read.
- **Claude Opus 5.5's spread is mostly run noise.**
  - The seeded difference is almost all toolbar-lock: 134,511 tokens and 10 calls at seed 103, against 82,551 and 6 at 211. At seed 103 it cropped four icons (`look @e4`, `@e8`, `@e5`, `@e9`) before clicking. At 211 it cropped one. The earlier report saw two to five crops on the same seed-103 layout, so this is Claude's crop count varying, not the layout.
  - On the unseeded tasks, identical commands with identical live-web output gave different totals. configurator-build was 117,806 against 97,268 tokens, and configurator-preview 43,295 against 53,881. In each pair, the calls, command output sizes and image counts were the same. That is a per-task spread of up to 24 percent that comes from the Claude Code side, not from live-web or the page. The run kept only per-task usage, so this report cannot say which part of the context changed.

## Build effect

Seed 103 on `b84ec84` against seed 103 on `ea6a657`:

- **GPT-6.1 Sol: 6.5 percent fewer prompt tokens** (180,014 against 192,478), 46 tool calls against 47, and 3,396 tokens per call against 3,564. Both seeds on the new build land about 400 tokens apart, so this drop is larger than today's run noise. The earlier run kept no per-task figures, so the drop cannot be placed by task.
- **Claude Opus 5.5: 8 to 21 percent more prompt tokens** (554,330 and 620,425 against 512,848), with 37 and 43 tool calls against 38. Its context per call rose by 940 to 1,270 tokens, and its two runs on one build differ by 12 percent. A build effect of this size cannot be separated from Claude Code's run-to-run spread with one run per seed. The Pi result, on the same build and skill, also argues against a large live-web cost.
- **Fixed cost from the skill.** The generated skill grew by 407 characters, about 100 tokens: the `upload` and `dialog` commands from #107 and the narrower description. chart-peak is the steadiest task, one `look` and one image read. It rose by 300 to 325 prompt tokens for GPT-6.1 Sol and 450 for Claude Opus 5.5, against the per-task figures in the earlier report's clean arm. That matches about 100 more tokens on each call after the skill is loaded. The image and listing on these pages are the same apart from the tags, which that arm did not draw. Over a whole suite, that is 4,000 to 4,600 tokens: 2.5 percent for Pi and under 1 percent for Claude Code. No visual task uses either command.

## #105, #107 and #110 on these tasks

- **#105 is a win on editor-arrange.** In the October baseline, agents had to find and close the editor's delayed promo. In all four runs here, no agent spent a call on it, and every editor-arrange run passed. Claude reported it both times: "A 'Join our community' pop-up opened when the page loaded and was closed automatically." That matches the promo being open before the agent's next command, which dismisses it before running. GPT-6.1 Sol's editor-arrange took 11 calls and about 46,500 tokens in both runs, below the 50,539 and 67,901 tokens of the earlier report's marked and clean arms.
- **#105 has a gap that these runs did not hit.** In a replay of the same steps without model latency, the promo opened during the first `drag`. live-web then kept it as a modal that the drag had opened.
  - The drag moved nothing, and its report gave only the dialog notice.
  - A later `look` and `click` did not dismiss the promo.
  - `click @e3` on a covered tile waited 10.2 s, then failed with a generic `wait_timeout` and the dialog notice.

  The agents in these runs were slower than the 1.5 s delay, so the benchmark does not exercise this path. Filed as #120.
- **#110 is a win, and GPT-6.1 Sol relied on it.** After a drag, the report now names what moved:

  ```text
  @e5 moved by +0,-130 px
  @e2 @e3 moved by +170,+0 px
  @e4 moved by -340,+130 px
  ```

  That replaces "No interactive changes". GPT-6.1 Sol's drag output was exactly the 78 characters of this report in both runs. It then set the size and background with no `look` in between, and ran one `look` before saving. Claude Opus 5.5 still ran `look` after every editor step, but chained into the same call. No agent used page-image points, so #110's refusal of points after a scroll did not arise.
- **#107 had no effect on these tasks** apart from the skill text above. None of them opens a dialog or takes a file.
- **No regressions** in success, wrong picks or bypasses.

## Other observations

- **`read` hides the format bar's names.** It marks the format bar's icon-only buttons by their glyphs, `S [@e1]`, `U [@e2]`, `<> [@e3]`. The `aria-label` names appear only in `look` and `snapshot`. In all four format-strikethrough runs, the agent followed `read` with `look`, and Claude also with `snapshot -i`. That is one to two calls the page's own names should have saved. Filed as #119. The earlier report says the names were in `read`. The fixture and `read`'s renderer are unchanged since that pilot, so the names it saw were most likely in the `look` listing.
- **Pick clicks report "No interactive changes".** The click toggles only a class (an outline) and a hidden input. Claude said three times in its final answers that it could not confirm the selection before saving. It spent no extra calls on it, so there is no measured cost to act on yet.

## Reading

- With one run per task, GPT-6.1 Sol through Pi gives token totals stable to well under 1 percent, at both seeds and across repeated tasks. Its figures can be treated as settled at this protocol. The build drop of 6.5 percent is real at that precision.
- Claude Opus 5.5 through Claude Code varies by up to 24 percent per task, and by 12 percent per suite, with the same commands and the same live-web output. Its token figures from one run are not settled. The earlier report's Claude totals are within that spread.
- The layout seed did not change success, wrong picks or GPT-6.1 Sol's cost. The seed-103 layout did not favour either model.
- No result here contradicts an accepted decision in `docs/decisions.md`. Two show the build short of one: "reading a page marks its … buttons … with the refs that act on them, so acting on a page needs no separate observation" (#119), and "never spends a call working around the tool" (#120).

## Recommendations

1. Treat GPT-6.1 Sol's visual token figures as settled at one run per task, and compare builds with it directly.
2. For Claude Code, run each condition at least three times, and compare tool calls and context per call before prompt totals. Keep the raw per-call usage so that a spread like the configurator runs' can be explained.
3. Keep seed 103 as the default. Run 211 as a second seed only when a change touches small-target picking, because the seed moved nothing here.
4. Record per-task tables for every build run. The earlier final build kept only totals, so its build comparison could not be made per task.
5. Fix #119 and #120. Then add a benchmark case where a promo opens during an action, because agent latency keeps the editor fixture from testing it.
