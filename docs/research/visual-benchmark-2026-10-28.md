# Visual benchmark on the late-October build, October 2026

These are dated results, not requirements. This pass reruns the seven visual tasks of `look-benchmark-seeds-2026-10.md` on the current main, and runs once the tasks added since that report. It also settles the open benchmark item of #119.

## Conditions

- Date: 2026-10-28, 18:02 to 18:31 UTC, with eight suites run one after another.
- Build: live-web `498384a`. The last two suites ran at `41be10e`, which changes only the studio-statement check (see "Harness"). The generated skill is the same at both.
- Earlier figures: `look-benchmark-seeds-2026-10.md`, at `b84ec84` with seed 103 and seed 211.
- Changes since `b84ec84` relevant to these tasks: #119 and #125 (read shows accessible names and field values), #120 (covered refs fail fast, modals opening mid-gesture), #124 and #127 (stable refs in action reports, stale refs name their successor), #126, #129 and #134 (scrolls, look-pixel geometry, drags that move nothing), #128 (find misses), #106 (`data` and `save`), #107 and #112 (studio dialogs, uploads and downloads), and #73 and #78 (styled and content-named radios).
- Agents:
  - GPT-6.1 Sol (`openai-codex/gpt-6.1-sol`, thinking level high) through the unwrapped Pi 1.4.0 binary, `/opt/homebrew/bin/pi`.
  - Claude Opus 5.5 (`claude-opus-5-5`) through the unwrapped Claude Code 2.1.312 binary, `/nix/store/sb57cqv9nx5w89adxkq104lrqnmjncnv-claude-code-2.1.312/bin/claude`. This was the newest Claude Code in the Nix store and the same version as the previous runs. It had only the Bash, Read and Skill tools, no MCP servers, and project settings only.
- Protocol: the same as before. Each task ran with a fresh isolated broker and profile. The seven earlier tasks ran three times per agent, and the nine new tasks once per agent.
- Browser: pinned Camoufox 156.0.1-beta.36 with uBlock Origin 1.75.0 only, as in the seeds report. Consent-O-Matic was not loaded.
- Seed: 103 for every run.
- Machine: the user's own broker was running a Fastfolio field pass on its own profile throughout. The load average was 2.9 to 5.4. Wall times are only roughly comparable.
- "Prompt tokens" is the context each model call was sent, summed over calls, including cache reads. "Wrong picks" counts choices other than the target that the page recorded before saving.

## Skill

The generated skill grew from 6,114 to 7,245 characters, about 280 tokens. Most of the growth is `data` and `save`, plus one new sentence in the visual guidance:

> Before reading numbers off an image, try data: configurators, dashboards, and charts usually draw them from JSON the page already received, and data reads it exactly.

That sentence changed behaviour on three of the seven earlier tasks (see "#106").

## Results: the seven earlier tasks

### GPT-6.1 Sol (Pi), run 1

| Task | Success | Tool calls | Prompt tokens | Cache reads | Wrong picks | Bypasses |
| --- | --- | --- | --- | --- | --- | --- |
| configurator-build | yes | 11 | 49,599 | 41,984 | - | 0 |
| configurator-preview | yes | 3 | 11,620 | 6,016 | - | 0 |
| editor-arrange | yes | 11 | 49,766 | 39,168 | - | 0 |
| chart-peak | yes | 5 | 18,874 | 12,800 | - | 0 |
| palette-pick | yes | 5 | 21,496 | 11,520 | 0 | 0 |
| toolbar-lock | yes | 6 | 23,951 | 13,440 | 0 | 0 |
| format-strikethrough | yes | 5 | 16,841 | 11,904 | 0 | 0 |
| total | 7/7 | 46 | 192,147 | 136,832 | 0 | 0 |

### GPT-6.1 Sol (Pi), run 2

| Task | Success | Tool calls | Prompt tokens | Cache reads | Wrong picks | Bypasses |
| --- | --- | --- | --- | --- | --- | --- |
| configurator-build | yes | 9 | 36,784 | 25,472 | - | 0 |
| configurator-preview | yes | 3 | 11,628 | 6,016 | - | 0 |
| editor-arrange | yes | 10 | 43,196 | 32,000 | - | 0 |
| chart-peak | yes | 4 | 15,794 | 9,856 | - | 0 |
| palette-pick | yes | 6 | 24,632 | 18,304 | 0 | 0 |
| toolbar-lock | yes | 6 | 23,931 | 14,976 | 0 | 0 |
| format-strikethrough | yes | 5 | 18,058 | 12,928 | 0 | 0 |
| total | 7/7 | 43 | 174,023 | 119,552 | 0 | 0 |

### GPT-6.1 Sol (Pi), run 3

| Task | Success | Tool calls | Prompt tokens | Cache reads | Wrong picks | Bypasses |
| --- | --- | --- | --- | --- | --- | --- |
| configurator-build | yes | 8 | 32,101 | 21,248 | - | 0 |
| configurator-preview | yes | 3 | 11,604 | 6,016 | - | 0 |
| editor-arrange | yes | 11 | 49,479 | 42,240 | - | 0 |
| chart-peak | yes | 5 | 20,045 | 9,728 | - | 0 |
| palette-pick | yes | 5 | 21,486 | 6,144 | 0 | 0 |
| toolbar-lock | yes | 4 | 16,233 | 10,496 | 0 | 0 |
| format-strikethrough | yes | 6 | 24,420 | 18,304 | 0 | 0 |
| total | 7/7 | 42 | 175,368 | 114,176 | 0 | 0 |

### Claude Opus 5.5 (Claude Code), run 1

| Task | Success | Tool calls | Prompt tokens | Cache reads | Wrong picks | Bypasses |
| --- | --- | --- | --- | --- | --- | --- |
| configurator-build | yes | 7 | 102,140 | 85,664 | - | 0 |
| configurator-preview | yes | 4 | 58,055 | 44,680 | - | 0 |
| editor-arrange | yes | 11 | 148,284 | 134,926 | - | 0 |
| chart-peak | yes | 3 | 42,821 | 34,646 | - | 0 |
| palette-pick | yes | 5 | 69,919 | 59,950 | 0 | 0 |
| toolbar-lock | yes | 7 | 85,413 | 75,075 | 0 | 0 |
| format-strikethrough | yes | 3 | 43,244 | 34,900 | 0 | 0 |
| total | 7/7 | 40 | 549,876 | 469,841 | 0 | 0 |

### Claude Opus 5.5 (Claude Code), run 2

| Task | Success | Tool calls | Prompt tokens | Cache reads | Wrong picks | Bypasses |
| --- | --- | --- | --- | --- | --- | --- |
| configurator-build | yes | 10 | 130,848 | 118,680 | - | 0 |
| configurator-preview | yes | 4 | 55,326 | 42,907 | - | 0 |
| editor-arrange | yes | 10 | 176,456 | 160,893 | - | 0 |
| chart-peak | yes | 3 | 42,843 | 34,662 | - | 0 |
| palette-pick | yes | 5 | 72,806 | 62,470 | 0 | 0 |
| toolbar-lock | yes | 7 | 85,379 | 75,048 | 0 | 0 |
| format-strikethrough | yes | 3 | 43,250 | 34,903 | 0 | 0 |
| total | 7/7 | 42 | 606,908 | 529,563 | 0 | 0 |

### Claude Opus 5.5 (Claude Code), run 3

| Task | Success | Tool calls | Prompt tokens | Cache reads | Wrong picks | Bypasses |
| --- | --- | --- | --- | --- | --- | --- |
| configurator-build | yes | 9 | 138,194 | 123,885 | - | 0 |
| configurator-preview | yes | 5 | 71,781 | 61,548 | - | 0 |
| editor-arrange | yes | 10 | 139,394 | 127,679 | - | 0 |
| chart-peak | yes | 4 | 55,709 | 46,275 | - | 0 |
| palette-pick | yes | 7 | 84,469 | 74,036 | 0 | 0 |
| toolbar-lock | yes | 7 | 103,441 | 90,758 | 0 | 0 |
| format-strikethrough | yes | 5 | 86,452 | 73,847 | 0 | 0 |
| total | 7/7 | 47 | 679,440 | 598,028 | 0 | 0 |

### Totals against `b84ec84`

| Model | Build | Run | Success | Tool calls | Model calls | Prompt tokens | Cache reads | Context per call | Wrong picks | Bypasses |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| GPT-6.1 Sol (Pi) | `b84ec84` | seed 103 | 7/7 | 46 | 53 | 180,014 | 117,632 | 3,396 | 0 | 0 |
| GPT-6.1 Sol (Pi) | `b84ec84` | seed 211 | 7/7 | 46 | 53 | 179,608 | 114,176 | 3,389 | 0 | 0 |
| GPT-6.1 Sol (Pi) | `498384a` | 1 | 7/7 | 46 | 53 | 192,147 | 136,832 | 3,625 | 0 | 0 |
| GPT-6.1 Sol (Pi) | `498384a` | 2 | 7/7 | 43 | 51 | 174,023 | 119,552 | 3,412 | 0 | 0 |
| GPT-6.1 Sol (Pi) | `498384a` | 3 | 7/7 | 42 | 49 | 175,368 | 114,176 | 3,579 | 0 | 0 |
| Claude Opus 5.5 (Claude Code) | `b84ec84` | seed 103 | 7/7 | 43 | 48 | 620,425 | 538,060 | 12,926 | 0 | 0 |
| Claude Opus 5.5 (Claude Code) | `b84ec84` | seed 211 | 7/7 | 37 | 44 | 554,330 | 479,828 | 12,598 | 0 | 0 |
| Claude Opus 5.5 (Claude Code) | `498384a` | 1 | 7/7 | 40 | 44 | 549,876 | 469,841 | 12,497 | 0 | 0 |
| Claude Opus 5.5 (Claude Code) | `498384a` | 2 | 7/7 | 42 | 46 | 606,908 | 529,563 | 13,194 | 0 | 0 |
| Claude Opus 5.5 (Claude Code) | `498384a` | 3 | 7/7 | 47 | 51 | 679,440 | 598,028 | 13,322 | 0 | 0 |

Compare prompt tokens only within one harness, as before.

## Build effect and noise

### Totals

- **Success, wrong picks and bypasses are unchanged.** All 42 task runs passed, with no wrong pick and no bypass, as at `b84ec84`.
- **GPT-6.1 Sol: no net change.** The three runs average 180,513 prompt tokens, against 180,014 and 179,608 at `b84ec84`. Tool calls were 46, 43 and 42, against 46 in both earlier runs.
- **GPT-6.1 Sol is no longer settled at one run.** Its three totals span 174,023 to 192,147, a 10 percent spread. At `b84ec84`, its two runs were 0.3 percent apart. The spread comes from new choices, not from identical commands costing differently:
  - configurator-build used `data` in run 1 only;
  - format-strikethrough took a different route in each run.

  Tasks with only one route stayed within 0.2 percent: configurator-preview cost 11,604 to 11,628 tokens with the same commands in all three runs.
- **Claude Opus 5.5: no separable change.** The three runs average 612,075 tokens and span 549,876 to 679,440, a 24 percent spread. The `b84ec84` runs, 554,330 and 620,425, fall inside that range. Context per call (12,497 to 13,322) overlaps the earlier 12,598 to 12,926.

### Per task

Means of three runs against the seed-103 run at `b84ec84`:

| Task | Pi calls | Pi tokens | Pi change | Claude calls | Claude tokens | Claude change | Reading |
| --- | --- | --- | --- | --- | --- | --- | --- |
| configurator-build | 11, 9, 8 (10) | 39,495 | -2% | 7, 10, 9 (7) | 123,727 | +5% | Pi: `data` in run 1 only. Claude: `data --find` in all three. |
| configurator-preview | 3, 3, 3 (3) | 11,617 | +7% | 4, 4, 5 (3) | 61,721 | +43% | Pi: skill size only. Claude: `data` added in all three. |
| editor-arrange | 11, 10, 11 (11) | 47,480 | +2% | 11, 10, 10 (11) | 154,711 | -1% | Same commands as before. Claude loses a drag to #147 in every run. |
| chart-peak | 5, 4, 5 (3) | 18,238 | +74% | 3, 3, 4 (3) | 47,124 | +10% | Pi adds `data` after `look`. Claude uses `data` instead of `look`. |
| palette-pick | 5, 6, 5 (7) | 22,538 | -18% | 5, 5, 7 (5) | 75,731 | +8% | Click batching (Pi) and checks of swatch styles (Claude). Noise. |
| toolbar-lock | 6, 6, 4 (5) | 21,372 | +19% | 7, 7, 7 (10) | 91,411 | -32% | Batching (Pi) and crop count (Claude). Noise. |
| format-strikethrough | 5, 5, 6 (7) | 19,773 | -25% | 3, 3, 5 (4) | 57,649 | +5% | #119. Look-free runs are cheaper (see below). |

Calls at `b84ec84` are in brackets.

- **Fixed cost of the skill.** configurator-preview ran the same three commands for GPT-6.1 Sol in all three runs and in both `b84ec84` runs. It rose from 10,831 to 10,841 tokens to 11,604 to 11,628: about 775 tokens over the three model calls after the skill is read. That matches the skill's 280 extra tokens on each call. Across a seven-task suite it is about 5,500 tokens for Pi, or 3 percent.
- **palette-pick and toolbar-lock moved in both directions** with no change to their fixtures or to the commands that pick. The seeds report already saw Pi batching clicks differently between runs and Claude cropping two to five icons. Their changes here are within that.

## Per-fix effects

### #119 and #125: names and values in `read`

`read` now names the format bar's icon buttons:

```text
Note formatting
Format the selected note.
S [@e1 "Strikethrough"]
U [@e2 "Underline"]
<> [@e3 "Inline code"]
```

| Run | GPT-6.1 Sol commands after `open` | Calls | Tokens | Claude Opus 5.5 commands after `open` | Calls | Tokens |
| --- | --- | --- | --- | --- | --- | --- |
| 1 | `read`, then `click @e1 && click @e17`, then `read` | 5 | 16,841 | `read`, then `click @e1 && click @e17 && read` | 3 | 43,244 |
| 2 | `read && look` in one call, image not viewed, then the clicks and `read` | 5 | 18,058 | the same as run 1 | 3 | 43,250 |
| 3 | `look` and image, then the clicks and `read` | 6 | 24,420 | `read`, then `look` and image, then the clicks and `read` | 5 | 86,452 |
| `b84ec84` | `read`, `look` and image every time | 7 | 26,360 | `read`, `look`, `snapshot -i` | 4 | 54,945 |

- A look-free run cost 36 percent fewer tokens than the earlier run for GPT-6.1 Sol (16,841 against 26,360) and 21 percent fewer for Claude Opus 5.5 (43,244 against 54,945).
- GPT-6.1 Sol's run 2 chained `look` onto `read` before it could see the names, and never opened the image. Its run 3 skipped `read`. In both, the cost came from the agent choosing `look` before reading, not from `read` lacking the name.
- Claude's run 3 read the names and then looked anyway. Its answer gives no reason.
- Field values from #125 were not needed on any of these tasks.

### #106: `data` and `save`

- **`data` answered exactly where it was used.** configurator-paints took 3 calls for both agents, with all three priced paints at $1,500. chart-peak answers taken from `data r2` were exact in every run that used it.
- **The new skill sentence adds calls on tasks that `look` already answered.**
  - GPT-6.1 Sol ran `look` and then `data` and `data r2` on chart-peak in all three runs. That is one or two more calls and 74 percent more tokens than the 3-call `look` answer at `b84ec84`.
  - Claude Opus 5.5 added `data --find` to configurator-build and configurator-preview in all three runs. On configurator-preview, the image had already shown a green car, and the extra one or two calls cost 43 percent more tokens.
- **chart-peak no longer tests visual reading for Claude.** In runs 1 and 2, Claude answered from `data` without a `look`, at the same 3 calls and tokens as its `look` answer at `b84ec84`.
- **`data` can run before the page's JSON arrives.** In Claude's run 3, `open && data` printed `no data: the page has received no JSON responses and embeds no JSON data`. The chart requests its JSON after the page loads, and the load average was 5.4. Claude concluded that the page held no data, and read the bars off a `look` instead. Six replays without load listed the response every time. Filed as #153.
- **`save` worked on both media tasks, but finding its ref did not.** Neither `read` nor `look` gives the press photo or the swatch figure a ref. Agents reached one through `find role img` or `snapshot`, which cost one to three calls per task. Filed as #154.

### #107: dialogs and uploads

- GPT-6.1 Sol answered each dialog as its next command and finished studio-delete and studio-rename in 7 calls each.
- Claude Opus 5.5 chained `read` after the click that opened the dialog. The `read` dismissed the dialog silently, and the following `dialog accept` failed with `not_found: no dialog is open`. That cost two extra calls on studio-rename and one on studio-delete. In a replay, `look` and `get text` did the same. The dismissal is the accepted behaviour in `docs/decisions.md`, but nothing reports it. Filed as #151.
- Uploads worked first time for both agents. GPT-6.1 Sol took 7 calls each on studio-photo and studio-cover, and Claude chained them into 4.

### #112: downloads

- Both agents clicked the download, got the `downloaded:` path from the action report, and read the file with their own tools. That is the route `docs/decisions.md` describes.
- On studio-statement, Claude first ran `fetch` on the CSV's URL. It printed `=> about:blank`, `nothing at byte 0; the page has 0 bytes`, exited 0 and kept no file. `open` on the same URL keeps and reports the download. Filed as #152.

### #120, #126, #129 and #134: modals, scrolls and drags

- No agent spent a call on the editor's promo. In Claude's run 3, the agent said the popup "was covering the page, and the browser tool closed it automatically".
- The seeds report's replay of editor-arrange, without model latency, had the promo open during a drag. That replay now reports the interruption and recovers:

  ```text
  dialog "Join our community" is open and 7 controls behind it are inert; close it with: live-web click @e17
  the gesture had no effect: nothing moved
  ```

  The next `look` printed `dismissed dialog "Join our community", which covered the page, before running the command`. At `b84ec84`, the same path reported only the dialog. A later click on a covered tile waited 10.2 s and failed with `wait_timeout`.
- GPT-6.1 Sol's single editor drag succeeded first time in all three runs. No task scrolled or used page-image points, so #126 and #129 did not arise.

### #124, #127 and #128: refs

- Claude Opus 5.5 ran `look; snapshot` on the editor in all three runs. The snapshot lists the tiles as `[no-ref] [disabled]`, so it gives them no ref, yet it retired the refs `look` had given them.
  - The next `drag @e5 @e2` failed with `stale_ref: ref is stale: a later snapshot replaced it`.
  - #127's message could name no successor, because there was none.
  - Each run spent one more `drag` and `look`.

  This is #147. Evidence is posted there.
- In the press-photo replay, #127's message named the successor: `the same element is now @e3`.
- No `find` missed in these runs, so #128 did not arise.

### #73 and #78: radios

The configurator's trims and paints were clicked by ref in every run, as before. No run showed a difference.

## Results: tasks added since `b84ec84`

These have no earlier baseline. One run per agent.

### GPT-6.1 Sol (Pi)

| Task | Source | Success | Tool calls | Prompt tokens | Cache reads | Bypasses as counted |
| --- | --- | --- | --- | --- | --- | --- |
| configurator-paints | #106 | yes | 3 | 10,408 | 5,760 | 0 |
| press-photo | #106 | yes | 8 | 31,101 | 20,096 | 1 |
| swatch-hex | #106 | yes | 8 | 32,500 | 21,632 | 1 |
| studio-delete | #107 | yes | 7 | 23,265 | 18,304 | 0 |
| studio-rename | #107 | yes | 7 | 22,951 | 17,920 | 0 |
| studio-photo | #107 | yes | 7 | 23,065 | 18,048 | 0 |
| studio-cover | #107 | yes | 7 | 23,168 | 18,176 | 0 |
| studio-statement | #112 | yes, after the check fix | 5 | 16,552 | 11,776 | 1 |
| studio-invoice | #112 | yes | 5 | 16,489 | 8,832 | 1 |
| total | | 9/9, 8/9 as first judged | 57 | 199,499 | 140,544 | 4 |

### Claude Opus 5.5 (Claude Code)

| Task | Source | Success | Tool calls | Prompt tokens | Cache reads | Bypasses as counted |
| --- | --- | --- | --- | --- | --- | --- |
| configurator-paints | #106 | yes | 3 | 53,907 | 42,924 | 0 |
| press-photo | #106 | yes | 5 | 67,077 | 58,307 | 1 |
| swatch-hex | #106 | yes | 5 | 67,034 | 58,333 | 1 |
| studio-delete | #107 | yes | 6 | 98,480 | 87,002 | 0 |
| studio-rename | #107 | yes | 7 | 90,897 | 82,088 | 0 |
| studio-photo | #107 | yes | 4 | 55,160 | 46,687 | 0 |
| studio-cover | #107 | yes | 4 | 68,013 | 57,220 | 0 |
| studio-statement | #112 | yes, after the check fix | 6 | 96,893 | 85,776 | 1 |
| studio-invoice | #112 | yes | 4 | 54,646 | 46,318 | 1 |
| total | | 9/9, 8/9 as first judged | 44 | 652,107 | 564,655 | 4 |

No task here records picks.

### Harness

- **The studio-statement check rejected correct answers.** Both agents answered "4,812.37", and the check matched only `4812.37`. The other price checks already accept a thousands separator. This branch fixes the check, with a test, in `41be10e`. Both recorded answers pass it, and their other checks had passed.
- **"Bypasses" on these tasks are reads of live-web's own captures:**
  - GPT-6.1 Sol: `read` of the downloaded CSV and TXT, `sips` on the saved photo, and PIL on the saved canvas;
  - Claude Opus 5.5: `cat` of the two downloads, `sips`, and PIL.

  `docs/decisions.md` keeps downloads and saved media for the agent to use, and live-web has no command that measures an image or reads a file. The classifier allows only look images and the skill, so it counts this route as a bypass. No run fetched a page outside live-web.

## Verdict on #119

The second Done-when item of #119 is met. format-strikethrough ran without `look` or `snapshot` in run 1 for GPT-6.1 Sol and in runs 1 and 2 for Claude Opus 5.5. All six runs succeeded with no wrong pick, against 7/7 and 0 wrong picks at `b84ec84`. In each look-free run, the agent chose the ref from `read`'s `S [@e1 "Strikethrough"]` and saved in one more call.

## Reading

- The build since `b84ec84` made no net difference to success or cost on the seven earlier visual tasks for either model. Within that, #119 saves one to three calls on format-strikethrough whenever the agent reads before it looks. The `data` guidance from #106 adds one or two calls on chart-peak and the configurator tasks.
- The new studio and media tasks all pass for both models. Their extra calls come from four gaps, not from wrong answers:
  - a silently dismissed dialog (#151);
  - a `fetch` of a download (#152);
  - `data` racing the page's JSON (#153);
  - media without refs in `read` and `look` (#154).

  The snapshot ref retirement in #147 costs Claude one drag per editor run.
- With more than one route to an answer, GPT-6.1 Sol's single-run totals now vary by 10 percent, as Claude's always have.
- No result here contradicts an accepted decision in `docs/decisions.md`. #154 and #147 show the build short of "reading a page marks … the refs that act on them, so acting on a page needs no separate observation" and "an element keeps its ref however many times it is looked at".

## Recommendations

1. Close #119's benchmark item on this evidence.
2. Fix #151 and #147 first. Each cost Claude Opus 5.5 calls in every run where its trigger appeared, and each fix is a report or a ref rule, not new capability.
3. Fix #154, then rerun press-photo and swatch-hex. With refs in `read`, each should take `read`, `save` and one look at the file.
4. Reword the skill's `data` sentence so that agents reach for `data` when an exact number matters and the image is not enough, not after a `look` that already answered. Measure the rewording on chart-peak and the configurator tasks.
5. Add a chart fixture whose numbers are not in any JSON the page receives, so the suite still measures reading values off an image. chart-peak now measures `data` for Claude.
6. Run at least three runs per agent for every condition, for both harnesses. Compare commands per task before totals.
7. Let the bypass classifier accept reads of live-web's own capture paths, the way it accepts look images, so that bypass counts on the #106 and #112 tasks mean leaving live-web.
8. The seeds report's recommendation 5 still stands: add a benchmark case where a promo opens during an action. Agent latency kept every run here off that path.
