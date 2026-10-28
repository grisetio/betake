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

## Reading

- With the listing printed in both modes, drawn tags added no success on any task here. They caused both failures, through covered targets and through the extra look they prompted. They cost 10,000 to 17,000 more prompt tokens on each small-target task.
- This confirms the dogfood's first recommendation with a model that had not seen the implementation. It also makes the clean image plus listing the better default on this evidence.
- A second failure mode is independent of drawing: refs renumbered on every look. Keeping one ref per element across looks would remove it, whatever the default becomes.
- Limits:
  - one model;
  - one run per task and arm;
  - one fixed layout per fixture;
  - no Claude arm yet.

  Treat the token differences on the larger tasks as noise until repeated.

## Recommendations

1. Make `look` draw no tags by default, keeping the listing. Keep tags as an opt-in for agents or pages that benefit.
2. Keep each element's existing ref when a later look sees it again.
3. Repeat the run with a Claude model and a second layout seed before treating the token figures as settled.
