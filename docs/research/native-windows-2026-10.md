# Native windows from a headless browser

Date: 2026-10-29. Evidence, not requirements.

Issues: [#207](https://github.com/grisetio/live-web/issues/207), [#211](https://github.com/grisetio/live-web/issues/211), [#212](https://github.com/grisetio/live-web/issues/212). Follows the [one-tab handoff spike](tab-handoff-spike-2026-10.md#4-other-browser-ui).

## Question

The handoff spike found that a click can put native windows on the user's screen from the headless browser. Which page triggers do that, which change stops each one, and what does the page see afterwards?

## Conditions

| Component | Identifier |
| --- | --- |
| live-web | `741ed70`, launching through `AsyncCamoufoxTransport` with a fresh identity and profile and add-ons disabled |
| Camoufox | pinned `156.0.1-beta.36` |
| Playwright / camoufox | 1.62.0 / 0.5.8 |
| Host | macOS 26.5, Apple M4 Pro |

A loopback fixture held each trigger. A Playwright click opened it. A watcher read the on-screen window list from CoreGraphics every 50 ms, from before the click until four seconds after it, and recorded every new window. Each run started a fresh browser, and every run that opened a native window closed its browser, which removed the window.

## Results

| Trigger | Unchanged launch | With the change |
| --- | --- | --- |
| Click on `<input type=file>` | Open panel on screen, a layer-0 Camoufox window, until the browser exits | A persistent `filechooser` listener: Juggler intercepts the chooser, and nothing opens |
| Button calling `input.click()` on a hidden file input | The same panel | The same interception |
| `navigator.clipboard.readText()` | Paste popup on screen, a layer-101 Camoufox window; the promise stays pending | `widget.macos.native-context-menus` off: nothing on screen, and the promise stays pending |
| `<input type=color>` click, and `showPicker()` | Nothing on screen in three runs. The page receives `input` at once. The spike's 0.7 s window did not reproduce | Unchanged |
| `<input type=date>`, `datetime-local`, `time`, `month`, and date `showPicker()` | Nothing on screen | Unchanged |
| `<select>`, right click | Nothing on screen | Unchanged |
| `navigator.share` | Absent, as in desktop Firefox on macOS | Unchanged |
| `window.print()` | Nothing on screen, but the tab stops taking input for at least 35 s | Filed as [#212](https://github.com/grisetio/live-web/issues/212) |
| `mailto:` link | Mail.app launches and opens two windows on screen | Filed as [#211](https://github.com/grisetio/live-web/issues/211) |

## File choosers

Playwright enables Juggler's `setInterceptFileChooserDialog` for a page while that page has any `filechooser` listener. Juggler then marks the docshell, and `HTMLInputElement` notifies Juggler instead of opening the native picker. Upload's own `expect_file_chooser` adds a second listener, so upload still receives its chooser.

A chooser left unanswered sends no `change` and no `cancel` event, which matches a person who has not yet picked a file. It does not block the next chooser: a second click on the same input, or on the button that opens it, raised a new `filechooser` event, and answering that one gave the page `input` and `change` with the file. Upload therefore answers by opening the chooser again; it does not hold the first one.

## Clipboard reads

`readText()` asks `ClipboardContextMenu.confirmUserPaste`, which opens a menupopup with `isContextMenu: true`. On macOS, native context menus are the default, and an `NSMenu` is drawn by the window server outside Gecko's headless widget. With `widget.macos.native-context-menus` off, Gecko draws the same popup as a XUL popup in the headless window.

What the page saw with the change:

- The first read stayed pending while the agent clicked and typed elsewhere on the page, and a later read stayed pending for the 20 s it was watched. Escape did not dismiss it, because Juggler sends keys to the content document, not to the chrome popup.
- A read from a second tab while the first was pending was refused at once with `NotAllowedError: Clipboard read operation is not allowed.` Firefox rejects it this way because only one paste request can be open.
- After the first tab navigated, the next read stayed pending again. The popup is `locationspecific`, so navigation closes it.

Options rejected:

- **`dom.events.testing.asyncClipboard`.** A testing pref. It grants every read without the button, so the page receives the browser's clipboard, which can hold another site's copied text. The read would also settle far sooner than a person could press the button, which no real Firefox produces.
- **Removing `readText`.** The pref that gated it in older Firefox no longer exists in this build. Removing the function would also make the browser's API surface differ from Firefox 156's.
- **Refusing immediately.** Nothing in Juggler or prefs refuses a read without the popup, short of the testing pref. Refusing from page script would need page-visible changes.

The native context-menu setting is a documented Firefox preference. Pages cannot observe how browser chrome draws a menu, so the change alters nothing a page can measure. The residual signal is behavioural: a page that watches can see input arriving while its read is pending, where a person's click would have dismissed the paste button.

## Recommendations

- Keep the persistent listener and the context-menu preference. The pinned-Camoufox test watches the window list for both.
- Handle external applications ([#211](https://github.com/grisetio/live-web/issues/211)) and printing ([#212](https://github.com/grisetio/live-web/issues/212)) separately. Each needs its own decision about what the page observes.
