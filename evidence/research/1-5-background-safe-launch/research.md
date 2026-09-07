# Background-safe headed Camoufox launch on Apple Silicon macOS

Question: can headed Camoufox on Apple Silicon macOS launch without taking keyboard focus from the current application, and can a production broker enforce that without modifying Camoufox?

Researched 2026-09-06 against current sources.

## Verdict

**No, not with stock Camoufox. Conditional at best.** A broker can remove one of the two known activators (`-foreground`) using Playwright's own API, but per daijro/camoufox#739 the Camoufox build still self-activates when the first browser window is shown, even with `-foreground` removed. The only working unmodified-browser mitigation found is a focus-restore watchdog, which bounds the steal to a sub-second flicker. It restores focus after activation; it does not prevent activation. True prevention (no key focus at all) requires a browser-side change: a Camoufox patch or runtime injection. Neither is broker-enforceable against the stock fetch artifact.

Confidence note: the exact line of Firefox/Camoufox code that performs the window-show activation was not pinned in source. The empirical behavior is documented in daijro/camoufox#739 (open, zero comments, no maintainer response as of 2026-09-06). Treat "requires browser-side change" as strong but not proven until the validation procedure below runs.

## How a headed launch works today

1. `pythonlib/camoufox` builds launch options and passes them straight through to Playwright: `playwright.firefox.launch(**from_options)` (`pythonlib/camoufox/sync_api.py`, `NewBrowser` in `launch()` / `launch_persistent_context()`). So `ignore_default_args` reaches Playwright unmodified, as issue #739 confirmed with `ps`.
2. Playwright's Firefox launcher (`packages/playwright-core/src/server/firefox/firefox.ts`, `defaultArgs()`) passes, for headed mode: `-no-remote -wait-for-browser -foreground -profile <dir> -juggler-pipe -silent`. `-silent` means the initial browser window is not created at startup; Playwright creates windows per context via Juggler.
3. The camoufox release on macOS ships as `Camoufox.app` (`scripts/package.py`), and Playwright spawns the inner binary directly, not via LaunchServices.

So there are three separate moments where focus can move:

- Process spawn (direct exec, no LaunchServices activation).
- Process startup (`-foreground` handling).
- First window show (`new_page()` / `goto()`, roughly t=3.6s in #739's measurement).

## Source evidence: who can activate the app

Pinned Camoufox version at research time: `upstream.sh` says Firefox `152.0.4`, release `beta.31`. Gecko code below is `mozilla/gecko-dev` master (Firefox 152-era).

### 1. `-foreground` → explicit activation at startup

`toolkit/xre/nsAppRunner.cpp` (gecko-dev master, line ~4360):

```cpp
  if (CheckArg("foreground")) {
    // The original process communicates that it was in the foreground by
    // adding this argument.  This new process, which is taking over for
    // the old one, should make itself the active application.
    ProcessSerialNumber psn;
    if (::GetCurrentProcess(&psn) == noErr) {
      ::SetFrontProcess(&psn);
    }
  }
```

The comment describes the relaunch path but the code runs on any startup that carries the flag. `SetFrontProcess` is a deprecated Carbon API; whether it still steals focus on current macOS (14/15/26-era cooperative activation) is not verified from source. Playwright's Firefox argument reference documents `-foreground` as "Start with the browser in the foreground."

Removal is Playwright-upstream-supported: `ignore_default_args: ['-foreground']` is the official opt-out named in microsoft/playwright#41306 and PR #41282.

### 2. Window show → `makeKeyAndOrderFront` (and activation-policy reset)

`widget/cocoa/nsCocoaWindow.mm` (gecko-dev master, `nsCocoaWindow::Show()`, line ~5120):

```cpp
      // We don't want alwaysontop / alert windows to pull focus when they're
      // opened, as these tend to be peripheral indicators and displays.
      if (mAlwaysOnTop || mIsAlert) {
        [mWindow orderFront:nil];
      } else {
        [mWindow makeKeyAndOrderFront:nil];
      }
```

And immediately before that, in the same `Show()` path (line ~5037):

```cpp
    // If we had set the activationPolicy to accessory, then right now we won't
    // have a dock icon. Make sure that we undo that and show a dock icon now
    // that we're going to show a window.
    if (NSApp.activationPolicy != NSApplicationActivationPolicyRegular) {
      NSApp.activationPolicy = NSApplicationActivationPolicyRegular;
      PR_SetEnv("MOZ_APP_NO_DOCK=");
    }
```

Two consequences, both confirmed by #739's observations:

- `LSUIElement=true` in the Info.plist does not survive the first window show. Firefox resets itself to a regular app, which is why the reporter saw the Dock icon appear anyway on direct-binary launches.
- `MOZ_APP_NO_DOCK` (env var honored at startup in `widget/cocoa/nsAppShell.mm` line ~364: `NSApp setActivationPolicy:NSApplicationActivationPolicyAccessory`) is also defeated by the same reset at window show.

`makeKeyAndOrderFront:` makes a window key but does not by itself activate the application per AppKit semantics; activation of a freshly spawned process on first window show is AppKit launch-grace behavior. The code shows a browser window cannot be shown as a non-key window through any flag or pref; `orderFront` is used only for always-on-top and alert windows.

### 3. Juggler focuses the window at page creation

`additions/juggler/TargetRegistry.js` (daijro/camoufox, `newBrowserWindow`, line ~406): after `Services.ww.openWindow(...)` and `waitForWindowReady`, it calls `browser.focus()`. The separate `activateAndRun()` (line ~516) calls `this._window.focus()` before every input-dispatch command, serialized through `globalTabAndWindowActivationChain`. Chrome-context `window.focus()` reaches `nsGlobalWindowOuter::FocusOuter` → `nsFocusManager::RaiseWindow` (line ~3019, `nsFocusManager.cpp`) → `widget->SetFocus(Raise::Yes)` → `nsCocoaWindow::SetFocus` → `[mWindow makeKeyAndOrderFront:nil]`. There is no pref gate for system-privileged callers.

These Juggler calls are inherited from stock Playwright's Firefox build: `browser_patches/firefox/juggler/TargetRegistry.js` in microsoft/playwright has the same `browser.focus()` after window creation and the same `activateAndRun()` with `this._window.focus()`. Camoufox adds the serialized chain with a 30s slot budget, not the focus calls themselves.

### 4. What Camoufox changes

Grepping the Camoufox tree (`patches/`, `additions/`) found no call to `SetFrontProcess`, `activateIgnoringOtherApps`, `makeKeyAndOrderFront`, or any `NSApp.activate`. The closest Chrome-side code is `patches/browser-init.patch`, which sets `sizemode=normal` and calls `window.resizeTo(1280, 1040)` plus optional spoofed-size resizes. None of that is an activation call. So the difference between stock headed Firefox (per Playwright, does not steal focus on current builds even with `-foreground` passed, microsoft/playwright#41306 PR text) and Camoufox (steals at window show, #739) is not attributable to an identifiable patch in the current tree. It may be an interaction (window resizing at first paint, the juggler activation chain timing, or Firefox version drift between Playwright's pinned Firefox and Camoufox's 152.0.4). Upstream has not responded.

## Related upstream state

- daijro/camoufox#739: open, no comments, no response. Reporter's current workaround is an external watchdog that re-activates the previously focused app whenever Camoufox becomes key, polling with a 0.25s AppleScript `AXMain` poll.
- microsoft/playwright#41306 (feature request, open): confirms Chrome-only scope; PR #41282 (`createPagesInBackground`) was closed unmerged 2026-09-06 state check. For Firefox the issue text says stock headed Firefox no longer steals focus and that `ignoreDefaultArgs: ['-foreground']` is the available opt-out.
- microsoft/playwright#4822 (the original 36+ thumbs-up request): closed.
- Playwright does not support connecting to an already-running Firefox over CDP; the Juggler pipe transport requires Playwright to spawn the process itself. This rules out launching via LaunchServices and attaching later.

## Candidate mechanisms, classified

Prevention vs restoration: methods 1 and 2 aim to prevent activation. Method 3 accepts activation and restores focus. Method 4 is process-level; methods 5 and 6 are negative findings from source.

| # | Mechanism | Class | Prevents or restores | Result |
|---|-----------|-------|----------------------|--------|
| 1 | `ignore_default_args=["-foreground"]` | Playwright-upstream-supported | Prevents the startup `SetFrontProcess` only | Necessary but empirically insufficient for Camoufox (#739 verified) |
| 2 | Focus-restore watchdog (`NSWorkspace.didActivateApplicationNotification` or AX/frontmost polling, then re-activate previous app) | Third-party, empirically verified by #739's author | Restores, bounds steal to sub-second flicker | Works; not prevention; needs Accessibility/Automation permission |
| 3 | `MOZ_APP_NO_DOCK=1` env (accessory policy at init) | Source-supported (nsAppShell.mm), untested | Prevents, briefly | Defeated by `nsCocoaWindow::Show()` policy reset at first window show; expected to fail |
| 4 | `open -g` / `open -jg Camoufox.app --args ...` ("Do not bring the application to the foreground", `man open`) | Source-supported (man page), untested | Prevents launch-time LS activation only | Incompatible with Playwright's Juggler pipe (Playwright must spawn); does not address window-show activation |
| 5 | `LSUIElement=true` Info.plist patch | Source-supported, empirically tested | Prevents | Refuted: Firefox resets policy to Regular in `Show()`; #739 observed no effect and the Dock icon appearing anyway |
| 6 | Cross-process activation denial (make another process accessory, block its `activate`) | Rejected | Prevents | No public macOS API. `NSRunningApplication.setActivationPolicy` is self-only per Apple docs. Cooperative activation on macOS 14+ restricts, but does not let a third process veto, another app's self-activation |
| 7 | DYLD_INSERT_LIBRARIES shim that re-asserts accessory policy (or swizzles `makeKeyAndOrderFront`) after `Show()` resets it | Third-party, untested | Prevents | Requires code injection into a signed browser bundle, likely re-signing; counts as modifying Camoufox; brittle across releases; excluded by the "without modifying Camoufox" constraint |
| 8 | Camoufox patched headless mode (renders as headed, no real window) | Upstream-supported (README: headless patched to look like a real window) | Prevents | Not "headed" in the OS sense; a candidate if the headed requirement exists only for anti-bot realism. Virtual display fallback is Linux-only |

A patch that would genuinely fix it upstream (for Camoufox maintainers, not the broker): gate the `makeKeyAndOrderFront` in `nsCocoaWindow::Show()`/`SetFocus()` behind a flag, pref, or env, and skip the activation-policy reset when the policy is accessory. That is a browser modification.

## Can a production broker enforce this without modifying Camoufox?

Partially, and only for the soft definition.

- The broker can enforce `-foreground` removal on every headed launch. That is a mechanical gate in runtime code (per `docs/decisions.md` conventions, verify via the spawned command line, not just the launch call), and it is Playwright-supported. It is necessary but demonstrably not sufficient.
- The broker cannot prevent the window-show self-activation of the stock build. No flag, pref, env var, or launch method found survives `nsCocoaWindow::Show()`.
- The broker can enforce a bounded-steal guarantee with a watchdog: record the frontmost app before launch, watch for Camoufox activation, re-activate the previous app. This is a documented empirical workaround, but it changes the guarantee from "no activation" to "activation duration under the poll interval". It also needs Accessibility or Automation permission and, on macOS 14+, its own `activate` calls are subject to cooperative activation, so use System Events `set frontmost of process ... to true` or re-launch `open -g`-style activation of the recorded app and verify empirically.
- If the product requires zero keystrokes lost, the honest options are: run Camoufox headless (patched to look headed), or require a modified Camoufox build, or run on a machine/session where focus loss is acceptable.

## Risks

- Watchdog race: the poll interval is also the maximum focus-steal window; keystrokes typed in that window land in the browser. A typed-keystroke can also trigger Juggler's `activateAndRun` path during input dispatch, causing repeated steals, not just one at launch.
- Permission prompts: the watchdog needs Accessibility (System Events) or Automation (Apple Events) approval; TCC prompts are themselves intrusive on a shared machine.
- `-foreground` removal is fingerprint-neutral (it never reaches the page), but `MOZ_APP_NO_DOCK`/accessory experiments change app-level OS behavior and could interact with detection heuristics that check window activation state. Report any observed detection deltas per target; do not assume stealth.
- Injection-based fixes (mechanism 7) invalidate code signatures, break on every browser fetch, and would constitute modifying Camoufox; also a fingerprinting risk if the shim is discoverable from inside the page.
- gecko-dev master is Firefox tip, not the exact Camoufox 152.0.4 tree; line numbers are approximate, behavior could differ. The Camoufox source greps are against `daijro/camoufox` at `152.0.4-beta.31` main.

## Minimal validation procedure (explicit, opt-in, on the user's machine)

Needs: an Apple Silicon Mac with the user actively working in another app, Camoufox cache present (`~/Library/Caches/camoufox`), Python with playwright + camoufox available via `uv run --with`. This launches headed browsers and will steal focus; do not run unattended without the user's consent.

1. Instrument. Small `uv run --with pyobjc-framework-Cocoa python` script recording `NSWorkspace.frontmostApplication` at 10 Hz (or subscribing to `didActivateApplicationNotification`), logging pid, bundle id, and timestamp. Baseline: frontmost stays the user's app.
2. Stock baseline. `playwright.firefox.launch(headless=True)` replaced by a headed stock Firefox (from `nix shell`-installed playwright browsers or `uv run --with playwright playwright install firefox`) launched with `ignore_default_args=["-foreground"]`, `new_page()`, `goto example.com`. Expected per Playwright: no frontmost change. Record either way; this isolates browser-build differences.
3. Reproduce Camoufox. `AsyncCamoufox(headless=False, os="macos", ignore_default_args=["-foreground"])`, `new_page()`, `goto`. Compare with and without `ignore_default_args`. Success criterion for #739's claim: camoufox pid becomes frontmost at window show in both runs. Also log the delta (launch to activation) and how long it stays frontmost.
4. Launch-method isolation. `open -g -a ~/Library/Caches/camoufox/*/Camoufox.app --args -no-remote -wait-for-browser -profile <tmp> <url>` without Playwright. If the window still activates, the steal is in the browser, independent of how Playwright spawns it. If it does not, focus the remaining work on the Juggler window-creation path.
5. Accessory attempt. Run step 3 with `MOZ_APP_NO_DOCK=1` in the environment. Expected per source: Dock icon appears and policy resets at window show; record whether focus is still stolen.
6. Watchdog. If steps 3 confirm activation, run the watchdog variant (record previous frontmost, re-activate on Camoufox activation) and measure max steal duration over 20 launches. Success criterion: bounded, under one poll interval, and keystroke loss zero over the run.
7. Archive results in `docs/research/` with per-target detection observations if any site checks are added later.

Decision rule from the results: if step 4 shows activation from the browser regardless of launch method, a broker cannot enforce background-safe headed launch without modifying Camoufox; adopt headless-by-default for unattended shared-machine operation plus the optional watchdog, and subscribe to #739 for an upstream fix.
