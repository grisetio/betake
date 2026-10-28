# Marked and unmarked `look` used on real visual tasks

Date: 2026-10-28. Evidence, not requirements.

This is a cheap first filter before a proper benchmark. One agent ran the same kinds of visual tasks with `look` in its default marked mode and with `--no-marks`, and recorded what it used and where it went wrong. It is not a verdict on either mode.

## Conditions

| Component | Identifier |
| --- | --- |
| live-web | `6c149f5` on `t3/agent-visual-feedback`, CLI and broker run from the branch's Devenv virtualenv |
| Camoufox browser | 156.0.1-beta.36, the Nix store build that the installed broker uses |
| Add-ons | uBlock Origin 1.75.0 and Consent-O-Matic 1.1.5, both passed through `LIVE_WEB_CAMOUFOX_ADDON_PATH` |
| Python camoufox / Playwright | 0.5.8 / 1.62.0 |
| Agent | Claude Opus 5.5, viewing each saved PNG with its file-reading tool and reading plain CLI output, not `--json` |
| Page images | 1280×724 at 0.89x for every page look |

Isolation. Every `LIVE_WEB_*` path was under owner-only scratch at `.work/dogfood/`. The socket was in a separate owner-only `mktemp -d` folder under `/tmp`. All CLI calls used one fixed `LIVE_WEB_SESSION` and went through a wrapper that logged each command, which gives the counts below. Another agent session was running the Camoufox test suite in the same worktree at the same time, with its own temporary profile and no shared paths.

Session transfer for Fastfolio followed the "Retest after dd5abe3" method in `fastfolio-visual-2026-10.md`:

- `identity.json` was copied.
- `cookies.sqlite` was copied together with its WAL, which was empty. The copy passed `integrity_check`, was filtered to the two `fastfol.io` cookies, checkpointed, and converted to a rollback journal.
- No `storage/default` origin directory was copied.

`open` landed on `/me` signed in. The installed broker and its profile were only read.

Load budget:

| Site | Loads |
| --- | --- |
| Local fixtures | 7 loads, plus 1 that was void because of a fixture bug |
| Home Assistant demo | 1 `open` |
| Excalidraw | 1 `open` |
| Fastfolio | 1 `open`, no reloads, one tab, about 5 minutes |

## Method

The design used matched pairs within one subject. Each task family had two equivalent variants with different targets, one per mode, and the mode that went first alternated across families.

| Family | First | Marked variant | Unmarked variant |
| --- | --- | --- | --- |
| Icon toolbar fixture | marked | click the closed lock | click the star |
| Swatch grid fixture | unmarked | pick magenta | pick teal |
| Canvas bar chart fixture | marked | click the tallest bar | click the shortest bar |
| Home Assistant demo | unmarked | toggle "Flood light" by its icon | toggle "Worktop" by its icon |
| Excalidraw | marked | rectangle tool, `drag` a rectangle | ellipse tool, `drag` an ellipse |
| Fastfolio editor | unmarked | resize "Education" Wide → Square → Wide; move "Contact" into the free cell and back | resize "Selected experiments" Wide → Square → Wide; move it into the free cell and back |

The fixtures were served from `127.0.0.1` and had a visible status line.

- **Toolbar.** 12 icon-only `<button>`s, 28 px, with inline SVG and no accessible names. The set includes both a lock and an unlock icon.
- **Swatch grid.** 24 unnamed 22 px `div`s with `cursor: pointer`. Several are near neighbours: teal, turquoise and cyan; magenta, pink, purple and crimson.
- **Bar chart.** A canvas with 12 bars. The tallest bar is only 3 units above the next.

The agent wrote the fixtures, so each page shuffled its icon order, its swatch order and its chart data on every load. Names lived only in script. Prior knowledge of a layout therefore did not help.

Rules:

- In each attempt, the agent stayed in that attempt's mode.
- After three wrong candidates in one attempt, the attempt was recorded as a failure in that mode. The agent then switched to the other mode to measure the cost of recovering.
- Command counts include verification and exclude the fixture-bug run.
- Before starting, the agent ran `live-web help`, which failed (see Bugs and rough edges), then `live-web --help`, `live-web look --help` and the generated skill.

## Results

"Signal" is what decided the target. Image sizes are those of the PNGs viewed.

| # | Task | Mode (order) | Result | Verified by | Cmds | Looks | Images viewed | Wrong picks | Signal | Hesitation |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| 1 | Toolbar: lock | Marked (1st) | Success | `find text`, then `get text`: "Last clicked: lock" | 6 | 2 | page 1280×724, crop 112×112 | 0 | Drawn tag by position, confirmed by the crop | 6 of 12 tags sat on the icons. The crop's tag read `@e15`, but the caption said `@e5` |
| 2 | Toolbar: star | Unmarked (2nd) | Success | `read` | 4 | 1 | page 1280×724 | 0 | Clean image, then the listing's x ranges | None |
| 3 | Swatches: teal | Unmarked (1st) | Success | `read` | 4 | 1 | page 1280×724 | 0 | Clean image, then the listing's row and column | None |
| 4 | Swatches: magenta | Marked (2nd) | **Failure in mode** | none | 5 | 4 | page 1280×724, 3 crops of 96×96 | 3 candidates, all wrong (violet, crimson, red), none clicked | Colour slivers between tags, then crops | Tags hid almost every swatch, and neighbouring tags overlapped. The magenta-pink mark outline looked like the target colour |
| 4b | Same page, recovery | Unmarked | Success | `read`: "Selected colour: magenta" | 3 | 1 | page 1280×724 | 0 | Listing | None |
| 5 | Chart: tallest | Marked (1st) | Success | `read`: "Clicked: Oct (87)" | 4 | 1 | page 1280×724 | 0 | Raw page coordinates (`click --at`) | None. The one tag sat above the canvas |
| 6 | Chart: shortest | Unmarked (2nd) | Success | `read`: "Clicked: Mar (36)" | 4 | 1 | page 1280×724 | 0 | Raw page coordinates | None |
| 7 | HA: toggle Worktop | Unmarked (1st) | Success | Action report `Worktop Off` → `Worktop 100%` | 3 | 1 | page 1280×724 | 0 | Listing: the unnamed 32×32 button inside the "Worktop Off" card's box | None. There were two "Spotlights Off" cards, but position told them apart |
| 8 | HA: toggle Flood light | Marked (2nd) | Success | Action report `Flood light Off` → `Flood light 100%` | 2 | 1 | page 1280×724 | 0 | Drawn tag on the icon, name read beside it | The tag covered the icon and the "F" of "Flood light" |
| 9 | Excalidraw: rectangle | Marked (1st) | Success | `look` | 10 | 4 | 3 pages, 1 container crop of 1280×724 | 0 | Tag plus the visible "R" shortcut letter. Canvas ref from `find text "Drawing canvas"` | The canvas had no mark, and `drag` needs a ref. Spent 2 `snapshot` and 1 `find` to get one |
| 10 | Excalidraw: ellipse | Unmarked (2nd) | Success | `look` | 5 | 3 | 2 pages, 1 container crop of 1280×724 | 0 | Listing name `"Ellipse"`. The container was listed as `clickable at 0,0 size 1280x724` | Knew from #9 that a ref look must precede `drag` |
| 11 | Fastfolio setup: promo and an abandoned target | Unmarked | n/a | none | 8 | 4 | 3 pages, 1 tile crop of 1280×629 | 0 | none | A delayed Discord promo made `hover` time out. The first target tile was at the viewport top, so its toolbar was off-screen |
| 11a | Fastfolio: resize Selected experiments and restore | Unmarked (1st) | Success, restored | Listing geometry and image, "Saved" | 6 | 3 | 3 pages | 0 | Listing names `"Square (2×2)"` and `"Wide (4×2)"` | None |
| 11b | Fastfolio: move Selected experiments and restore | Unmarked | Success, restored | Listing geometry and image, "Saved" | 6 | 4 | 2 tile crops of 1280×629, 2 pages | 0 | Raw coordinates, converted from the page frame to the crop frame (×3.18) | Unit conversion |
| 12a | Fastfolio: resize Education and restore | Marked (2nd) | Success, restored | Image, "Saved" | 7 | 4 | 3 pages, crop 112×112 | 0 | Drawn tag plus button order remembered from #11a. The crop showed the icon shape | Tags covered the seven 25 px toolbar icons. The crop held two tags, `@e854` and a neighbour's `@e855` |
| 12b | Fastfolio: move Contact and restore | Marked | Success on the second try, restored | Image, "Saved" | 10 | 6 | 3 tile crops of 1280×303, 3 pages | 1 drag that did nothing | Raw coordinates converted (×3.18) | The first press point was where the hover toolbar appears once the pointer arrives. Not a mode effect |
| | Final restore check | n/a | Layout equal to the first look | Listing geometry and image, "Saved" | 2 | 1 | page 1280×724 | n/a | n/a | n/a |

Summary:

- **Success in mode.** Unmarked succeeded in 6 of 6 families and marked in 5 of 6.
- **Commands, excluding the Fastfolio setup row.** Marked used 44 commands and 22 looks; unmarked used 32 commands and 14 looks.
- **Where the extra marked commands went.** Swatch crops (+3 looks), the Excalidraw canvas-ref search (+3 commands), the toolbar crop (+1), and the failed Fastfolio drag (+4, not caused by the mode).
- **Order effects.** Marked went second on Fastfolio and gained from it. Unmarked went second on Excalidraw and gained from it.

## Observations

### Where tags covered needed content

Tags covered content in every dense area:

- **Swatches.** Each label is wider than a 21 px swatch, labels alternate between two rows, and adjacent labels overlap. Colour showed only as slivers. The mark outline is itself a saturated magenta-pink, so the slivers led to three wrong candidates. Excalidraw's Stroke and Background swatches looked the same in marked images.
- **Icon toolbars.** On the fixture, the second row of staggered labels sat on 6 of the 12 icons. On Fastfolio's hover toolbar, every icon except the trash, the current-size pill and the pencil was hidden. With four-digit refs (`@e1001`), labels on that toolbar overlapped and were cut off.
- **Section labels and names.** Excalidraw's "Stroke width", "Sloppiness" and "Edges" headings were covered. So were the first letters of Home Assistant tile names and the "Home Demo" heading.

Tags covered nothing needed on large targets: the canvas chart, Home Assistant cards and Fastfolio tiles.

### Linking the unmarked listing to the image

Linking was easy in every unmarked attempt, with three patterns:

- an x range along one row (toolbar);
- a row and column on a regular grid (swatches);
- containment, picking the small unnamed box inside a named card's box (Home Assistant icon buttons).

No box was misread. The risk did not arise here: nested or overlapping boxes would make containment ambiguous.

The bigger difference was names. The listing carries accessible names that marked images never show: `"Ellipse"`, `"Square (2×2)"` and `"Wide (4×2)"`. In marked mode the agent had to recognise 18–25 px icons, or remember the order from the other mode's run. Where names existed, the listing was a superset of what the tag gave. Where names did not exist (the fixtures), the tag and the listing gave the same ref, but the clean image showed the target's appearance.

Listing length was 67 lines on the Home Assistant dashboard and 56 on Excalidraw. That was not a problem here, but it adds text tokens to every unmarked look.

### Enlarged crops

- **Where they helped.** The 112×112 crop of a 25 px toolbar button showed the padlock clearly. Each 96×96 swatch crop showed its colour, at one look per candidate.
- **Renamed refs.** The crop names the ref differently from the caption: `look @e5` drew `@e15`, and `look @e122 --no-marks` listed `@e123`. The original ref kept working, but which one to use was unclear.
- **Neighbour tags.** A crop of a small button can include a neighbour's tag. The Fastfolio crop showed `@e854` and `@e855`.
- **Inner controls not labelled.** Crops label or list only the ref itself, never the controls inside it. A tile crop showing the full hover toolbar listed one line, the tile. `fastfolio-visual-2026-10.md` reported the same for marked crops.
- **Large elements enlarged too.** A 642 CSS px canvas came back at 1.99x, and 452 CSS px tiles at 2.83x, each 1280 px wide. That was useful for looking, but it moved the frame for `--from` and `--by` by a factor of 3.18 from the page image.

### Whether the caption made the frame clear

- **Page caption.** "image 1280x724 of the page at 0.89x; points without a ref use its pixels" was clear. Both chart clicks by page point landed first time.
- **Ref caption.** "points and offsets for @eN use its pixels" was also clear. But `drag` needs a ref, so every move toward a place seen in the page image needed three steps: a ref look, the ratio of the two "at Nx" values, and a conversion. The agent made this conversion for all 5 Fastfolio drags without error. The Excalidraw container crops were at the page's own 0.89x, so no conversion was needed there.
- **Silent fallback.** When no look of that ref exists, `@REF --at` silently uses CSS pixels relative to the element. The page-level `--at` rejects the same situation with a clear message.
- **Action reports.** Reports give movement in CSS pixels ("moved by +0,-230 px"), a third frame. The same move was −204 in the page image and −649 in the crop.

### Not tied to either mode

- `drag` needs its start point inside a ref. Excalidraw's canvas had no mark in the first two marked looks, and the route found to a ref was `find text "Drawing canvas"`, which returned the full-viewport container. Later looks in both modes showed that container, for a reason not identified: as a thin outline with a corner tag when marked, and as a full-viewport `clickable` when listed.
- Hover-revealed UI can appear under a press point during the glide. That caused the one failed drag (#12b).
- A delayed modal produced a bare `wait_timeout` on `hover` (#11). The earlier report saw the same class of failure.

## Bugs and rough edges

| Command | Output | Note |
| --- | --- | --- |
| `live-web help` and `live-web help look` | `live-web: error: unknown command: help` (exit 2) | Only `--help` works. `look --help` prints `Usage: live-web look COMMAND [ARGS] [OPTIONS]` for a leaf command |
| `look @e5` | `image 112x112 of @e5 at 4x; points and offsets for @e5 use its pixels`, with `@e15` drawn | The crop renames the ref. The same happened in `--no-marks`: `look @e122 --no-marks` listed `@e123 clickable at 0,0 size 1280x642` |
| `click @e122 --at 100,100` with no `look @e122` | `No interactive changes`, exit 0. The click hit the Feb bar | The point was read as element CSS pixels. Page-level `--at` without a look fails with "run look first" |
| `look @e652 --no-marks` | `image 1280x629 of @e652 at 2.83x` | A 452 CSS px tile was enlarged. Help says "enlarged when small" |
| `hover @e630` | `wait_timeout: request exceeded its execution timeout` | A Discord promo appeared after the previous look. The error did not name it |
| `click @e633` (close the promo) | `page changes not observed` | The modal did close |
| `click @e251` | `+ @e260 button "Flood light 100%"` / `- @e181 button "Flood light Off"` | `@e181` came from an earlier look. The latest look had named the card `@e250` |
| `drag @e914 --from 700,60 --by 1301,-649` | Seven lines from `- @e659 button "Remove from page"` to `- @e665 …`, exit 0 | Those refs were about 15 minutes old. Nothing moved, and the report did not say so. `scroll up 1000` also listed `- @e682 …` |
| `click @e683` ("Square (2×2)") | `@e683 moved by -115,+0 px` | This reports the clicked button moving. The resized tile is not mentioned |
| Every fixture click | `No interactive changes` | The status text did change |
| `read` on the toolbar fixture | `[@e43] [@e44]The planning session…` | No line break after a run of unnamed refs |
| `find text "Last clicked"` | `@e16	generic` | Shows no text, so a `get text` was needed |
| Setup | none | The broker reads only `LIVE_WEB_CAMOUFOX_ADDON_PATH`, a path list. A separate `LIVE_WEB_CONSENT_O_MATIC_PATH` is used only by tests |

## Limits

- **One agent.** A Claude model that had read the design and parts of the code during the run, including the frame mapping and `drag`'s inside-the-ref check. A naive agent would probably hit the silent CSS-pixel fallback rather than avoid it.
- **Small n.** Six pairs, one attempt per mode per family. A single failure decides the success count.
- **Carry-over.** Order effects were real: Fastfolio's toolbar order helped the marked run, and Excalidraw's canvas workaround helped the unmarked run. The fixtures were randomised; the public sites were not.
- **The fallback rule** stopped the marked swatch attempt after three wrong candidates. Cropping every cell would have succeeded, at up to 21 more looks.
- **Not measured.** Tokens and latency. Both modes produce images of the same size; unmarked adds a text listing.
- **Public sites only once.** Home Assistant and Excalidraw were each loaded once, and their targets were not hard.

## Recommendations

Ranked by the strength of the evidence here.

1. **Do not let marks hide what identifies small targets.** Place labels outside targets smaller than the label, or stop drawing the alternating second label row over neighbouring targets. When marks overlap heavily, say so in the caption and point to `--no-marks` or `look @REF`. Also reconsider an outline colour that is itself a common UI colour. Evidence: the one outright failure (#4), and the same covering on Excalidraw swatches and on both toolbars.
2. **Print the ref listing in marked mode too, or at least the names.** In this run, every case where names existed favoured the listing. A benchmark should compare tagged image plus listing against clean image plus listing, not image against listing. Evidence: #9, #10, #11a and #12a.
3. **Keep the requested ref in `look @REF` output,** both drawn and listed, and do not draw neighbours' tags in a crop. Evidence: every crop in the run. Low cost.
4. **Reject `@REF --at`, `--from` and `--by` when there is no look of that ref,** as page-level `--at` already does, or state which frame was used. Evidence: one probe, and a likely trap for agents that read points off the page image.
5. **Let `drag` take page-frame points,** and report movement in the latest image's pixels. Every drag needed a ref look and a ×3.18 conversion, and Excalidraw needed a search just to find a ref to drag on. Evidence: #9–#12b.
6. **Enlarge only crops that are actually small,** or keep the page's scale for large refs, so that ref and page frames match more often. Evidence: #11b and #12b.
7. **Carried over from `fastfolio-visual-2026-10.md`, seen again here:**
   - stale refs in action reports;
   - "No interactive changes" when only text changed;
   - `wait_timeout` that does not name a new overlay.
8. **Small fixes:**
   - accept `live-web help`;
   - add the missing line break in `read`;
   - have `find text` show the matched text.
9. **For the benchmark:**
   - Include appearance-identified small targets (swatches, unnamed icon toolbars), named icon toolbars, canvases and drags.
   - Randomise layouts and counterbalance order with more than one agent.
   - Record tokens, wrong clicks and frame conversions.
   - Use agents that have not read the implementation.
