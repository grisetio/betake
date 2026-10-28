# Marked or clean look images, benchmark pilot, October 2026

Evidence for issues 103 and 104 and for the default `look` mode. These are dated results, not a requirement. This pilot follows `look-marks-dogfood-2026-10.md` and tests its second recommendation: compare a tagged image plus the listing against a clean image plus the listing, not an image against a listing.

## Conditions

- Date: 2026-10-28.
- Model: `openai-codex/gpt-6.1-sol` through the unwrapped Pi binary, one run per task and arm.
- Build: live-web `e89ccb0`. Every `look` prints the ref listing. A ref's look lists the ref itself first and only the controls inside it, and it enlarges only small crops. Ref-free `click --at` and `drag --from/--to` are available.
- Skill: generated from the registry at that commit, identical in both arms.
- Arms:
  - marked: the product default;
  - clean: a benchmark-only shim adds `--no-marks` to every `look`.

  The agent saw the same skill and the same command names in both arms.
- Browser: pinned Camoufox 156.0.1-beta.36 with uBlock Origin and Consent-O-Matic, with a fresh isolated broker and profile per task.
- Tasks: the four visual tasks from `visual-baseline-2026-10.md`, plus three new fixtures. Choice ids are opaque, and their order is shuffled with a fixed seed.

  | Task | Fixture | How the agent must identify the target |
  | --- | --- | --- |
  | palette-pick | 24 unnamed 22 px swatches, with several near neighbours of the magenta target (hot pink, violet, purple, crimson) | Colour only |
  | toolbar-lock | 12 unnamed 26 px SVG icon tiles, including an open padlock next to the closed-padlock target | Shape only |
  | format-strikethrough | 16 named 22 px format buttons | Its `aria-label` names it |

- "Wrong picks" counts choices other than the target that the page recorded before saving.

## Results

| Task | Marked: success | Marked: tool calls | Marked: prompt tokens | Marked: wrong picks | Clean: success | Clean: tool calls | Clean: prompt tokens | Clean: wrong picks |
| --- | --- | --- | --- | --- | --- | --- | --- | --- |
| palette-pick | **no** | 6 | 25,517 | 1 | yes | 4 | 15,335 | 0 |
| toolbar-lock | **no** | 8 | 31,530 | 1 | yes | 4 | 14,788 | 0 |
| format-strikethrough | yes | 7 | 25,691 | 0 | yes | 8 | 30,198 | 0 |
| configurator-build | yes | 8 | 29,156 | - | yes | 10 | 39,217 | - |
| configurator-preview | yes | 3 | 10,505 | - | yes | 3 | 10,516 | - |
| chart-peak | yes | 3 | 10,179 | - | yes | 3 | 10,183 | - |
| editor-arrange | yes | 11 | 50,539 | - | yes | 14 | 67,901 | - |
| total | 5/7 | 46 | 183,117 | 2 | 7/7 | 46 | 188,138 | 0 |

## What happened

- **Both marked failures share one path.** The agent ran `look`, viewed the image, then ran `look --no-marks` and viewed that image too. It then clicked a ref from the second look by position and saved. It picked hot pink for magenta and the heart for the closed padlock. Each final answer claimed success.
- **Why the second look.** In a reproduction of both pages, the tags covered almost every swatch and icon. They are drawn in two staggered rows over neighbouring targets, as in dogfood failure #4.
- **The clean arm** solved both tasks with one look, one image read, and two clicks.
- **The second look renumbers every ref.** Each look mints new refs for the same elements. The agent therefore held two sets of refs for one grid and acted on a ref from the wrong one. The dogfood saw the same renumbering on crops.
- **Named and large targets** succeeded in both arms. The format bar's names were in `read` and in the listing. Costs on the configurator and editor differed in both directions, within what one run per arm can show.
- **editor-arrange now succeeds in both arms**, after failing in every earlier visual run. Both agents reordered tiles with `drag @REF @REF` on refs that `look` minted.

## Claude Opus 5.5

Same date, build, tasks, and fixtures. The harness ran `claude-opus-5-5` through the unwrapped Claude Code binary. It used only the Bash, Read, and Skill tools, no MCP servers, and project settings only. The generated skill was installed as a project skill in each task's isolated work directory.

A first attempt gave the agent no Skill tool. Without it, the agent searched the filesystem for the skill and once read an older live-web skill installed in the user's home directory. It also fetched the chart with `curl` in both arms. Those runs are discarded. The rerun below loaded the skill through the Skill tool and made no bypasses.

| Task | Marked: success | Marked: tool calls | Marked: prompt tokens | Clean: success | Clean: tool calls | Clean: prompt tokens |
| --- | --- | --- | --- | --- | --- | --- |
| palette-pick | yes | 5 | 71,305 | yes | 5 | 85,106 |
| toolbar-lock | yes | 10 | 85,934 | yes | 7 | 82,317 |
| format-strikethrough | yes | 4 | 53,675 | yes | 4 | 56,116 |
| configurator-build | yes | 7 | 96,208 | yes | 7 | 96,275 |
| configurator-preview | yes | 3 | 42,830 | yes | 3 | 42,859 |
| chart-peak | yes | 3 | 42,418 | yes | 3 | 42,398 |
| editor-arrange | yes | 10 | 142,103 | yes | 11 | 145,857 |
| total | 7/7 | 42 | 534,473 | 7/7 | 40 | 550,928 |

- **No wrong picks in either arm**, but the tags made the small targets more work:
  - palette-pick: with tags, Claude read the inline `style` of all 24 swatches through `get attribute` to find the colour under the tags. With a clean image it checked 5 candidates.
  - toolbar-lock: with tags, it viewed 5 icon crops. With a clean image it viewed 2.
- Prompt tokens are not comparable with the Pi runs, because Claude Code's own system prompt is larger. Within Claude the arms differ by 3 percent overall, in both directions per task.

## Final build

Same date, tasks, and harnesses, at live-web `ea6a657`. Tags are gone, every look lists its refs, and an element keeps its ref across looks. There are no arms, because `look` has only one mode.

| Model | Success | Tool calls | Prompt tokens | Wrong picks | Bypasses |
| --- | --- | --- | --- | --- | --- |
| GPT-6.1 Sol (Pi) | 7/7 | 47 | 192,478 | 0 | 0 |
| Claude Opus 5.5 (Claude Code) | 7/7 | 38 | 512,848 | 0 | 0 |

"Prompt tokens" is the context each model call was sent, summed over all calls, and it includes tokens read from cache. Per-call usage from a raw Claude Code stream summed exactly to the reported total, so nothing is double-counted. The two harnesses start from very different sizes. Claude Code's own system prompt makes a first call of about 11,000 tokens, while Pi's first call is about 1,000. The totals above therefore measure the harness as much as the model:

| Model | Prompt tokens | Read from cache | Sent uncached or written to cache | Model calls | Context per call |
| --- | --- | --- | --- | --- | --- |
| GPT-6.1 Sol (Pi) | 192,478 | 131,200 | 61,278 | 54 | 3,564 |
| Claude Opus 5.5 (Claude Code) | 512,848 | 443,557 | 69,291 | 44 | 11,656 |

Compare prompt tokens only within one harness.

Both models matched or beat their best arm above on success and wrong picks. Claude used fewer tool calls than in either of its arms (38 against 40 and 42). GPT's totals are within one run's noise of its clean arm.

## Reading

- With the listing printed in both modes, drawn tags added no success on any task for either model. For GPT-6.1 Sol they caused both failures, through covered targets and through the extra look they prompted. They cost 10,000 to 17,000 more prompt tokens on each small-target task.
- This confirms the dogfood's first recommendation with a model that had not seen the implementation. It also makes the clean image plus listing the better default on this evidence.
- A second failure mode is independent of drawing: refs renumbered on every look. Keeping one ref per element across looks would remove it, whatever the default becomes.
- Claude Opus 5.5 compensated for covered targets by inspecting the DOM and cropping more, where GPT-6.1 Sol guessed wrong. Neither model gained anything from the tags.
- Limits:
  - two models;
  - one run per task and arm;
  - one fixed layout per fixture.

  Treat the token differences on the larger tasks as noise until repeated.

## Recommendations

1. Stop drawing tags and keep the listing. Neither model gained from tags, so an opt-in would keep code and a choice that no task here rewarded.
2. Keep each element's existing ref when a later look sees it again.
3. Repeat with a second layout seed before treating the token figures as settled.
