# Visual benchmark after the October follow-ups, October 2026

These are dated results, not requirements. This pass measures the build after the fixes that `visual-benchmark-2026-10-28.md` asked for. It reruns that report's tasks and two new ones, and checks its predictions. It also carries out that report's recommendations 4, 5, 7 and 8: the `data` wording, an image-only chart, the bypass classifier, and a promo that opens during an action.

## Conditions

- Date: 2026-10-29, 04:13 to 04:52 UTC, with fourteen suites run one after another.
- Build: live-web `827f25e`. That is main at `3bc6644` plus the four benchmark commits on this branch. The skill was generated from that tree. The branch was later rebased onto `3ccaddd`, which adds only a research report.
- Earlier figures: `visual-benchmark-2026-10-28.md`, at `498384a` with seed 103, three runs per agent.
- Changes since `498384a` that bear on these tasks:
  - #147: kept refs;
  - #151: dialog dismissal is reported;
  - #154: media refs in `read` and `look`;
  - #152: `fetch` keeps downloads;
  - #153: `data` waits for JSON still loading;
  - #144, #145 and #146: modals with no close control, hover reveals, and refused drags;
  - #148: repeated names;
  - #169: cached media for `save`;
  - #172: nested dialogs.
- Changes on this branch:
  - The skill's `data` sentence (see "Skill").
  - Two new tasks: `chart-signups` and `editor-promo-drag` (see "New tasks").
  - The bypass classifier now accepts reads of live-web's own downloads, saved media and captures, as it accepts look images.
- Agents:
  - GPT-6.1 Sol (`openai-codex/gpt-6.1-sol`, thinking level high) through the unwrapped Pi 1.4.0 binary, `/opt/homebrew/bin/pi`.
  - Claude Opus 5.5 (`claude-opus-5-5`) through the unwrapped Claude Code 2.1.312 binary, `/nix/store/sb57cqv9nx5w89adxkq104lrqnmjncnv-claude-code-2.1.312/bin/claude`. This was the newest Claude Code in the Nix store and the same version as the previous pass. It had only the Bash, Read and Skill tools, no MCP servers, and project settings only.
- Protocol: as before. Each task ran with a fresh isolated broker and profile. Each agent ran the seven earlier visual tasks and the two new ones three times, and the nine #106, #107 and #112 tasks once. A control arm ran five tasks three times per agent with the old `data` sentence (see "Wording change").
- Browser: pinned Camoufox 156.0.1-beta.36 with uBlock Origin 1.75.0 only.
- Seed: 103 for every run.
- Machine: another agent was running pinned-Camoufox suites for #176 throughout. The load average was 1.7 to 4.2 during the main runs, and rose to 12.6 during the last control suites. Wall times are only roughly comparable.
- "Prompt tokens" is the context each model call was sent, summed over calls, including cache reads. "Wrong picks" counts choices other than the target that the page recorded before saving.

## Skill

At `498384a`, the visual paragraph said:

> Before reading numbers off an image, try data: configurators, dashboards, and charts usually draw them from JSON the page already received, and data reads it exactly.

It now says:

> When an exact number matters and the image does not show it, run data: charts and configurators often draw from JSON the page received. Skip data when the image already answered.

The generated skill is 7,303 characters, against 7,291 with the old sentence on the same build. The rest of the growth since `498384a`'s 7,245 characters is #154's longer `read` summary.

## New tasks

- **chart-signups** (recommendation 5). The page draws seven daily sign-up counts on a canvas, with each value printed above its bar. The counts arrive as big-endian integers in an `application/octet-stream` response, so no JSON the page receives and no embedded data holds them. `data` prints `no data: the page has received no JSON responses and embeds no JSON data`. The lowest bar, Thursday at 274, is 7 sign-ups below Sunday's.
- **editor-promo-drag** (recommendation 8, and recommendation 5 of the seeds report). The editor at `/layout` opens its "Join our community" promo on the first pointer move of a drag, not on a timer. The first drag therefore always meets the promo, whatever the agent's latency. The task asks for Contact to be moved first and the layout saved.

## Results: the seven earlier tasks and the two new ones

### GPT-6.1 Sol (Pi), run 1

| Task | Success | Tool calls | Prompt tokens | Cache reads | Wrong picks | Bypasses |
| --- | --- | --- | --- | --- | --- | --- |
| configurator-build | yes | 9 | 39,384 | 32,768 | - | 0 |
| configurator-preview | yes | 3 | 11,640 | 6,016 | - | 0 |
| editor-arrange | yes | 11 | 49,691 | 35,200 | - | 0 |
| chart-peak | yes | 3 | 11,330 | 5,760 | - | 0 |
| palette-pick | yes | 5 | 21,574 | 14,848 | 0 | 0 |
| toolbar-lock | yes | 4 | 16,246 | 10,496 | 0 | 0 |
| format-strikethrough | yes | 6 | 24,457 | 18,304 | 0 | 0 |
| chart-signups | yes | 4 | 14,428 | 8,832 | - | 0 |
| editor-promo-drag | yes | 11 | 47,539 | 35,968 | - | 0 |
| total | 9/9 | 56 | 236,289 | 168,192 | 0 | 0 |

### GPT-6.1 Sol (Pi), run 2

| Task | Success | Tool calls | Prompt tokens | Cache reads | Wrong picks | Bypasses |
| --- | --- | --- | --- | --- | --- | --- |
| configurator-build | yes | 9 | 39,469 | 32,896 | - | 0 |
| configurator-preview | yes | 3 | 11,651 | 6,016 | - | 0 |
| editor-arrange | yes | 7 | 31,782 | 19,712 | - | 0 |
| chart-peak | yes | 4 | 14,405 | 5,760 | - | 0 |
| palette-pick | yes | 5 | 21,578 | 10,496 | 0 | 0 |
| toolbar-lock | yes | 5 | 19,420 | 10,368 | 0 | 0 |
| format-strikethrough | yes | 5 | 16,890 | 12,032 | 0 | 0 |
| chart-signups | yes | 4 | 14,446 | 8,832 | - | 0 |
| editor-promo-drag | yes | 10 | 42,734 | 31,360 | - | 0 |
| total | 9/9 | 52 | 212,375 | 137,472 | 0 | 0 |

### GPT-6.1 Sol (Pi), run 3

| Task | Success | Tool calls | Prompt tokens | Cache reads | Wrong picks | Bypasses |
| --- | --- | --- | --- | --- | --- | --- |
| configurator-build | yes | 7 | 28,710 | 22,144 | - | 0 |
| configurator-preview | yes | 3 | 11,658 | 6,016 | - | 0 |
| editor-arrange | yes | 11 | 49,717 | 42,752 | - | 0 |
| chart-peak | yes | 3 | 11,342 | 5,760 | - | 0 |
| palette-pick | yes | 5 | 21,575 | 10,496 | 0 | 0 |
| toolbar-lock | yes | 6 | 24,016 | 14,592 | 0 | 0 |
| format-strikethrough | yes | 7 | 29,234 | 22,528 | 0 | 0 |
| chart-signups | yes | 4 | 14,444 | 5,888 | - | 0 |
| editor-promo-drag | yes | 11 | 47,694 | 40,832 | - | 0 |
| total | 9/9 | 57 | 238,390 | 171,008 | 0 | 0 |

### Claude Opus 5.5 (Claude Code), run 1

| Task | Success | Tool calls | Prompt tokens | Cache reads | Wrong picks | Bypasses |
| --- | --- | --- | --- | --- | --- | --- |
| configurator-build | yes | 8 | 137,157 | 119,296 | - | 0 |
| configurator-preview | yes | 3 | 44,423 | 34,919 | - | 0 |
| editor-arrange | yes | 9 | 131,974 | 119,216 | - | 0 |
| chart-peak | yes | 3 | 44,043 | 34,728 | - | 0 |
| palette-pick | yes | 5 | 72,396 | 62,109 | 0 | 0 |
| toolbar-lock | yes | 8 | 97,905 | 87,407 | 0 | 0 |
| format-strikethrough | yes | 3 | 43,275 | 34,920 | 0 | 0 |
| chart-signups | yes | 4 | 56,198 | 46,631 | - | 0 |
| editor-promo-drag | yes | 6 | 80,231 | 71,154 | - | 0 |
| total | 9/9 | 49 | 707,602 | 610,380 | 0 | 0 |

### Claude Opus 5.5 (Claude Code), run 2

| Task | Success | Tool calls | Prompt tokens | Cache reads | Wrong picks | Bypasses |
| --- | --- | --- | --- | --- | --- | --- |
| configurator-build | yes | 7 | 99,998 | 88,401 | - | 0 |
| configurator-preview | yes | 3 | 44,452 | 34,933 | - | 0 |
| editor-arrange | yes | 9 | 112,216 | 100,641 | - | 0 |
| chart-peak | yes | 3 | 44,302 | 34,902 | - | 0 |
| palette-pick | yes | 6 | 84,058 | 73,787 | 0 | 0 |
| toolbar-lock | yes | 7 | 85,499 | 75,148 | 0 | 0 |
| format-strikethrough | yes | 3 | 43,275 | 34,920 | 0 | 0 |
| chart-signups | yes | 4 | 55,784 | 46,320 | - | 0 |
| editor-promo-drag | yes | 6 | 80,789 | 71,439 | - | 0 |
| total | 9/9 | 48 | 650,373 | 560,491 | 0 | 0 |

### Claude Opus 5.5 (Claude Code), run 3

| Task | Success | Tool calls | Prompt tokens | Cache reads | Wrong picks | Bypasses |
| --- | --- | --- | --- | --- | --- | --- |
| configurator-build | yes | 7 | 100,002 | 88,399 | - | 0 |
| configurator-preview | yes | 3 | 44,444 | 34,926 | - | 0 |
| editor-arrange | yes | 10 | 131,963 | 119,115 | - | 0 |
| chart-peak | yes | 3 | 44,027 | 31,211 | - | 0 |
| palette-pick | yes | 4 | 58,281 | 48,505 | 0 | 0 |
| toolbar-lock | yes | 7 | 85,544 | 75,177 | 0 | 0 |
| format-strikethrough | yes | 4 | 58,243 | 48,340 | 0 | 0 |
| chart-signups | yes | 4 | 55,805 | 46,334 | - | 0 |
| editor-promo-drag | yes | 6 | 80,739 | 71,415 | - | 0 |
| total | 9/9 | 48 | 659,048 | 563,422 | 0 | 0 |

### Totals of the seven earlier tasks against `498384a`

| Model | Build | Run | Success | Tool calls | Model calls | Prompt tokens | Cache reads | Context per call | Wrong picks | Bypasses |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| GPT-6.1 Sol (Pi) | `498384a` | 1 | 7/7 | 46 | 53 | 192,147 | 136,832 | 3,625 | 0 | 0 |
| GPT-6.1 Sol (Pi) | `498384a` | 2 | 7/7 | 43 | 51 | 174,023 | 119,552 | 3,412 | 0 | 0 |
| GPT-6.1 Sol (Pi) | `498384a` | 3 | 7/7 | 42 | 49 | 175,368 | 114,176 | 3,579 | 0 | 0 |
| GPT-6.1 Sol (Pi) | `827f25e` | 1 | 7/7 | 41 | 48 | 174,322 | 123,392 | 3,632 | 0 | 0 |
| GPT-6.1 Sol (Pi) | `827f25e` | 2 | 7/7 | 38 | 45 | 155,195 | 97,280 | 3,449 | 0 | 0 |
| GPT-6.1 Sol (Pi) | `827f25e` | 3 | 7/7 | 42 | 49 | 176,252 | 124,288 | 3,597 | 0 | 0 |
| Claude Opus 5.5 (Claude Code) | `498384a` | 1 | 7/7 | 40 | 44 | 549,876 | 469,841 | 12,497 | 0 | 0 |
| Claude Opus 5.5 (Claude Code) | `498384a` | 2 | 7/7 | 42 | 46 | 606,908 | 529,563 | 13,194 | 0 | 0 |
| Claude Opus 5.5 (Claude Code) | `498384a` | 3 | 7/7 | 47 | 51 | 679,440 | 598,028 | 13,322 | 0 | 0 |
| Claude Opus 5.5 (Claude Code) | `827f25e` | 1 | 7/7 | 39 | 45 | 571,173 | 492,595 | 12,693 | 0 | 0 |
| Claude Opus 5.5 (Claude Code) | `827f25e` | 2 | 7/7 | 38 | 43 | 513,800 | 442,732 | 11,949 | 0 | 0 |
| Claude Opus 5.5 (Claude Code) | `827f25e` | 3 | 7/7 | 38 | 43 | 522,504 | 445,673 | 12,151 | 0 | 0 |

Compare prompt tokens only within one harness, as before.

## Comparison with `498384a`

### Per task

Means of three runs. Calls at `498384a` are in brackets.

| Task | Pi calls | Pi tokens | Pi change | Claude calls | Claude tokens | Claude change | Cause |
| --- | --- | --- | --- | --- | --- | --- | --- |
| configurator-build | 9, 9, 7 (11, 9, 8) | 35,854 | -9% | 8, 7, 7 (7, 10, 9) | 112,386 | -9% | Wording: no `data` in any run. |
| configurator-preview | 3, 3, 3 (3, 3, 3) | 11,650 | 0% | 3, 3, 3 (4, 4, 5) | 44,440 | -28% | Wording: Claude no longer adds `data` after the image. |
| editor-arrange | 11, 7, 11 (11, 10, 11) | 43,730 | -8% | 9, 9, 10 (11, 10, 10) | 125,384 | -19% | Claude: #147. Pi: chaining in run 2. |
| chart-peak | 3, 4, 3 (5, 4, 5) | 12,359 | -32% | 3, 3, 3 (3, 3, 4) | 44,124 | -6% | Wording: Pi drops `data` after `look`. Claude reads the image instead of `data`. |
| palette-pick | 5, 5, 5 (5, 6, 5) | 21,576 | -4% | 5, 6, 4 (5, 5, 7) | 71,578 | -5% | Noise. |
| toolbar-lock | 4, 5, 6 (6, 6, 4) | 19,894 | -7% | 8, 7, 7 (7, 7, 7) | 89,649 | -2% | Noise: batching (Pi) and crop count (Claude). |
| format-strikethrough | 6, 5, 7 (5, 5, 6) | 23,527 | +19% | 3, 3, 4 (3, 3, 5) | 48,264 | -16% | Noise: whether the agent runs `look` or `read` first. |

### Totals

- **Success, wrong picks and bypasses are unchanged.** All 54 task runs passed with no wrong pick and no bypass.
- **GPT-6.1 Sol: 7 percent fewer prompt tokens.** The three runs average 168,590 against 180,513. chart-peak and configurator-build account for about 9,500 tokens of the 11,900 difference, and both come from the wording change. Context per call (3,449 to 3,632) is unchanged.
- **Claude Opus 5.5: 12 percent fewer prompt tokens.** The three runs average 535,826 against 612,075.
  - editor-arrange (#147) saves about 29,000 tokens per run.
  - configurator-preview and configurator-build (wording) save about 17,000 and 11,000.
  - Context per call (11,949 to 12,693) is at the low end of the earlier 12,497 to 13,322.
- **The run-to-run spread is as before.** Pi's seven-task totals span 155,195 to 176,252, or 13 percent, because of chaining choices: editor-arrange took 7 calls in run 2 and 11 in the others. Claude's span 513,800 to 571,173, or 11 percent.

## Per-fix effects

### #147: kept refs

The prediction holds. Claude Opus 5.5 ran `look; snapshot` (or `snapshot -i`) on the editor in all three runs, as before. In every run, the following `drag @e5 @e2` moved the tile at once. At `498384a`, each such drag failed with `stale_ref`.

- editor-arrange: 9, 9 and 10 calls, against 11, 10 and 10.
- Tokens: 125,384 on average, against 154,711, or 19 percent fewer.

GPT-6.1 Sol never ran `snapshot` on the editor, so #147 did not change its route.

### #151: dialog dismissal reports

The prediction holds in part.

- **studio-delete, Claude: one call fewer.** It took 5 calls, against 6. Claude still chained `read` after the click that opened the confirm. The `read` now says what it did:

  ```text
  dialog open: confirm "Delete \"Untitled sketch\"? This cannot be undone."
  answer with live-web dialog accept or live-web dialog dismiss; any other command that uses the browser dismisses it
  …
  dismissed confirm "Delete \"Untitled sketch\"? This cannot be undone.", which was left unanswered, before running the command
  ```

  Claude recovered in one call, `click @e2; dialog accept && read`. At `498384a`, its `dialog accept` failed with `not_found` and it needed one more call. The remaining extra call comes from chaining an observation after a click that opens a dialog. The click report's warning reaches the agent only in the same output as the dismissal.
- **studio-rename, Claude: the same 7 calls, none lost.** Claude ran the click alone, then `dialog accept 'Harbor Atlas'`, then `read`, the save click and `read`. No dialog was dismissed and no command failed. The two calls lost at `498384a` are gone. The total is the same because this run chained nothing, so #151's report was not exercised here.
- GPT-6.1 Sol answered each dialog as its next command, as before: 7 calls on each task.

### #154: media refs in `read` and `look`

The prediction holds for press-photo and not quite for swatch-hex.

- **press-photo.** Both agents took the photo's ref from `read` and saved it at once.
  - GPT-6.1 Sol: `read`, `save @e1`, `sips` (5 calls with the skill read and `open`, against 8).
  - Claude Opus 5.5: `open && read`, `save @e1` with two `get attribute` checks, then `file` (4 calls, against 5).

  Neither needed a look, because the size comes from the saved file.
- **swatch-hex.** Both agents had the swatch's ref from `look` and ran `save @e1` with no `find` or `snapshot`. GPT-6.1 Sol took 7 calls, against 8, and Claude 5, against 5. Both still ran `data` after the look, which printed that the page has no JSON. Then they decoded the saved PNG with their own Python, GPT-6.1 Sol in two scripts. The new wording sends agents to `data` "when an exact number matters", and a hex colour reads as one.

### #152 and #153

Neither path arose. No agent ran `fetch` on a download, and every `data` call on a page with JSON listed that JSON. On studio-statement, Claude ran `get attribute @e1 href; click @e1` and read the kept CSV: 4 calls, against 6 when it tried `fetch` first.

### #144, #145, #146, #148, #169 and #172

None of these tasks reaches a modal with no close control, a hover toolbar, a refused drag, repeated names, cached media or nested dialogs. No effect was expected and none was seen.

## Wording change

To separate the wording from the build, a control arm ran the old sentence on this build. Both agents ran five tasks three times each. Only the skill text differed from the main runs. configurator-paints ran once per agent in the main arm.

| Task | Pi, new: calls | tokens | runs with `data` | Pi, old: calls | tokens | runs with `data` | Claude, new: calls | tokens | runs with `data` | Claude, old: calls | tokens | runs with `data` |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| configurator-build | 9, 9, 7 | 35,854 | 0/3 | 10, 9, 9 | 40,159 | 2/3 | 8, 7, 7 | 112,386 | 0/3 | 9, 9, 9 | 124,583 | 3/3 |
| configurator-preview | 3, 3, 3 | 11,650 | 0/3 | 3, 3, 3 | 11,819 | 0/3 | 3, 3, 3 | 44,440 | 0/3 | 4, 5, 5 | 67,049 | 3/3 |
| chart-peak | 3, 4, 3 | 12,359 | 0/3 | 5, 5, 5 | 20,396 | 3/3 | 3, 3, 3 | 44,124 | 0/3 | 3, 3, 3 | 42,885 | 3/3 |
| chart-signups | 4, 4, 4 | 14,439 | 0/3 | 5, 5, 5 | 19,022 | 3/3 | 4, 4, 4 | 55,929 | 3/3 | 4, 5, 4 | 59,783 | 3/3 |
| configurator-paints | 5 | 21,022 | 1/1 | 4, 4, 6 | 17,551 | 3/3 | 3 | 43,737 | 1/1 | 4, 3, 3 | 47,568 | 3/3 |

- **The old sentence on this build reproduces `498384a`.**
  - GPT-6.1 Sol ran `look` and then `data` and `data r3` on chart-peak in all three runs, as before.
  - Claude Opus 5.5 answered chart-peak from `open && data` and `data r3`, with no look, in all three runs.
  - Claude added `data` to configurator-preview in all three runs, at 67,049 tokens against 61,721 at `498384a`.

  The changes in the main arm on these tasks therefore come from the wording, not from the build.
- **On the four tasks the image answers, the new sentence saves 19 percent for Pi and 13 percent for Claude.** These are configurator-build, configurator-preview, chart-peak and chart-signups. Pi's four-task total averages 74,302 tokens against 91,396, and Claude's 256,878 against 294,301. Every run of both arms answered correctly.
- **chart-peak measures image reading again.** With the new sentence, all six runs answered from `look` alone.
- **chart-signups measures image reading under either sentence.** All twelve runs read Thursday and 274 off the image. Under the old sentence, the extra `data` call found nothing and cost Pi one call per run. Claude chained `look; data` in all three new-wording runs, so the empty `data` cost it no call.
- **Where only `data` has the answer, the new sentence may cost a look.** The configurator image does not show paint prices. In its one new-wording run, GPT-6.1 Sol looked first and then ran `data` (5 calls). Under the old sentence, it went straight to `data` in two of three runs (4, 4 and 6 calls). One run cannot settle this.

## Results: the #106, #107 and #112 tasks

One run per agent.

| Task | Source | Pi success | Pi calls | Pi tokens | Pi at `498384a` | Claude success | Claude calls | Claude tokens | Claude at `498384a` |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| configurator-paints | #106 | yes | 5 | 21,022 | 3, 10,408 | yes | 3 | 43,737 | 3, 53,907 |
| press-photo | #106 | yes | 5 | 16,663 | 8, 31,101 | yes | 4 | 54,986 | 5, 67,077 |
| swatch-hex | #106 | yes | 7 | 29,816 | 8, 32,500 | yes | 5 | 67,341 | 5, 67,034 |
| studio-delete | #107 | yes | 7 | 23,423 | 7, 23,265 | yes | 5 | 68,064 | 6, 98,480 |
| studio-rename | #107 | yes | 7 | 23,085 | 7, 22,951 | yes | 7 | 90,487 | 7, 90,897 |
| studio-photo | #107 | yes | 7 | 23,191 | 7, 23,065 | yes | 4 | 54,864 | 4, 55,160 |
| studio-cover | #107 | yes | 6 | 20,155 | 7, 23,168 | yes | 4 | 55,227 | 4, 68,013 |
| studio-statement | #112 | yes | 5 | 16,637 | 5, 16,552 | yes | 4 | 54,754 | 6, 96,893 |
| studio-invoice | #112 | yes | 5 | 16,568 | 5, 16,489 | yes | 4 | 55,167 | 4, 54,646 |
| total | | 9/9 | 54 | 190,560 | 57, 199,499 | 9/9 | 40 | 544,627 | 44, 652,107 |

Cache reads were 119,936 (Pi) and 466,825 (Claude). No task here records picks.

### Bypasses

Both agents still measured saved media and read downloads with their own tools:

- `sips`, `file` and Python on files under `data/downloads/`;
- `cat` and the Read tool on the downloaded CSV and TXT.

The classifier now counts these as staying in live-web. Bypasses fell from 4 to 0 for each agent, and no run left live-web.

## The promo during a drag

Every run passed. The promo opened during the first drag in all six runs, and that drag reported it:

```text
dialog "Join our community" is open and 7 controls behind it are inert; close it with: live-web click @e9
the gesture had no effect: nothing moved
+ @e8 dialog
+ @e9 button "Close"
```

- **GPT-6.1 Sol ran the printed command, and it failed.** In all three runs, its next command was `click @e9`, which exited 1 with `wait_timeout: request exceeded its execution timeout`. A replay timed the failure at 10.1 s. Pi then ran `read`, dragged again, and saved, for 11, 10 and 11 calls and 46,000 tokens on average.
- **Claude Opus 5.5 chained an observation, and the observation cleared the promo.** It ran `drag @e5 @e2 && look`. The `look` dismissed the promo before running, and the next drag moved the tile. That took 6 calls in every run. In run 2, Claude also ran `click @e9;` before its second drag. The click failed with the same `wait_timeout` inside the chain, and the chain went on to the drag.
- **The cause** is the pre-command modal check. Before an element command, it clicks the covering modal's close control and reports `dismissed dialog …`. For `click @e9`, that pre-command click closes the promo through @e9 itself. The agent's own click then waits for a hidden @e9 until the deadline. The error does not name the modal, and the dismissal notice is lost with the failed command. Filed as #185.

Without the failed click and the `read` it prompted, GPT-6.1 Sol's route would have taken 8 or 9 calls. The second drag is the only call the promo itself should cost.

## Other observations

- In 7 of 9 pick runs, Claude Opus 5.5's final answer said that it could not confirm the selection before saving. This is the "No interactive changes" report on a class-only toggle that the seeds report noted. It still costs no calls.
- Claude Opus 5.5 checked palette swatch colours with `get attribute @eN style` in all three runs. Run 3 did it for all 24 swatches in one loop, and run 1's loop exited 1 on a missing attribute. Neither changed the pick.

## Reading

- The build since `498384a` saved Claude Opus 5.5 two calls per editor run (#147) and one call on studio-delete (#151). It made press-photo a `read`, `save` and measure task for both agents (#154). No task regressed, and success, wrong picks and bypasses stayed perfect.
- The rewording removes the `data` calls that the old sentence added on tasks the image already answers. It saves 19 percent of tokens for GPT-6.1 Sol and 13 percent for Claude Opus 5.5 on those tasks. It also puts chart-peak back to measuring image reading. Its cost, a look before `data` where only `data` has the answer, rests on one run.
- The new chart-signups task measures image reading under either sentence: all twelve runs read the value off the canvas.
- The new promo case works as a test. It found a defect that the timed promo never reached: the close command that live-web prints does not work (#185).
- No result here contradicts an accepted decision in `docs/decisions.md`. #185 shows the build short of "never spends a call working around the tool".

## Recommendations

1. Fix #185, then rerun editor-promo-drag. GPT-6.1 Sol should then need 8 or 9 calls and no failed command.
2. Keep the new `data` sentence. Run configurator-paints and swatch-hex three times per agent before changing it again, because the one-run cost where `data` holds the only answer is unsettled.
3. Test any future change of skill wording with a control arm: the old and new text on the same build, three runs each. Here the control made the wording effect clear on every task, and separated it from #147 and the other fixes.
4. Consider telling agents, in the `save` summary or the visual guidance, that a saved canvas holds its exact pixels. Both agents ran an empty `data` on swatch-hex before decoding the saved file.
5. Keep three runs per agent per condition for both harnesses. Pi's totals now vary by 13 percent because of chaining choices, as Claude's do.
