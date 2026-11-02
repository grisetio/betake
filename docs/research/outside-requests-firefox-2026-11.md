# Outside requests on Firefox

Date: 2026-11-02. Evidence, not requirements.

Issue: [#299](https://github.com/grisetio/live-web/issues/299). Answers the Firefox half of [#211](https://github.com/grisetio/live-web/issues/211) and [#212](https://github.com/grisetio/live-web/issues/212). Builds on `native-windows-2026-10.md`.

## Question

A page can ask the browser to reach outside itself: open another application, print, pick a colour, or save a file. Camoufox launched Mail.app for a `mailto:` link and froze the tab on `window.print()`. Which hooks does the privileged Experiment have in the patched Firefox, what does live-web do with each request, and what does the page see afterwards?

## Conditions

| Component | Identifier |
| --- | --- |
| live-web | Branch `firefox-dialogs-downloads-299` |
| Patched Firefox | `159.0`, build `20261101031749`, source `9a2dc53c369c7ae5172018b35988e1d2ffeff402`, headless |
| Fixture | Loopback page with a `mailto:` link, a link to an unregistered scheme, a `window.print()` button, file, colour, date and select controls, and a clipboard read. It logs `pagehide`, `beforeunload`, `beforeprint`, `afterprint`, visibility changes and how long `window.print()` blocked |
| Watcher | `tests/macos_windows.py` window list and the process table every 50 ms, for 2 s after the last action |
| Host | macOS 26.5 (25F71), Apple M4 Pro |

## Hooks

| Request | Where Firefox sends it | What live-web replaces |
| --- | --- | --- |
| Scheme with an OS handler, such as `mailto:` | `nsExternalHelperAppService::LoadURI` calls `@mozilla.org/content-dispatch-chooser;1` `handleURI` | A chooser that reports the scheme and opens nothing |
| Scheme with no handler | `nsExtProtocolChannel` fails with `NS_ERROR_UNKNOWN_PROTOCOL` before any chooser. The docshell reports nothing to page-triggered loads, so pages cannot enumerate installed protocols (bug 1528305) | Nothing is replaced. The Experiment reads the failure from `WebNavigation.onErrorOccurred` and reports the scheme |
| `window.print()` | `BrowserDOMWindow` calls `PrintUtils.handleStaticCloneCreatedForPrint` with `isForWindowDotPrint`, which opens the tab-modal `print.html` preview. The page's event loop spins until the preview closes | A wrapper in each browser window reports the request and closes the preview after 1 to 2 s. `print.prefer_system_dialog` and `print.always_print_silent` stay false, so the macOS print panel is never reached |
| `<input type=color>` | Parent-process `@mozilla.org/colorpicker;1`. On macOS `nsColorPicker` opens `NSColorPanel` and is not headless-aware | A picker that never answers |
| Download | `@mozilla.org/helperapplauncherdialog;1` `promptForSaveToFileAsync` | A saver that writes into a 0700 folder in the profile. `DownloadIntegration` refuses to launch or reveal any file |

## What the page sees

| Trigger | Page events | Report | On screen or started |
| --- | --- | --- | --- |
| `mailto:` link | None. No navigation | `external_apps: [{scheme: mailto, opened: false}]` | Nothing |
| Unregistered scheme link | `beforeunload` only, as in stock Firefox with no handler installed | `external_apps: [{scheme: x-live-web-unknown, opened: false}]` | Nothing |
| `window.print()` | `beforeprint`, then `print()` blocks for 1 to 2 s, then `afterprint`, then `print()` returns | `print: cancelled` | Nothing. The tab takes the next click |
| Colour control | No `input`, no `change`. Matches a person who has not picked yet | No change | Nothing |
| Date control and select | Firefox draws both inside the headless window | No change | Nothing |
| Clipboard read | Pending, as in `native-windows-2026-10.md` | No change | Nothing |
| All of the above in one sweep | `beforeunload beforeprint afterprint print-returned` | Each request as above | Nothing in every run |

## Choices

- **Refuse, do not pretend.** A page cannot tell whether Mail opened. Reporting the scheme lets the agent tell the user to follow the link themselves. Opening nothing keeps the user's screen and other applications untouched.
- **Close the print preview after a person's delay.** Firefox's own preview, cancelled, gives the same `beforeprint`, `afterprint` and return as a person who pressed Cancel. Closing at once would let `print()` return faster than any person. A silent print would send a job to a printer.
- **Leave the colour picker unanswered.** Camoufox gave `input` at once, which no person produces. An unanswered picker matches the file chooser outside an upload.
- **Refuse unattributed downloads.** A download whose browsing context belongs to no live-web tab is cancelled, so nothing lands in Firefox's default folder.

## Residuals

- A person whose Mail opened would see the page lose focus. Headless Firefox sends no `blur`.
- `beforeunload` prompts are not held as dialogs.
- `file:` links handed to `LaunchLocalFile`, and the download notification `DownloadPlatform` posts through the macOS distributed notification centre, were not exercised.
- Camoufox still launches Mail and freezes on print, so #211 and #212 stay open for it.

## Recommendations

- Keep the four Firefox hooks in the Experiment. `tests/test_camoufox_firefox_outside_requests.py` watches the window list and the process table for every trigger.
- Record the choice of what a page observes in `docs/decisions.md` once Camoufox's behaviour for #211 and #212 is settled, so both engines answer the same way.
