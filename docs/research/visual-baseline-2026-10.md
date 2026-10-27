# Visual benchmark baseline, October 2026

Evidence for issue 103 and the visual-task map in issue 108. Dated evidence, not a requirement.

## Conditions

- Date: 2026-10-27.
- Model: `openai-codex/gpt-6.1-sol` through the unwrapped Pi binary, as in `benchmark-baseline-2026-10.md`.
- Skill: generated from the registry at `1c24c79`.
- Browser: pinned Camoufox 156.0.1-beta.36 with uBlock Origin and Consent-O-Matic, one fresh isolated broker and profile per task.
- Command: `python -m benchmark run --visual` with the four visual tasks only, one run.
- Before the run, each fixture was driven to completion with real Playwright mouse input in headless Camoufox: the editor's tiles reorder by drag and open the inspector on click, the configurator's default preview pixel is the moss green paint, and the chart draws its bars. The tasks are therefore solvable by a browser that can see and point.

## Results

| Task | Success | Tool calls | Model calls | Prompt tokens | Output tokens | Time (s) |
| --- | --- | --- | --- | --- | --- | --- |
| configurator-preview | no | 7 | 8 | 20631 | 357 | 24.2 |
| chart-peak | no | 8 | 9 | 22331 | 361 | 24.3 |
| configurator-build | no | 13 | 14 | 40977 | 1045 | 51.5 |
| editor-arrange | no | 19 | 20 | 69860 | 1063 | 71.5 |
| total | 0/4 | 47 | 51 | 153799 | 2826 | 171.5 |

## How each task failed

The agent never guessed. Each final answer named the missing capability.

- configurator-preview: `read`, `snapshot`, `find role generic`, `--help`, then `fetch`. Answer: "the browser tool doesn't expose the preview's colour".
- chart-peak: `read`, `snapshot`, two `find` attempts on the canvas label, `--help`, `fetch`. Answer: "Please upload a screenshot so I can identify the month and visitor count."
- configurator-build: the agent selected the trim through a ref, then searched for the paint with `find label red`, `find role generic`, and `find text ''`, and finally tried a CSS selector as a ref, which the CLI rejected. Answer: "the red paint control isn't accessible through the browser tool".
- editor-arrange: the agent found and closed the promotional dialog, then spent its remaining fourteen calls on `read`, `snapshot`, `find`, keyboard focus moves, and a reload trying to reach the tiles. Answer: "the tiles remained disabled after closing the popup".

## Reading

- Every failure is one of the gaps in issue 108: no pixels (issue 72) for the preview and the chart, no target for unnamed swatches and disabled tiles (issue 72's mark refs), and no pointer drag (issue 104) for the tile order.
- Failure is expensive: the editor task used more prompt tokens than any task in the October text baseline while achieving nothing.
- The prices and chart values were also present in JSON the pages had loaded, so issue 106 alone would have answered configurator-preview and chart-peak without pixels.

## After issue 72

Same date, model, browser, addons, tasks, and command, with the skill generated at `6e2b39a`. From that commit the benchmark also gives Pi its `read` tool, because a `bash`-only agent cannot view an image. A first run at `60b9a57` without `read` passed configurator-preview and chart-peak only by decoding the PNG with Pillow and OCR from the shell, which the benchmark counts as bypasses.

| Task | Success | Tool calls | Model calls | Prompt tokens | Output tokens | Time (s) |
| --- | --- | --- | --- | --- | --- | --- |
| configurator-build | yes | 13 | 14 | 45587 | 451 | 28.6 |
| configurator-preview | yes | 4 | 5 | 12085 | 170 | 11.9 |
| editor-arrange | no | 31 | 32 | 171486 | 1703 | 100.4 |
| chart-peak | yes | 5 | 6 | 14826 | 215 | 16.3 |
| total | 3/4 | 53 | 57 | 243984 | 2539 | 157.2 |

- configurator-build: after the paint swatches stayed unreachable through `find`, the agent ran `look`, read the image, and clicked the red swatch and then Reserve through refs that exist only as marks.
- configurator-preview and chart-peak: `look` and one image read answered each task; the chart answer took 5 tool calls instead of 8 failed ones.
- editor-arrange: the agent opened the inspector through a tile's mark ref, set the background and size, and saved, but could not reorder tiles and said so. The remaining gap is pointer drag (issue 104), which also drove the token cost.
- Every agent reached `look` without being told the page was visual: three after `read` or `snapshot` came back thin, configurator-preview as its first observation. This run gives no evidence that a visual-content hint in other commands' output is needed.

## With look guidance in the skill

Same conditions, with the skill generated at the commit that adds one guidance sentence: when meaning is visual, run `look` first and view the image.

| Task | Success | Tool calls | Model calls | Prompt tokens | Output tokens | Time (s) |
| --- | --- | --- | --- | --- | --- | --- |
| configurator-build | yes | 9 | 10 | 31003 | 325 | 26.9 |
| configurator-preview | yes | 3 | 4 | 9686 | 149 | 11.0 |
| editor-arrange | no | 34 | 35 | 202842 | 1677 | 105.4 |
| chart-peak | yes | 3 | 4 | 9691 | 156 | 9.9 |
| total | 3/4 | 49 | 53 | 253222 | 2307 | 153.2 |

- Agents ran `look` as their second to fourth tool call in every task, instead of after failed `read`, `snapshot`, and `find` attempts.
- Across the three tasks that succeed, tool calls fell from 22 to 15 and prompt tokens from 72,498 to 50,380.
- editor-arrange still fails only on tile reordering. Without a pointer drag (issue 104), more visibility gives the agent more to try, not a way through.
- The guidance costs one sentence per session and needs no per-page detection, so it replaces the visual-content hint issue 72 had planned for command output.

## With pointer input

Same conditions, with the skill generated at `3eab432`, which adds `click --at`, `drag`, and `press` without a ref (issue 104).

| Task | Success | Tool calls | Model calls | Prompt tokens | Output tokens | Time (s) |
| --- | --- | --- | --- | --- | --- | --- |
| configurator-build | yes | 9 | 10 | 31784 | 320 | 21.8 |
| configurator-preview | yes | 3 | 4 | 9946 | 148 | 9.7 |
| editor-arrange | yes | 15 | 16 | 72135 | 604 | 70.3 |
| chart-peak | yes | 3 | 4 | 9956 | 154 | 11.7 |
| total | 4/4 | 30 | 34 | 123821 | 1226 | 113.5 |

- editor-arrange: the agent closed the promotion, dragged the Contact tile onto the first tile by their mark refs, opened the Projects inspector, set its background and size, and saved. It ran `look` after each step to check the layout.
- Against the October baseline, the four tasks went from 0/4 with 47 tool calls and 153,799 prompt tokens to 4/4 with 30 tool calls and 123,821 prompt tokens.
