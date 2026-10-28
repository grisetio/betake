# Building a Fastfolio portfolio end to end

Date: 2026-10-28. Evidence, not requirements.

This is the field run asked for in #111: build a complete, published Fastfolio portfolio with only the installed live-web CLI, and record what live-web made harder than it would be for a person. It is the first real-site use of the `upload` command (#107), of the dialog and inertness reports (#105), and of the move, resize and scroll reports (#110). `fastfolio-visual-2026-10.md` covers the same editor's structure and is not repeated here.

## Conditions

| Component | Identifier |
| --- | --- |
| live-web | `b84ec84`. The deployed package in the Nix store was byte-identical to `src/live_web` at that revision |
| Broker | The user's installed, running broker, used as it was. It was not started, stopped or reconfigured, and its profile was not touched |
| Camoufox browser | 156.0.1-beta.36 |
| Python camoufox / Playwright | 0.5.8 / 1.62.0 |
| Agent | Claude Opus 5.5 through Claude Code, calling the CLI from shell scripts |
| Target | `https://www.fastfol.io/me`, the owner's signed-in paid editor. The account has one portfolio, so the existing one was rebuilt with the owner's approval |

The run used one tab and one `open` of the editor, with no reloads. No page script was used. No challenge, login wall or consent prompt appeared, and nothing needed a person. Nothing outside the portfolio was changed: no billing, account settings or messages.

## Brief

Build a stunning portfolio with Fastfolio's own themes, widgets, images, icons, colours and layouts, and iterate on it like a designer. The persona is fictional. Before any change, record the original state of every tile. Upload images made for the run, never captures of the owner's data. Finish by checking the published page with `read` and `look`.

## What was built

Published at **https://www.fastfol.io/grisetio**.

- Persona: Mara Lindqvist, a fictional product designer in Copenhagen who designs software for the energy transition. The quote tile's subtitle and the About widget's notes for the AI both say that she is a Fastfolio demo.
- Theme: the Editorial preset, with Playfair Display, Airy gap, 8 px corners, a stone border and no custom cursor. Auto-arrange is on.
- Images: five PNGs made with Pillow in one shared palette of ink, cream, terracotta, sage, teal and sand. They are a monogram avatar and four abstract project covers: tide lines over battery bars, wind turbines on graph paper, a geometric design-system grid, and a hexagonal heat map.
- An 8-column grid in five bands:

| Rows | Tiles |
| --- | --- |
| 1–2 | Avatar (About) · name and subtitle · Copenhagen map |
| 3 | Ask bar · "How do you start a new project?" |
| 4–5 | Experience timeline · Selected work |
| 6–7 | Black quote tile "Good energy software is quiet." · Toolkit logos |
| 8–9 | Four project covers: Tidewater, Field Notes, Kelp, Lumen Atlas |

- Content: a filled About sheet; two roles in Experience; four projects with taglines, roles, status, descriptions, highlights, stack tags and uploaded covers; a toolkit of Webflow, Notion, Linear and Blender; a light-style Copenhagen map.
- The owner's own entries were hidden, not deleted, wherever the widget allows it. Widgets the design did not use were removed from the page with their data kept. Five tiles were deleted: three project tiles whose projects no longer existed, and two question tiles. The original state was recorded outside the repository and handed to the owner.

## Steps

| Phase | live-web commands | Notes |
| --- | --- | --- |
| Open and record | `open`, `look`, `snapshot`, `read`, `hover`, `click` on each tile's Edit widget, `get value`, Cancel | Every sheet was opened and cancelled. `read` printed placeholders as values, so most fields needed `get value` (#125) |
| Theme | `click` on Theme, the preset, and sidebar settings | Worked. Sidebar settings are named buttons |
| About and uploads | `click` Replace, `upload`, `fill`, `type` with Enter for tags | `upload` worked on the first try |
| Experience, Skills, Projects | `click`, `fill`, `select`, `check`, `type`, `upload` | The worst stretch: wrong Edit-widget refs (#124), stale refs after a listbox closed (#127), and a custom combobox that `select` rightly refused |
| Remove and hide | Toolbar Delete or Remove from page, the hide switches | Worked once buttons were chosen by position |
| Layout | `scroll`, `look`, `drag --from X,Y --to X,Y` | 11 drags. `drag @ref --by` was refused (#129). Large scrolls stopped short (#126) |
| Polish | Text tile colours and type, question style, skill logos, map style | The skill logo search has no logo for Figma, Framer, Sketch or Miro, so the toolkit uses tools that have logos |
| Published check | `open` on the public URL, `read`, `look`, two `click`s on View and back | Only the fictional projects and roles showed. The hidden owner entries did not |

## Metrics

Tokens were not measured.

The run used 1,026 live-web calls over about 45 minutes, logged by a wrapper script. They spent 793 s inside the CLI. 19 calls exited non-zero.

| Command | Calls | Non-zero | Time in CLI |
| --- | --- | --- | --- |
| `look` | 188 | 0 | 105 s |
| `click` | 187 | 8 | 220 s |
| `scroll` | 176 | 0 | 103 s |
| `snapshot` | 146 | 0 | 82 s |
| `fill` | 96 | 1 | 101 s |
| `hover` | 91 | 3 | 56 s |
| `get` | 43 | 2 | 8 s |
| `press` | 37 | 0 | 41 s |
| `find` | 16 | 0 | 5 s |
| `drag` | 11 | 2 | 24 s |
| `read` | 8 | 0 | 2 s |
| `select` | 7 | 1 | 10 s |
| `upload` | 5 | 0 | 8 s |
| `wait` | 5 | 2 | 15 s |
| `type` | 3 | 0 | 4 s |
| `open` | 2 | 0 | 7 s |
| `logs` | 2 | 0 | 0 s |
| `tab`, `back`, `check` | 3 | 0 | 1 s |

The 19 non-zero exits:

| Cause | Count | Attribution |
| --- | --- | --- |
| `stale_ref` | 6 | live-web: three after a listbox closed (#127), one after an empty `find` (#128), two after a later observation |
| Usage errors from my own scripts | 6 | Agent |
| `invalid_target` | 3 | One for `drag --by` (#129). One for `select` on a custom combobox, which is correct and clear. One for a point below the image, which was my error and had a clear message |
| `not_found` | 2 | One for `get value` on an empty field, which is correct. One for `get attribute` on a ref that no longer existed |
| `wait_timeout` | 2 | Expected: I was probing for text that never appeared |

The non-zero exits cost little. Silent wrong results cost more:

- Wrong Edit-widget refs opened the wrong editor twice. Each cost a Cancel and a new approach.
- `read` showed placeholders as values. Correct values needed 43 `get` calls and extra `snapshot --full` listings.
- Short scrolls were silent. 96 of the 176 `scroll` calls were `scroll up 800`, chained two to four times to get back to the top, where one full-length scroll would have done.
- Drags needed manual conversion from look-image pixels to CSS pixels.

## What worked

- **`upload` (#107).** It worked five times out of five, on both kinds of control Fastfolio uses: a Replace button on the avatar and an Upload a photo button on each project. The report showed the upload starting and the control that replaced it. No dialog or file chooser was left open.
- **Dialog reports (#105).** Every edit sheet produced one line, such as `dialog "Skills" is open and 39 controls behind it are inert; it has no close control`, and the close was reported as `dialog "Skills" closed`. The modal churn noted in the earlier Fastfolio report is gone.
- **Move and scroll reports (#110).** Drags reported the moved tile and every tile that auto-arrange displaced, for example `@e8783 @e8784 moved by +0,+115 px` beside `@e8785 moved by +460,-345 px`. Most layout steps were confirmed without a `look`. Reports of page scrolls caused by `hover` and by drags warned that points from the previous image no longer applied.
- **Point actions.** `click --at` on hover-toolbar icons and `drag --from/--to` into free cells worked every time the points were inside the image.
- Native date selects worked with `select`.

## Failures and evidence

Each failure is filed with its full evidence. Owner content is omitted.

1. **Reports name the wrong control when several share a name (#124).** With hover toolbars visible on two question tiles, hovering the Skills tile reported `+ @e4200 button "Edit widget"`. That ref was a question tile's existing button, and clicking it opened the Question sheet. `diff_elements` counts `(role, name)` occurrences and reports the last ones in DOM order as new. Workaround: choose the button from `look` by its position next to the tile.
2. **`read` shows placeholders as values (#125).** The About sheet read as Fastfolio's sample person ("Raphael Giraud", age "21", "Hey 👋 I'm Raph…") while the fields held the owner's data or were empty. Radios read without their checked state.
3. **Scrolls stop short in silence (#126).** `scroll up 3000` and `scroll up 4000` moved 776 px and reported 776 px, with no sign that the page was not at the top. `scroll` on the dialog ref reported no changes, because the scroller is inside the dialog.
4. **Closing a listbox in a dialog re-issues every dialog ref (#127).** Choosing an employment type re-listed the whole sheet as new, and the next three planned commands failed with `stale_ref`.
5. **`find` with no match is silent and still supersedes refs (#128).** `find role button --name "Theme"` printed nothing and exited 0, because the name is "Theme Custom". The next click on an older ref failed.
6. **Geometry units differ from the agent's (#129).** Moves are reported in CSS pixels, but points come from look images at 0.89×, so 409 image px read as "460 px". `drag @ref --by` required a `look @ref` crop, though the page `look` had marked the ref.
7. **A `look` over a promo that is already open neither reports nor dismisses it.** The first `look` showed the Discord promo with no marks and no notice. The next `snapshot -i` dismissed it and said so. This was added to #120.
8. **Unnamed buttons with labelled content.** In the Social sheet, "Add a profile" buttons containing `img "LinkedIn"` and `text "LinkedIn"` had no name in `snapshot --full`. This was added to #78. It cost nothing here.
9. **A drag that did nothing said nothing.** A drag starting on the bottom 8 px of the image, on a partly visible tile, reported only the hover toolbar that appeared. It did not say the tile had not moved. Starting from a fully visible tile worked. #120 already asks for this kind of note when a modal interrupts a gesture.

Site behaviour, not live-web:

- Hover toolbars sometimes stay visible after the pointer leaves, which caused failure 1.
- A hover over a tile the pointer is already on shows no toolbar.
- The hex field for a tile's background colour did not commit on Enter.
- The skill logo search has no Figma logo.
- In Auto-arrange, a dropped tile floats up as far as it can.

## Where live-web was harder than a person

- **Knowing which control is which, when the page repeats a name.** A person sees the toolbar sitting on the Skills tile. The agent saw a ref with the right name that belonged to a different tile.
- **Reading a form as it is.** A person sees grey placeholder text and knows the field is empty. `read` printed it as content.
- **Scrolling to the top.** A person drags the scrollbar or presses Home. The agent got a short scroll with no warning, and had to repeat it and check each time.
- **Moving tiles.** A person drags once and watches. The agent had to convert units, keep both ends of the gesture inside one image, and not start a drag in the last few pixels at the bottom of the image.

## Recommendations

Ranked by benefit against cost.

1. **Fix duplicate-name reports (#124).** A report that confidently names the wrong control is worse than no report. Match by element identity, not by name counts. High benefit, low to moderate cost.
2. **Read values, not placeholders, and show checked state (#125).** Editors are mostly forms, so this makes `read` usable for recording and verifying form state. High benefit, low cost.
3. **Make scrolls reach their target, or say they fell short (#126).** This alone would have saved about 60 calls. Medium benefit, low cost.
4. **Keep refs through a popup open-and-close cycle (#127), and do not supersede refs on an empty `find` (#128).** Medium benefit, moderate cost. #128's "no matches" message costs very little.
5. **Report geometry in look-image pixels and accept page-look points for `drag --by` (#129).** Medium benefit for editors, low cost.
6. **Report "nothing moved" for gestures that move nothing,** together with #120. Low to medium benefit, low cost.

## Clean-up

The tab was left on the published portfolio, with no editor sheet open. Every Fastfolio sheet that was opened was saved or cancelled. The scratch directory, with its images, scripts, call log and the original-state record, was deleted after the run. The broker's own look images remain in its data directory, as for any session.
