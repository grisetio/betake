# A second pass on the Fastfolio portfolio

Date: 2026-10-28. Evidence, not requirements.

This pass returns to the portfolio built in the first field run (#111, `fastfolio-portfolio-run-2026-10.md`). It had two aims. The first was to measure what the fixes since that run save on the same kinds of work: inspecting tiles, editing copy, moving tiles, scrolling, and adding a widget. The second was to make the published page better as a designer would. It is also the first real-site use of `data` and `save` (#106).

## Conditions

| Component | Identifier |
| --- | --- |
| live-web | `498384a`. The deployed package in the Nix store was byte-identical to `src/live_web` at that revision |
| Broker | The user's installed, running broker, used as it was. It was not started, stopped or reconfigured, and its profile was not touched |
| Agent | Claude Opus 5.5 through Claude Code, calling the CLI from shell scripts |
| Target | `https://www.fastfol.io/me`, the owner's signed-in editor, with the owner's approval. The persona and theme are unchanged from run 1 |

The run used one tab, one `open` of the editor and one of the published page, with no reloads. No page script was used. No challenge, login wall or consent prompt appeared. Nothing outside the portfolio was changed, and the owner's hidden entries stayed hidden and untouched.

Every live-web command went through a wrapper that logged its exit status, wall time and output size. Two kinds of call bypassed it: one `logs export`, to look for run 1's records (logs are per session, so none were there), and `help`. Run 1 logged commands but not phases. Its figures below are the ones its report states.

## What changed on the page

Published at **https://www.fastfol.io/grisetio**.

- **Work first.** The four project covers moved from the last band to the band directly under the intro, so they show on the first screen.
- **Copy.** The four projects have new taglines, descriptions with a problem and an outcome, and highlights with concrete results. Both roles have new descriptions and highlights. Every project and role has a note telling the AI it is a fictional demo.
- **New widget.** A Wide photo tile, "How a project starts: Listen → Prototype → Ship", sits beside the quote. It answers the "How do you start a new project?" tile above it. The image was made with Pillow in run 1's palette.
- **Toolkit.** The tile shrank from a mostly empty 4×2 to a 4×1 bar and is centred as a footer.
- **Smaller fixes.** The Ask bar's placeholder invites specific questions, and the quote's subtitle is shorter but still says the portfolio is a fictional demo.
- **Tried and reverted.** The Minimal cover for "Selected work", meant to stop it repeating Tidewater's artwork. It rendered dark text on black.

| Rows | Tiles |
| --- | --- |
| 1–2 | Avatar · name and subtitle · Copenhagen map |
| 3 | Ask bar · "How do you start a new project?" |
| 4–5 | Tidewater · Field Notes · Kelp · Lumen Atlas |
| 6–7 | Experience · Selected work |
| 8–9 | Quote · How a project starts |
| 10 | Toolkit, centred |

## Phase by phase

Run 1 built the whole portfolio from the owner's original. This pass refined it. Totals are therefore not like for like, but each phase repeats one of run 1's expensive kinds of work.

| Phase | Run 1 (`b84ec84`) | This pass (`498384a`) |
| --- | --- | --- |
| 1. Inspect | Every sheet opened and cancelled. `read` printed placeholders, so values took 43 `get value` calls and extra `snapshot --full` listings | 61 calls in 4 min. One `data` call returned all 18 widgets with their sizes, positions and settings. 10 editors were opened and read, with values and checked state. No `get value` was needed for values. 2 calls (21 s) were covered-ref timeouts after a slip in my script (#144) |
| 2. Edit text | The worst stretch: 2 wrong-editor openings (#124). 6 stale refs over the run, 3 of them after a listbox closed (#127) | 75 calls in 4 min for 24 fields: 4 projects, 2 roles, the Ask bar and the quote. 0 wrong editors. 2 stale refs, both from a `find` replacing earlier refs (#147). 9 `find` and 5 `get value` calls went on finding or confirming controls whose names repeat (#148) |
| 3. Rearrange | 11 drags with `--from/--to`, 2 refused. Points converted by hand from image to CSS pixels | 13 calls in 2 min: 4 tiles moved with `drag @ref --by` and 1 resized. Every move was confirmed from its report, with no `look`. 1 drag was refused after a silent scroll (#146). 3 other looks: one after that scroll, one to tell two "Bar (4×1)" buttons apart, and one to judge the result |
| 4. Scroll | 176 scroll calls, 96 of them `scroll up 800` chained two to four times per trip | 12 scroll calls in the whole pass. Every top-to-bottom or bottom-to-top trip took one call, ending `reached the top` or `reached the bottom`. The explicit round trip took 3 calls and a fourth that confirmed it was already at the top |
| 5. Add | 5 uploads, all first time | 1 Photo widget in 15 calls: menu, upload, size, save, 2 placing drags confirmed by report, and 3 looks to judge the image and its place |
| 6. `data`, `save` | Not available | See below |
| 7. Published check | `open`, `read`, `look`, 2 clicks | 16 calls. 5 were `data` |
| **Total** | 1,026 calls, 793 s in the CLI, 19 non-zero, about 45 min | 194 calls, 177 s in the CLI, 9 non-zero, about 16 min |

A short polish step between Add and Scroll, the Minimal cover tried and reverted, took 10 calls.

## Metrics

Tokens were not measured. The CLI printed 165 KB of text in all: `data` 50 KB, of which 28 KB was one deliberate full dump; `click` reports 38 KB; `look` listings 36 KB; `read` 29 KB. I viewed nine look images.

| Command | Run 1 | This pass | Non-zero | Time in CLI |
| --- | --- | --- | --- | --- |
| `click` | 187 | 54 | 4 | 62 s |
| `fill` | 96 | 24 | 0 | 24 s |
| `look` | 188 | 21 | 1 | 12 s |
| `hover` | 91 | 20 | 2 | 22 s |
| `read` | 8 | 16 | 0 | 7 s |
| `find` | 16 | 14 | 1 | 6 s |
| `scroll` | 176 | 12 | 0 | 10 s |
| `data` | — | 10 | 0 | 4 s |
| `get` | 43 | 9 | 0 | 2 s |
| `drag` | 11 | 7 | 1 | 17 s |
| `snapshot` | 146 | 0 | 0 | — |
| `press`, `select`, `type`, `wait` | 52 | 0 | 0 | — |
| `open`, `check`, `upload`, `save`, `tab`, `back`, `logs` | 12 | 7 | 0 | 11 s |

The 9 non-zero exits:

| Cause | Count | Attribution |
| --- | --- | --- |
| `stale_ref` | 5 | live-web, 4: a `find` replaced refs it did not list (#147). Three errors named the element's new ref, so recovery took one call each. Agent, 1: I guessed that a moved toolbar kept its Edit widget ref |
| `wait_timeout` | 2 | A hover and a click on a tile behind an open sheet, after my script skipped Cancel. Each took 10.4 s, because the fast `covered_by_modal` failure skips modals with no close control (#144) |
| `invalid_target` | 1 | A drag refused after it scrolled the page without saying so (#146) |
| `not_found` | 1 | Expected: a `find text` probe for text that should not be on the page, answered `not_found: no matches` (#128) |

Looks fell from 188 to 21. Ten were for visual judgement: the page, the image crops and the final layout. Eight were caused by live-web gaps: three after hover reports that missed a toolbar (#145), two to tell same-named buttons apart (#148), one after the silent scroll (#146), and two around stale refs (#147). One followed a hover on which the site showed no toolbar at all. Two were my own check of a scroll report, which proved correct.

## What worked

- **`read` shows values (#125, #119).** All 10 editors read with field values, `checked` radios and switches, and names such as `None [@e93 "Background color"]`. Recording state needed no `get value`. Run 1 needed 43.
- **Hover reports name the right control (#124).** All 9 hover reports that listed an Edit widget opened that tile's editor.
- **Scrolls say where they stopped (#126).** Every scroll reported its distance, and a long scroll ended `scrolled up 560 of 5000 px: reached the top`. No scroll was repeated.
- **Drags in look pixels (#129).** `drag @ref --by` took offsets straight from the page look. Reports came back in the same units, such as `@e1057 moved by +0,-409 image px` beside `@e1046 @e1048 @e1058 moved by +0,+204 image px` for the tiles auto-arrange displaced. When auto-arrange floated a tile further than asked, the report said so (`moved by +0,-613`), so no look was needed to confirm.
- **Stale-ref errors name the replacement (#127).** Three of the five did, for example `the same element is now @e774`.
- **Empty finds fail clearly (#128).** `not_found: no matches`, exit 1.
- **Dialog reports (#105) and upload (#107)** worked as in run 1. One `upload` on the Photo sheet's drop zone replaced it with Replace and Remove buttons.

### `data`

- **Editor.** `data` listed the Supabase response that loads the editor: 18 widgets, each with type, grid position, size and full settings. That one call gave the whole page's state, including fields that no sheet shows. One example: an About setting from before run 1 that no sheet exposes, so no UI control can change or remove it. It is not rendered on the page.
- **After saving.** Saves return only `{id}`, so the editor's `data` stays a picture of the page load. To verify an edit there, `read` the sheet or reload.
- **Published page.** The page receives the same widgets query, so one `data r860 --find "tagline|placeholder"` confirmed all four new taglines and the Ask placeholder on the published page. It would have taken four tile reads or a `read` and visual matching.
- **Cost.** In the editor, after 6 minutes, the source list ran to 45 entries and 9 KB. 28 of them were repeats of two polled queries.

### `save`

`save` on the published Tidewater tile's ref took 192 ms and kept the cover as Fastfolio stores it: a 1600×1200 WebP from the project's storage path. The tile shows it at about 200 CSS px. Fastfolio converts uploads to WebP, so the stored original is not the PNG made in run 1.

## What still costs calls

1. **`find` replaces refs it does not list (#147).** Each `find` or `snapshot` publishes a new ref set and marks every earlier ref stale. `find role dialog`, listing one dialog, broke the nine Edit project refs from the `find` before it. This caused 4 of the 5 stale refs and 2 looks. Meanwhile each `read` gave the same textbox a new ref (`@e55`, `@e75`, `@e108`), against the decision that an element keeps its ref.
2. **Same-named controls (#148).** `find role button --name "Edit project"` printed nine identical lines. Opening a sheet over a sheet left the new Save and Cancel out of the report, because inert buttons beneath share their names. That cost 6 `find` calls for Save buttons, 3 for Edit project and Edit role, 5 `get value` calls to confirm which item had opened, and 2 looks. Two of the Save finds came instead from open reports cut off at 20 lines (`+ 47 more appeared`).
3. **Hover reports miss toolbars (#145).** 5 of 20 hovers reported `no interactive changes` or only part of the toolbar that a `look` a second later showed. Each cost a look, sometimes after a `find` or a failed guess. One wrong editor also followed an accurate `no interactive changes`, when I reused an older ref.
4. **Covered refs still wait 10 s on Fastfolio (#144).** #120's fast failure does not run when the modal has no close control, which is true of every Fastfolio sheet.
5. **A refused drag scrolls in silence (#146).** Scrolling a partly visible ref into view moved the drag's start but not its `--by` drop point, and the error did not mention the scroll.

## Site behaviour, not live-web

- Hover toolbars still stay visible on tiles the pointer has left. The editor seems to reuse toolbar elements as the pointer moves between tiles.
- Photo widgets have no 4×1 size and no alt text. A photo without a title has no name in `read`.
- The browser title of the published page is "Mara Lindqvist - " plus the subtitle of the last heading-style text tile, here the quote's, rather than the intro's.
- Clicking a project tile on the published page opens the AI chat with "Tell me about …" rather than a detail page.
- The published page, loaded in the owner's signed-in browser, received the widgets query in full, including the 7 entries hidden from visitors and their content. Whether an anonymous visitor receives them was not tested.

## Recommendations

Ranked by benefit against cost.

1. **Keep refs that a `find` or `snapshot` does not list, and keep an element's ref when it is listed again (#147).** This would have removed 4 of 5 stale refs. Moderate benefit, moderate cost.
2. **Fail covered refs at once whether or not the modal has a close control (#144).** One condition in `uncovered()`, worth 10 s per slip. Medium benefit, very low cost.
3. **Tell same-named controls apart (#148).** A row or container name on repeated `find` lines, and the new dialog's own controls in its open report, would have saved about 15 calls here. Medium benefit, moderate cost.
4. **Report toolbars that appear late or move onto the hovered element (#145).** Medium benefit on editors, moderate cost.
5. **Report the scroll in a refused drag, and skip the scroll when both ends are visible (#146).** Low to medium benefit, low cost.
6. **Collapse repeated identical sources in the `data` listing.** Not filed. Low benefit, low cost.
7. **In the skill, suggest `data` first on editors and dashboards for a whole-page inventory,** and note that saves often come back without content. Low cost.

## Clean-up

The tab was left on the published portfolio, with no editor sheet open. Every Fastfolio sheet that was opened was saved or cancelled. The scratch directory, with its image, scripts and call log, was deleted after the run. The broker's own look images and the one saved cover remain in its data directory, as for any session.
