# Visual commands on a signed-in Fastfolio editor

Date: 2026-10-28. Evidence, not requirements.

This fills the gap left in `clickable-detection-2026-10.md`, which could not check the signed-in fastfol.io editor. It also tests `look`, `click --at`, `drag` and `press` without a ref on a real editor, not the benchmark fixture.

## Conditions

| Component | Identifier |
| --- | --- |
| live-web | `038ad67` on `t3/agent-visual-feedback`, CLI and broker run from the branch's Devenv virtualenv |
| Camoufox browser | 156.0.1-beta.36, the Nix store build that the installed broker uses |
| Add-ons | The installed uBlock Origin 1.75.0 and Consent-O-Matic 1.1.5 |
| Python camoufox / Playwright | 0.5.8 / 1.62.0 |
| Target | `https://www.fastfol.io/me`, the owner's paid editor, with the owner's approval to edit and restore |

Session transfer. The installed broker and its profile were not stopped, reconfigured or written. An isolated broker ran with every `LIVE_WEB_*` path under owner-only scratch. Its profile was seeded with three things from the installed profile:

- `identity.json`, so the site saw the same device as the user's real broker.
- `cookies.sqlite`, copied byte for byte, then filtered to the two `fastfol.io` cookies. Its WAL was empty, so the copy was consistent.
- The `https+++www.fastfol.io` origin directory under `storage/default`.

That was enough. `open` landed on `/me` signed in, with no login redirect and no challenge. The broker was stopped with SIGTERM, which confirmed its browser had exited. All copies were then deleted.

Load budget: one `open`, no reloads, one tab, about 45 minutes. No page script was used: only `open`, `look`, `read`-family observations, `find`, `get`, `hover`, `click`, `drag` and `press`.

## Editor structure seen from outside

- The tiles are DOM elements in a CSS grid, not a canvas. Each tile is a `div` with Tailwind classes ending in `cursor-grab active:cursor-grabbing`, with no role, `tabindex`, `draggable` or ARIA attributes. Inline custom properties (`--ff-tile-bg`, `--ff-tile-radius`, and so on) carry the theme.
- The grid has 8 columns at about 101 px pitch with an 8 px gap. The toolbar names the size presets Mini 1×1, Square 2×2, Bar 4×1, Wide 4×2, Tall 2×3 and Large 4×4.
- In edit mode, each tile's own content (the image, the "View" and "Follow" pills, the ask box) is rendered as disabled buttons and an unref'd textbox, so the tile receives the input.
- Hovering a tile shows a floating toolbar: remove, the size presets, and "Edit widget". The toolbar sits outside the tile's subtree; on the left tile it overhangs the tile edge.
- "Edit widget" opens a bottom sheet with a grab bar, Cancel and Save, segmented radios, and Background, Text and Border colour pickers. Each picker has named swatches, a custom saturation area, a hue slider and a hex field.
- The sidebar is the shadcn/ui Sidebar (`data-sidebar="rail"` and `"trigger"`, both named "Toggle Sidebar"). The page autosaves and shows a "Saved" status.
- No iframes and no shadow roots on the page.
- Drag library: not identifiable from outside. There are no dnd-kit announcements or `aria-describedby`, and no react-grid-layout or gridstack class names on the tile. Wrapper elements cannot be inspected without a ref.

## `look` coverage

There were 23 marks after the promo was dismissed. 17 came from the accessibility tree: the sidebar links and settings, Discord, account, the two "Toggle Sidebar" buttons, "View Portfolio" and "Add Widget". The other 6 were tiles found by their `cursor-grab` cursor. Without the cursor rule, no tile would have been reachable.

| State | Visible clickables without a mark | Cause |
| --- | --- | --- |
| Default editor | Tile content: the image, "View" and "Follow" pills, social icons, the ask box and its submit arrow, and timeline nodes | Other: disabled in edit mode. Correct omission; clicks land on the marked tile |
| Default editor | A sidebar settings button clipped by the sidebar's scroll area to a sliver | Other: clipped. Correct omission |
| Hovered tile | None. All seven toolbar buttons were marked | None |
| Edit sheet | None. Every segmented radio and colour button was marked | None |
| Colour picker | The custom saturation area | Handler only, probably. The tree has the hue `slider` and the hex textbox but no saturation control, and the area got no mark |
| **Total** | 1 real miss | handler only 1, iframe 0, open shadow 0, closed shadow 0, hidden input 0, other 0 |

Two timing failures cost more than detection misses:

- The first `look` came back clean, but a Discord promo appeared a moment later and made the whole page inert. The next `snapshot -i` showed 45 `[no-ref]` controls behind it.
- A `look` taken while the edit sheet was closing marked 2 refs instead of 23.

Neither result said the page was still changing.

Label legibility: on the hover toolbar (seven 26 px icons) and the sheet's S/M/L and Sans/Serif/Mono radios, `@eNNN` labels cover the neighbouring controls. The image cannot show which icon a ref belongs to. `look @REF` on the tile does not help, because the crop labels only the ref itself, not the controls inside it. `snapshot -i` gave the names.

## Editing task

The task: resize one tile and restore it, move one tile and restore it, and recolour one tile and restore it.

| Step | Commands | Result |
| --- | --- | --- |
| Dismiss promo | `look`, `click @close` | Worked. The action report listed about 40 lines of `+ link`, `+ button` and `- @e… button`, including no-ref entries and refs from older observations |
| Find tile controls | `hover @tile` | Worked. The report named the seven toolbar buttons |
| Resize Wide → Square | `find role button --name "Square"` | Printed nothing and exited 0. The name must match exactly: `"Square (2×2)"` worked |
| | `click @square`, `look` | Worked. The report said "No interactive changes", but the image showed the tile at 2×2 |
| Restore Square → Wide | `find`, `click @wide`, `look` | Worked, confirmed by image |
| Resize by point | `look @title`, `click @crop --at 196,17` on the Bar icon | **Failed** with `wait_timeout` after the full deadline, with no reason given. Nothing changed |
| Move a 2×2 tile into two empty 2×2 cells | `drag @tile --by 613,0` | **Failed.** No movement |
| Move onto another tile | `drag @tile @othertile` | **Failed.** No movement |
| Move a tile with no inner button | `drag @title --by -204,0` | **Failed.** No movement |
| Recolour the title tile | `click @edit`, `click @background`, `click @green`, `press Escape`, `find Save`, `click @save`, `look` | Worked. The tile turned green and saved. `press Escape` without a ref closed only the picker, and reported "page changes not observed" |
| Restore colour | The same path with "None", then `wait --text`, `look` | Worked. Layout, sizes and colours matched the first image, and the status read "Saved" |
| Point click inside a ref's subtree | `look @tile`, `click @crop --at 385,184` | Worked. It selected the tile |

Final state: the portfolio matches its starting layout, sizes and colours. One hidden detail could not be checked without page script: the picker's custom hex field showed the last chosen colour after reverting to None.

## Failures and causes

**`click --at` on a point covered by an overlay outside the ref.** `CamoufoxDriver.click` with a point first runs `element.click(trial=True, position=…)`. Playwright's hit-target check requires the topmost element at that point to be the ref or one of its descendants. Fastfolio's toolbar is a sibling layer above the tile, so the trial kept retrying until the request deadline. The same command worked when the point fell on the tile's own content. Floating toolbars, tooltips and handles are the common case for `--at` in editors, so this blocks the feature's main use.

**`drag` on Fastfolio's grid.** The driver presses, holds for 40–120 ms, glides in 14–22 steps of 8–24 ms each, settles for 80–200 ms, and releases. That reorders the benchmark fixture, but it moved nothing here in three attempts: into empty cells, onto a tile ref, and from a tile without a disabled inner button. In every attempt the hover toolbar stayed on the source tile, even when the pointer ended over another tile or a gap. That suggests the page captured the pointer on press, so it saw the gesture but did not treat it as a drag. The likeliest cause is an activation rule the gesture does not meet: a press-and-hold delay longer than 120 ms that is cancelled by early movement, which is a common sortable-library default. Other possible causes are a needed pause at the destination, or an editor rule that refuses free moves. These cannot be told apart without page script or an adjustable hold. The CLI has no hold option.

**Refs superseded by every observation.** Every `look`, `snapshot` and `find` replaces all earlier refs for the tab, and the same element gets a new number each time. Refs reached `@e873` during the session. Inspecting a mark-only tile ref with `get attribute` after a `snapshot` returned `stale_ref` 12 times. A mark-only ref also cannot be recovered through `snapshot` or `find`, because the tile has no role or name.

**Thin action reports for visual edits.** Resizing reported "No interactive changes", and a ref-less `press` reported "page changes not observed". Opening or closing a modal produced dozens of unnamed `+ link` and `- button` lines. In each case, a `look` was the only reliable check.

**Smaller costs.**
- `find` with no match prints nothing.
- `get attribute` reads one name per call: probing for library hints took 40 calls.
- `look` gives no sign that a transition or a delayed dialog is in progress.

## Recommendations

Ranked by benefit against cost. None adds a new page-visible signal.

1. **Make `click --at` accept whatever is topmost at the point.** The agent chose the point from the image, so check only that the point is inside the ref and the viewport, then press there. When the topmost element is outside the ref, either click anyway, or fail at once and name the covering element and its ref. Never retry to the deadline. High benefit, low cost.
2. **Give `drag` an activation hold and a pause before release.** For example, a hold of about 250–400 ms with sub-tolerance jitter before moving, and a pause over the destination before the release. Make the hold the default or an option, chosen by a lab fixture that uses delay-activated sorting with pointer capture. Then re-test Fastfolio with one session. High benefit for editors, low to moderate cost.
3. **Let `look` settle before capturing.** Wait for running CSS transitions and animations, or a short quiet period, as navigation already does, and say when marks were taken mid-transition. This fixes the closing-sheet image. The delayed promo needs the agent to look again, which the image already prompts. Medium benefit, low cost.
4. **Report "no matches" from `find`,** and either match names by case-insensitive substring or say that the match is exact. Medium benefit, very low cost.
5. **Keep labels legible on dense controls.** Place labels to avoid covering neighbouring marks, and let `look @REF` label the refs inside the crop, so an agent can zoom into a toolbar. Medium benefit, moderate cost.
6. **Collapse modal churn in action reports.** Summarise it as, for example, "dialog opened, 45 controls behind it are inert", drop unnamed no-ref lines, and do not list refs from superseded observations. Add a geometry note, such as "@e… resized", when marked boxes change. Medium benefit, moderate cost.
7. **Keep a ref stable for the same element across observations.** Then `look` refs survive a `snapshot`, and reports can name what changed. High benefit, but moderate to high cost, and it touches the observation engine's staleness model.
8. **Add a `get attributes @REF` that lists names with truncated values.** Low benefit, low cost.
9. **Do nothing yet about the saturation area.** It is one handler-only miss, and the hex field it sits next to does the same job with exact input. This agrees with recommendation 5 of `clickable-detection-2026-10.md`.

## Retest after dd5abe3

Date: 2026-10-28. The same editor and owner approval, with live-web at `dd5abe3`. The browser and add-ons were the same as in the first test.

Session transfer. The method was the same, except for the cookies. The installed broker was running, and its `cookies.sqlite-wal` was not empty. So the database and its WAL were copied together into owner-only scratch under `.work/fastfolio-retest/`. The copy passed `integrity_check`. It was then filtered to the two `fastfol.io` cookies, checkpointed, and converted to a rollback journal. The real profile was only read. The broker socket was placed in a separate owner-only `mktemp -d` directory under `/tmp`, because a socket path in the worktree exceeds macOS's 104-byte limit. That directory held only the socket. `open` landed on `/me` signed in. There was one `open`, no reloads, one tab and about 10 minutes of use.

| Step | Commands | Result |
| --- | --- | --- |
| First view | `open`, `look` | The settled `look` captured the Discord promo on the first try. In the first test, the promo appeared after a clean image |
| Dismiss promo | `click @close`, `look` | Worked, with a one-line report. That `look` marked only the 6 tiles and "Add Widget", not the sidebar or "View Portfolio". The next `look` marked all of them |
| Show toolbar | `hover @experience`, `look @experience` | Worked. The report named the seven toolbar buttons |
| Toolbar click by point | `click @crop --at 196,17` on the Bar icon | **Worked** in 1.6 s. Experience went from Wide 4×2 to Bar 4×1, confirmed with `look`. The report said "No interactive changes" |
| Undo | `look @tile`, `click @crop --at 226,17` on the Wide icon | Worked in 1.4 s. The tile was back at 4×2 |
| Drag onto a tile | `drag @findmeonline @experience` | **No movement**, in 2.7 s. The hover toolbar ended on Experience, the target, so the pointer arrived. In the first test, it stayed on the source. That `look` also left the visible toolbar unmarked |
| Drag into an empty cell | `drag @findmeonline --by 0,205` | **Worked.** The tile moved into the empty 4×2 cell to the right of Education |
| Drag back | `drag @findmeonline --by 0,-205` | **Worked.** The tile returned beside Experience. The page had scrolled 330 px during the drag |
| Final check | `scroll up 1000`, `look` | The layout matched the first image: avatar, name, ask bar, Experience and Find me online, then Education. The status read "Saved" |

Findings:

- **`click --at` fix confirmed.** Points on the hover toolbar, which sits above the tile in a sibling layer, now press the topmost control promptly.
- **The press-and-hold `drag` moves tiles on this grid.** The first test's three failures came from the gesture, not from page script. Dropping onto an occupied tile still did nothing, even though the same gesture succeeded into a free cell and the pointer reached the target. The likeliest cause is an editor rule that accepts only free cells. The editor does not swap tiles.
- **`look` settling fixed the delayed promo.** It did not fix the dialog-close case. The first `look` after dismissing the promo missed the sidebar and header controls. The likely cause is that the page was still inert or mid-transition without any running animation. This matches the earlier closing-sheet failure.

Still awkward:

- Every resize and drag reported "No interactive changes", so a `look` was the only check. This is recommendation 6.
- A `drag` can scroll the page, and nothing says so. The next image is offset with no warning.
- The `scroll` report listed removed refs from superseded observations (`- @e10 …`).

Restored state: the tile sizes and order match the starting layout, with the status "Saved". The only edits were one resize and one move, each made and then reverted. The scratch broker was stopped with SIGTERM, and its browser process tree exited. `.work/fastfolio-retest/` and the socket directory were deleted. The process list showed only the installed broker and its browser.
