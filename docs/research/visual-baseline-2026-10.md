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
