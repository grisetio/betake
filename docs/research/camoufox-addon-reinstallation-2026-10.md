# Camoufox add-on reinstallation and navigation stalls

Investigation: 2026-10-15. Evidence, not an accepted implementation decision.

## Finding

The reproduced stall is a Camoufox add-on lifecycle failure, not an ordinary uBlock filtering decision. Creating Playwright pages repeatedly reinstalls the same temporary uBlock Origin add-on. Overlapping extension shutdown/startup leaves blocking Gecko webRequest startup callbacks pending. Gecko suspends HTTP channels while awaiting those callbacks, so navigation times out before the local server receives a request, although page JavaScript remains responsive.

This was reproduced using Camoufox 152.0.4-beta.30, uBlock Origin 1.75.0, Python camoufox 0.5.6 and Playwright 1.62.0 on macOS. It establishes the mechanism in an isolated reproduction, not the internal state of the earlier managed-browser outage.

## Source chain

1. Juggler opens a separate browser window for each new page: [`TargetRegistry.js`, lines 339–390](https://github.com/daijro/camoufox/blob/v152.0.4-beta.30/additions/juggler/TargetRegistry.js#L339-L390).
2. Camoufox's per-window initialization reads the configured add-on paths and calls `AddonManager.installTemporaryAddon` without a browser-wide installation guard: [`browser-init.patch`, lines 136–142](https://github.com/daijro/camoufox/blob/v152.0.4-beta.30/patches/browser-init.patch#L136-L142) and [233–238](https://github.com/daijro/camoufox/blob/v152.0.4-beta.30/patches/browser-init.patch#L233-L238). The resulting packaged code is `browser/omni.ja!chrome/browser/content/browser/browser-init.js:591–597,688–692`.
3. Installing the same temporary add-on ID again is not a no-op. The existing-addon branch invokes `BootstrapScope.update`, shutting down and starting the WebExtension again: `omni.ja!modules/addons/XPIInstall.sys.mjs:4819–4834,4906–4973`, `modules/addons/XPIProvider.sys.mjs:2240–2304,2359–2409`, and `modules/Extension.sys.mjs:3210–3259`.
4. Gecko's parent webRequest callback awaits background wakeup and then returns `fire.sync(event)`: `omni.ja!chrome/toolkit/content/extensions/parent/ext-webRequest.js:44–58`. Removing the registered listener does not cancel an invocation already awaiting wakeup (`117–126`).
5. For blocking callbacks, Gecko suspends the network channel and awaits the returned promise. The normal resume occurs only after those awaits finish: `omni.ja!modules/WebRequest.sys.mjs:947–952,974–1002,1146–1149`.

Archive references above are to the immutable tested app:

`/nix/store/cnbcgyn01lfyyymac43k7f85ppab4z4y-camoufox-browser-152.0.4-beta.30/Camoufox.app/Contents/Resources/`.

The unmodified tested add-on was `/nix/store/vhn7n1bzrbjwxmr68dkd649f002vfxrn-ublock-origin-1.75.0`.

## Controlled observations

All browser processes used fresh disposable profiles, a synthetic browser identity, and loopback HTTP navigation. The managed browser, its profile, authentication data, configuration and service were not accessed or changed during this investigation.

The probe opened 16 pages, attempted eight sequential navigations across them, closed the extra pages, and navigated again. Each navigation had a five-second deadline. Browser-copy instrumentation logged callback registration, removal, background wakeup, promise settlement and channel suspension; it did not substitute callback results.

| Experiment | Observation |
| --- | --- |
| Unmodified browser with diagnostic copy of uBlock | Repeated background startup/unload; navigation stalled with no server request and working page evaluation. |
| Repacked browser retaining repeated installation; unmodified uBlock | Cycles 0–3 passed; cycle 4 and post-close navigation stalled with no server request. |
| Same instrumented browser, installation guarded once per fresh profile; unmodified uBlock, two runs | One installation per run; all eight navigations and post-close navigation returned HTTP 200. Active uBlock webRequest callbacks handled the requests. |
| Repeated installation restored; unmodified uBlock, two queue-instrumented runs | Navigation stalled again, in each run after one successful cycle. |

In the second experiment, request 25 encountered two primed uBlock `onBeforeRequest` listeners whose policies were already inactive. Both listeners were unregistered while awaiting background wakeup. Both then resumed, called `fire.sync`, and returned promises with no observed resolution or rejection through the navigation timeout and browser shutdown. The channel logged two blocking results, suspension, and no subsequent resolution/resume. The server received no request for that navigation.

This isolates a Gecko-owned startup-listener promise rather than uBlock's current request suspension queue. A separate extension-instrumented run also observed a current uBlock callback returning an allow result with suspension depth zero while navigation remained stalled.

## Deeper queue race and limits

Gecko's primed listener closes over one `primed.pendingEvents` queue, but checks only whether the mutable `listener.primed` field is truthy before enqueueing. Re-priming can replace that field with another object. An old callback can therefore enqueue into an obsolete queue even though the new queue is the one conversion or cleanup will drain. See `omni.ja!modules/ExtensionCommon.sys.mjs:2555–2589,2642–2670,2859–2874`.

Queue identity instrumentation directly observed this mismatch in both later runs: the captured prime and current prime differed, and events entered the old queue. However, those mismatch observations occurred during shutdown, after the navigation deadlines. Before shutdown, some callbacks were still awaiting background wakeup. Thus the stale-queue race is demonstrated, but it is not established as the sole initiating cause of every reproduced stall.

The confirmed causal boundary is repeated Camoufox temporary installation → disrupted extension startup and pending blocking webRequest callbacks → suspended HTTP channels. Ordinary filter matching, DNS, TLS, a remote website failure, and a dead Playwright connection do not explain the observed loopback failure and responsive evaluation.

The single-install guard was an experimental intervention in a disposable browser copy, not a production-ready patch. In particular, its profile preference is unsuitable as a permanent across-launch installation guard. No fix was deployed and add-ons were not re-enabled in the managed browser.

## Outcome

Camoufox 156.0.1-beta.36 installs each configured add-on once per browser launch (#81). `tests/test_camoufox_addon_lifecycle.py` reproduces the 16-page, eight-navigation probe with uBlock Origin and Consent-O-Matic enabled and passes.
