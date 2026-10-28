# Verifying the October fixes on Fastfolio

Date: 2026-10-28. Evidence, not requirements.

The second Fastfolio pass (`fastfolio-portfolio-pass2-2026-10.md`) found #144 to #148, and the visual benchmark of the same day (`visual-benchmark-2026-10-28.md`) found #151 to #154. All were closed and deployed by the evening. This pass returned to the same portfolio and reproduced, where the site allowed, the situations each issue described, to see whether the fixes hold on the real site and not only in the pinned-Camoufox fixtures.

## Conditions

| Component | Identifier |
| --- | --- |
| live-web | `8b5a00c`. The deployed package in the Nix store was byte-identical to `src/live_web` at that revision |
| Broker | The user's installed, running broker, used as it was. It was not started, stopped or reconfigured, and its profile was not touched |
| Agent | Claude Opus 5.5 through Claude Code, calling the CLI from the shell |
| Target | `https://www.fastfol.io/me`, the owner's signed-in editor, and the published `https://www.fastfol.io/grisetio`, with the owner's approval. The persona is the fictional Mara Lindqvist from run 1 |

The run took 7 minutes, from 21:33 to 21:40 UTC, in one tab, with two `open` calls on the published page and one on the editor. No page script was used. No challenge, login wall or consent prompt appeared. Every live-web command went through a wrapper that logged its exit status, wall time and output size. Only `help` bypassed it.

The Ask sheet was opened and cancelled once and the Projects sheet twice, and Kelp's project sheet was opened over the Projects sheet and cancelled. Nothing was saved. One tile was moved and moved back. A comparison of the page's widgets query before and after showed all 19 widgets identical in every field except `updated_at`, which the two autosaved drags touched. The owner's hidden entries stayed hidden and untouched.

## Verdicts

| Issue | Situation | Verdict |
| --- | --- | --- |
| #144 | Click and hover behind a sheet with no close control | Works |
| #145 | Hover tiles to show the widget toolbar | Works |
| #146 | Drag a partly visible tile in place and back, and a drag refused after a scroll | Works |
| #147 | Use earlier refs after finds | Works |
| #148 | The Projects sheet's Edit project buttons and a project sheet over it | Works |
| #151 | A command that dismisses an unanswered JS dialog | Not exercised. Fastfolio raised no JS dialog on any safe path |
| #153 | `data` right after `open` | Works |
| #154 | `read`, then `save` from its refs | Works as designed. A separate `save` failure on the avatar was filed as #169 |

### #144: covered refs fail at once

With the Ask tile's sheet open, the click report said, as in pass 2:

```text
dialog "Ask me" is open and 43 controls behind it are inert; it has no close control
```

A click and a hover on tiles behind it each failed in under 0.4 s:

```text
covered_by_modal: @e47 is covered by the modal: dialog "Ask me" is open and 43 controls behind it are inert; it has no close control
```

With a project sheet open over the Projects sheet, a click on the Projects sheet's Save failed the same way in 0.54 s and did not save. In pass 2, the same slip cost 10.4 s per call with `wait_timeout`.

### #145: hover reports the toolbar

Seven hovers covered every case that pass 2 recorded as a miss: a project tile first, the Ask tile after it, the quote tile, and the Toolkit tile followed by the Selected work tile. Every report listed the whole toolbar on the hovered tile, for example on Tidewater:

```text
+ @e53 button "Delete"
+ @e54 button "Square (2×2)"
+ @e55 button "Bar (4×1)"
+ @e56 button "Wide (4×2)"
+ @e57 button "Tall (2×3)"
+ @e58 button "Large (4×4)"
+ @e59 button "Edit widget"
```

When the toolbar moved to the next tile, its buttons came back under new refs, and the old refs failed safely with `stale_ref: element is detached` rather than acting on the earlier tile. `find role button --name "Edit widget"` then listed only the new ref. Three Edit widget refs taken from hover reports each opened the hovered tile's sheet. No `look` was needed after a hover. In pass 2, 5 of 20 hovers needed one.

The report for a moved toolbar listed the removal of only the buttons that did not reappear, such as `- @e54 button "Square (2×2)"`, and not the old Delete or Edit widget. Since those refs fail as detached, this is cosmetic.

### #146: drags

At the top of the editor, the Experience tile was clipped by the bottom edge of the page look (`@e51 … at 358,603 size 382x121`, 178 px tall in full), with its centre in view. That is the shape of pass 2's refused drag. `drag @e51 --by 409,0` ran without scrolling:

```text
@e51 moved by +409,+0 image px
@e52 moved by +0,+204 image px
```

The drag back, with no `look` between, restored both tiles:

```text
@e51 @e141 @e142 @e143 @e144 moved by -409,+0 image px
@e52 moved by +0,-204 image px
```

A drag that had to scroll to reach its ref, and whose drop then lay outside the viewport, was refused, and the error now names the scroll:

```text
invalid_target: the drop point is outside the viewport after the page scrolled down 560 px to bring the ref into view; points from the previous page image no longer apply; run look again and scroll so both ends are visible
```

Its `Try:` lines still offer `snapshot -i` and `find` rather than `look`, which the message itself recommends.

### #147: earlier refs survive finds

In the Ask sheet, `find role button --name Save` and then `find role dialog` re-listed the click report's own refs, `@e66` and `@e64`. `get value` on the Placeholder field's ref from the click report and `read @e64` afterwards gave every field the ref it had in the click report. Tile refs from the first editor `look` kept working through the eight finds in the editor, and hovered and dragged their tiles after six of them. No stale ref came from a find. In pass 2, finds caused 4 of 5 stale refs.

Cancelling a project sheet re-listed the 71 controls of the Projects sheet beneath it as `+ … appeared` (20 lines and `+ 51 more appeared`), under the refs they had before. The refs held, but the report is long for a change that restores an earlier state.

### #148: same-named controls

`find role button --name "Edit project"` in the Projects sheet now ends each line with its row:

```text
@e114	button	"Edit project"	in "Tidewater Client work · Shipped On page"
@e115	button	"Edit project"	in "Field Notes Mobile · Live On page"
@e116	button	"Edit project"	in "Kelp Client work · Shipped On page"
@e117	button	"Edit project"	in "Lumen Atlas Web app · In progress On…"
```

The other five lines named the owner's hidden entries in the same way and are left out here. Clicking `@e116` opened Kelp's sheet over the list, and the report listed the new sheet's own controls:

```text
dialog "Edit project" is open and 113 controls behind it are inert; it has no close control
+ @e118 dialog
+ @e119 button "View"
+ @e120 button "Cancel"
+ @e121 button "Save"
+ @e122 textbox "Title"
```

`find role button --name Save` listed only `@e121`. Only one toolbar existed at a time on this run, so pass 2's pair of `Bar (4×1)` buttons on two tiles did not recur and the box fallback was not exercised.

### #151: JS dialogs

No path used in either Fastfolio pass raises a JS dialog. Cancel and Save close sheets without one. Delete and Remove from page might, but triggering them risks the owner's page, so they were not tried. The fix remains verified only by its fixtures.

### #153: `data` after `open`

On the published page, `open … && data` listed the widgets query at once (0.82 s), with all 19 widgets, among 6 sources. On the editor, where `open` returned after 2.56 s with the title still "Fastfolio", the following `data` took 3.24 s and listed 21 sources, including the widgets query, the theme list and the prompt templates. That is consistent with it waiting for responses in flight. No listing said that anything was still loading, so the bound was not reached.

The editor's listing still repeats polled queries: the subscriptions query appears four times in its 21 entries (pass 2, recommendation 6).

### #154: media refs

The published page's `read` gave no media refs, as intended. The only named image is the avatar, `img "Mara Lindqvist"`, inside the "Meet Mara" button, and media inside a control takes the control's ref. The project covers and the "How a project starts" photo have no accessible name. `look` likewise listed only controls.

`save` on the Tidewater tile's ref from `read` kept the cover in 0.19 s: `image/webp 76678 bytes`, the 1600×1200 original pass 2 saved. Field Notes, and Tidewater again in the editor, saved the same way.

`save` on the avatar failed from every ref: the button from `read` (`@e1`), the image from `find role img` (`@e13`), and the editor's avatar tile from `look` (`@e42`). Each took about 2.25 s:

```text
not_found: the browser could not load the media
```

The image has a plain `src` on the same storage host as the covers and no `srcset`, and was on screen. The covers are CSS backgrounds whose responses the tab held. For the avatar no held response matched, and `save`'s in-page load saw no network response within its 2 s wait. A likely cause is that the browser drew the avatar from its image cache, which the broker had filled in earlier sessions. Without page script, that could not be confirmed. This is a `save` (#106) gap rather than a failure of #154, and is filed as #169.

## Calls against pass 2

| Mini-task | Pass 2 (`498384a`) | This pass (`8b5a00c`) |
| --- | --- | --- |
| Act on a tile behind an open sheet | 2 calls, 20.9 s, both `wait_timeout` | 3 calls, 1.3 s in all, each `covered_by_modal` |
| Hover a tile and act on its toolbar | 20 hovers, 5 incomplete, each followed by a `look`; one wrong editor | 7 hovers, all complete, no `look`; 3 of 3 Edit widget refs opened the hovered tile |
| Open one named project's sheet and find its Save | about 4 calls: `find`, a click chosen by order, `get value` to confirm, `find` for Save | 2 calls: `find` with row text, then the click whose report lists Save and Cancel |
| Use refs after finds | 4 stale refs from finds, 2 extra looks | 0 in 8 editor finds |
| Move a partly visible tile and back | 1 refused drag after a silent scroll, then a `look` and another drag | 2 drags, no `look` between, no scroll |
| Inventory the page right after `open` | Not raced in pass 2. In the benchmark, 1 of 3 runs got `no data` and fell back to `read` and `look` | 1 `data` call on each page, both complete |
| Save a project cover | `read` or `look`, then `save` | The same 2 calls. The avatar cannot be saved (#169) |

| Total | Calls | Time in CLI | Non-zero | Output |
| --- | --- | --- | --- | --- |
| This pass | 67 | 53 s | 13 | 89 KB, of which 54 KB was two deliberate full `data` dumps |

The 13 non-zero exits:

| Cause | Count | Attribution |
| --- | --- | --- |
| Deliberate probes | 8 | 3 covered actions (#144), 2 reads of old toolbar refs (#145), 1 refused drag (#146), and `find role figure` and `get attribute srcset`, which found nothing as expected |
| `save` on the avatar | 3 | live-web (#169) |
| Agent | 2 | A `data --path 0` usage error, and a Cancel ref from an earlier, closed instance of the same sheet, correctly reported `stale_ref` |

## Recommendations

Ranked by benefit against cost.

1. **Let `save` keep images the browser drew from its cache (#169).** The one named image on the portfolio cannot be saved by any ref, and each attempt costs 2 s and an error that does not say why. Medium benefit, moderate cost.
2. **Report a sheet's return to an earlier state briefly.** Cancelling a nested sheet re-lists every control of the sheet beneath. A line such as `dialog "Edit project" closed; dialog "Projects" is active again` with the count would carry the same information. Not filed. Low to medium benefit, low cost.
3. **Point a refused drag's `Try:` lines at `look` and `scroll`,** as its message does. Not filed. Low benefit, very low cost.
4. **Collapse repeated identical sources in the `data` listing,** as pass 2 suggested. Not filed. Low benefit, low cost.
5. **Find a safe JS-dialog check for field passes.** Neither Fastfolio pass can exercise #151. A site with a harmless confirm, such as a settings page that asks before discarding a draft, would let a field pass cover it. Low cost.

## Clean-up

The tab was left on the published portfolio, with no editor sheet open. Every sheet opened was cancelled, and the moved tile was put back, as the widgets comparison confirmed. Nothing was uploaded. The scratch directory, with its call log and the two widget dumps, was deleted after the run. The broker's own look images and the three saved covers remain in its data directory, as for any session.
