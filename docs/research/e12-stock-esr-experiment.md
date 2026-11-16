# E12: the honest-Firefox Experiment on Mozilla's stock signed binaries

Date: 2026-10-30. Evidence, not requirements.

The question: [E10 (#262)](https://github.com/grisetio/live-web/pull/262) proposes a fail-safe floor of Mozilla's own signed ESR binary plus the privileged WebExtension Experiment driver. It assumed, from build config and source, that stock ESR loads an unsigned privileged Experiment with prefs alone. This report tests that assumption on the shipped binaries, along with everything else the floor needs from a stock build.

Labels: **[M]** means measured on this host during this experiment. **[S]** means read from the JavaScript shipped inside the tested binary's `omni.ja`, not run. **[I]** means inferred and not run.

## Conditions

| Component | Identifier |
| --- | --- |
| live-web base | `bbc5b28` |
| Driver | `prototypes/honest-firefox/extension` from E9 [#256](https://github.com/grisetio/live-web/pull/256) branch head `45a4377` (tree `a9454af`), which is E5's [#252](https://github.com/grisetio/live-web/pull/252) driver plus 67 lines of DOM-query and key-hold commands. Packed XPI SHA-256 `d0e890520282e95bd5ab4bd4911d3ec5f6f5c9b946f45138820da4cb02ee735b` |
| Harness | E5's `honest.py` profile, launcher and fixture server; E5's `experiments.py input` probe, unchanged |
| Diagnostic | A second unsigned Experiment written for this run. It reports `AppConstants`, `AddonSettings`, enterprise-policy and update-service state, and open tabs to a loopback port. It runs beside the driver and is not part of the driver |
| Host | macOS 26.5 (25F71), Apple M4 Pro; display awake; another agent building Firefox in parallel |
| Network | E5's loopback-only prefs: every proxy points at `127.0.0.1:9`, and loopback bypasses it. No page outside `127.0.0.1` was loaded |

Each launch used `-headless -no-remote`, a fresh profile, no Marionette and no Remote Agent.

### Binaries [M]

All three were downloaded from `archive.mozilla.org` with `curl`, each into its own empty directory. Each `SHA256SUMS` carries a good signature from subkey `827E 6586 0867 9618 CD34 9F93 678E 455D 7676 7AA3` of the Mozilla Software Releases key `14F2 6682 D091 6CDD 81E3 7B6D 61B7 B526 D98F 0353`, which is the fingerprint E5 verified. Every DMG matched its listed hash.

| Build | DMG SHA-256 | BuildID | Source | `MOZ_REQUIRE_SIGNING` [S] | Channel [S] |
| --- | --- | --- | --- | --- | --- |
| Firefox ESR 153.6.0esr | `e61f4490ae4c73ba8a98fd3c5682f40c3c3c3089e307018d4341583f605f6828` | 20261022211647 | mozilla-esr153 `d63de7b9609253a860fbb0050f678700f4cdc492` | false | `esr` |
| Firefox 159.0 (control) | `0772404ae6e068d7cc03cecf4bb06a855f10287a77b624ffa41c6d092a64ea13` | 20261022150525 | mozilla-release `5add844c26613d7e4d84c799d6e23cf987b1240d` | **true** | `release` |
| Developer Edition 160.0b2 | `1b3582b4a05844823692e2a2c7510942b346dc3fe5bdc83ea3550526efe50698` | 20261028090516 | mozilla-beta `dbf330c544f18438f005e729aec03e95408a6d69` | false | `aurora` |

These were the current versions in `product-details` on the test date. All three are universal (x86_64, arm64) builds signed with Developer ID Application: Mozilla Corporation (43AQ936H96), hardened runtime, notarized with a stapled ticket. `codesign --verify --deep --strict` passed and `spctl` reported "accepted, Notarized Developer ID". Each app was copied out of a DMG mounted read-only with `-nobrowse`.

## Answer in brief

- **The premise holds for ESR.** Stock signed ESR 153.6.0 loads the unsigned driver and runs its Experiment with nothing but profile prefs [M]. The bundle's signature and notarization stay intact [M].
- **Two prefs are not enough for the profile path.** A sideloaded XPI also needs `extensions.autoDisableScopes=0`. Without it the add-on installs but stays user-disabled [M]. Installing through enterprise policy or the distribution directory avoids the scope prefs.
- **The driver works on stock ESR.** A native-synthesized click arrives as a trusted, complete sequence with user activation. Keys typed through `nsITextInputProcessor` arrive trusted [M].
- **The auto-updater is live on the floor as E5 configured it.** E5's `app.update.disabledForTesting` does nothing on a stock build [M]. A `DisableAppUpdate` policy turns updates off [M].
- **A policy can live outside the .app.** On macOS, Firefox reads policies from its user-defaults domain, and launch arguments fill that domain's argument layer. `-EnterprisePoliciesEnabled true -DisableAppUpdate true -ExtensionSettings <plist>` installs the driver and disables updates with the bundle untouched [M]. A `policies.json` inside the bundle also works, but it breaks the code seal [M].
- **Release cannot be the floor, and DevEdition behaves like ESR.** Release 159 refused every path [M]. DevEdition 160.0b2 loads the driver like ESR [M].

## 1. Which configurations load the driver

"Loads" means three things: the driver's background page connected to the harness's WebSocket, its Experiment answered `processInfo`, and the diagnostic reported `EXPERIMENTS_ENABLED` true. All results are [M].

### ESR 153.6.0

| # | Install path | Prefs and policies | Result |
| --- | --- | --- | --- |
| 1 | Profile `extensions/<id>.xpi` | E5's prefs: `xpinstall.signatures.required=false`, `extensions.experiments.enabled=true`, `extensions.autoDisableScopes=0`, `extensions.enabledScopes=15` | **Loads.** First connection after 6.0 s on the bundle's first launch, 1.2 s on later launches |
| 2 | Profile | none | Not installed. No entry in `extensions.json` |
| 3 | Profile | #1 without `xpinstall.signatures.required` | Not installed |
| 4 | Profile | #1 without `extensions.experiments.enabled` | Installed and active, but the driver never connects. With the pref off, `EXPERIMENTS_ENABLED` is false and the Experiment API is not exposed [S] |
| 5 | Profile | #1 without the two scope prefs, which leaves just the two prefs E10 named | Installed, `userDisabled: true` (a sideload waiting for approval). Never connects |
| 6 | Policy `ExtensionSettings` force_installed, `file://` URL, set through launch arguments | The two signing prefs in `user.js` | **Loads** (0.8 s) |
| 7 | Policy `Extensions.Install` through launch arguments | The two signing prefs | **Loads** (1.7 s) |
| 8 | Policy `ExtensionSettings` through launch arguments | Empty `user.js`. The two signing prefs and `autoDisableScopes` come from a `Preferences` policy, locked | **Loads** (0.8 s), with a side effect described in section 3 |
| 9 | Policy `ExtensionSettings` plus `DisableAppUpdate=true`, both through launch arguments | The two signing prefs | **Loads** (8.0 s). Recommended configuration |
| 10 | `Contents/Resources/distribution/policies.json` with `ExtensionSettings` | The two signing prefs | **Loads** (5.7 s). Breaks the seal |
| 11 | `distribution/policies.json` with `Extensions.Install` | The two signing prefs | **Loads** (0.8 s). Breaks the seal |
| 12 | `distribution/extensions/<id>.xpi` | The two signing prefs | **Loads** (0.8 s). The XPI is copied into the profile on first run. Breaks the seal |

Every successful run shows the driver with `signedState: 0` (unsigned) and installed in the `app-profile` location. In each one the diagnostic reported `MOZ_REQUIRE_SIGNING` false, `REQUIRE_SIGNING` false, `EXPERIMENTS_ENABLED` true and `Cu.isInAutomation` false. `extensions.enabledScopes` was never removed on its own, so whether it is needed was not measured.

Connection times vary with host load. A build was running in parallel, so the times show whether the driver connected, not how fast a stock build connects.

### Release 159.0 (control)

Release refused every configuration:

- profile with E5's prefs;
- profile with no prefs;
- `ExtensionSettings` through launch arguments with the signing prefs;
- all-policy launch arguments as in ESR #8.

The driver never appeared in `extensions.json`, and neither did the diagnostic, so no runtime state could be read. The shipped `AppConstants` has `MOZ_REQUIRE_SIGNING: true` [S], and the `Preferences` policy does not accept `xpinstall.signatures.required` when that constant is true [S]. This matches E5's runtime finding at 159.

### Developer Edition 160.0b2

With E5's prefs, the driver loads (8.9 s, first launch) and the diagnostic reports `EXPERIMENTS_ENABLED` true [M]. With no prefs it does not load [M]. Its channel is `aurora`, and it tracks beta Gecko.

## 2. Does the driver drive the page on stock ESR

E5's `experiments.py input` ran unchanged against stock ESR 153.6.0 with E5's profile (configuration #1, APZ off) on its loopback `input.html` fixture. All results are [M].

| Input | Result on stock ESR 153.6.0 | E5 on unbranded 159.0 |
| --- | --- | --- |
| Native click (`sendNativeMouseEvent`) | `pointerdown, mousedown, focusin, pointerup, mouseup, click`, all trusted, `detail` 1, user activation true, `pointerType` mouse | same |
| `synthesizeMouseEvent` click, sync and async | Trusted, but **`pointerup` missing** | same defect |
| Native pointer moves | All trusted, coalesced per frame (40 burst moves became 1 event holding 40) | same |
| Keys through `nsITextInputProcessor` | `keydown, keypress, beforeinput, input, keyup` per key, all trusted, field value `hello` | same |
| Native key synthesis | Not available headless; no events | same |
| Wheel, native and synthetic | 5 trusted pixel-mode events, `scrollY` 600 | same |
| Content-script `dispatchEvent` | 13 of 14 events untrusted | same |
| HTML5 drag | `dragstart`, then `pointercancel` and `dragend`; no `drop` | same |

rAF ran at 120 Hz (8.3 ms) in this run, against 8 to 13 Hz in E5, where the display was asleep. Coalesced counts per event at spaced schedules therefore differ from E5's table and are not comparable. This closes E10's open item 2: ESR's older `nsContentUtils::SynthesizeMouseEvent` behaves like 159's for the driver's paths.

Not run on ESR: E9's pressed-buttons check, E5's detection probe, parity beyond input, Widevine, and headed mode.

## 3. Other gaps in the fail-safe path

### The auto-updater

- **Without a policy, the stock ESR updater is fully enabled** [M]. With E5's prefs, which include `app.update.disabledForTesting=true`, the update service reported `disabled` false, `canCheckForUpdates` true, `canApplyUpdates` true and `app.update.auto` true.
- **Why E5's pref does nothing.** The shipped `UpdateServiceStub` honours `app.update.disabledForTesting` only under `Cu.isInAutomation`, a running Marionette, or a running Remote Agent [S]. A stock floor runs none of them.
- **`app.update.auto=false` is not enough** [M]. It only turned off automatic download; `canCheckForUpdates` stayed true.
- **`DisableAppUpdate=true` disables updates** [M]. The update service then reported `disabled` true and `canCheckForUpdates` false. This held whether the policy came from launch arguments or from `distribution/policies.json`. `canApplyUpdates` stays true in both cases, because it only reports that the bundle directory is writable.
- **No update traffic was observed in any configuration**, because every run routed non-loopback traffic to a dead proxy. The reason it matters [I]: a live updater with real network would download a newer ESR and apply it to the bundle in place. That would replace the pinned, hash-verified binary that the floor relies on.

### Where the policy can live

- **Inside the bundle.** `Contents/Resources/distribution/` is the only file location stock ESR reads policies from on macOS [S]. `browser.policies.alternatePath` is honoured only in automation or Nightly builds [S]. Adding `distribution/` makes `codesign --verify --deep --strict` fail with "a sealed resource is missing or invalid", and `spctl` then rejects the app [M]. The binary still ran, because it carried no quarantine attribute [M].
- **Outside the bundle.** On macOS, stock ESR also has a policy provider backed by the native preferences reader [S]. It reads the user-defaults domain of the bundle identifier when `EnterprisePoliciesEnabled` is true [I, from the measured behaviour below]. Launch arguments populate that domain [M]:
  - All three policies in configuration #8, and both in #9, were active. The `.app`, the user's defaults and every plist stayed unchanged.
  - **Booleans need `true` or `<true/>`.** `YES` and `1` were silently dropped [M].
  - **Nested values need plist syntax.** XML plist values worked for `ExtensionSettings` and `Preferences` [M]. Old-style plist strings worked for `ExtensionSettings` and `Extensions` [M].
  - **Firefox logs every policy argument as an unrecognized command-line flag**, and it ignores the values that follow those flags [M].
  - **A policy named `Preferences` collides with Firefox's own `-preferences` flag.** It opened `about:preferences`, and it opened the following argument as a `file://` tab [M].

  Keeping prefs in `user.js` and passing only `ExtensionSettings` and `DisableAppUpdate` as arguments (#9) left one tab, the launch URL [M].
- **Mixing with the user's own defaults** [I]. The same reader also sees the persistent defaults in `~/Library/Preferences/org.mozilla.firefox.plist`. That plist exists on this host [M], probably written by E5's runs of the signed release [I]. It is shared with any Firefox the user installs, so a policy written there would reach the user's own browser. The argument layer reaches only the launched process.

### Gatekeeper and quarantine

- **The downloads carried no quarantine attribute** [M]. Neither `curl` nor the copies made with `hdiutil attach -readonly -nobrowse` and `ditto` added `com.apple.quarantine`.
- **Launches proceeded unattended** [M]. Executing `Contents/MacOS/firefox` directly produced no prompt, and nothing blocked a launch.
- **Launching adds extended attributes** [M]. macOS added `com.apple.macl` and `com.apple.application-instance` to each launched bundle. Neither is part of the code seal, so verification and notarization still passed after every profile-only and launch-argument run.
- **Writes into a launched bundle under the worktree succeeded** [M]. Rewriting `distribution/` between runs worked, and macOS App Management did not block it.
- **A quarantined launch was not tried**, because it could show a first-launch dialog on the user's screen. If the pipeline fetches with a tool that sets quarantine, macOS would likely show the "downloaded from the Internet" prompt on first open [I]. The notarization check itself passes [M, `spctl`].

### Remote Agent and Marionette

The floor needs neither [M]. In every loading run the diagnostic reported Marionette and the Remote Agent as not running, and the driver's `processInfo` agreed where it was read. The browser's process tree held no listening TCP socket. The driver's background page connects out to the broker's loopback WebSocket.

### Writes outside the profile

Even with `-profile` under `.work/` and `MOZ_CRASHREPORTER_DISABLE=1`, the stock builds touched these paths [M]:

- `~/Library/Application Support/Firefox/Crash Reports/crash_helper_server.log`;
- `Crash Reports/glean/{crashping.pid,db,events}`;
- `~/Library/Caches/Firefox`, whose modification time changed while it stayed empty.

The crash-report files already existed from E5's runs, and nothing else under `~/Library/Application Support/Firefox` changed. Both directories belong to the `org.mozilla.firefox` identity, and any Firefox the user runs would share it [I].

## What this means for the fail-safe in #262

Measured:

- **The floor is technically viable.** Mozilla's signed, notarized ESR 153.6.0 runs the unsigned privileged driver. Its trusted click and key paths work as they do on the unbranded 159 build, and the bundle stays byte-identical and verifiable.
- **E10's "two prefs" floor config does not work as written** for a profile sideload. It also needs `extensions.autoDisableScopes=0`. Alternatively, the driver can be installed through `ExtensionSettings`, which needs only the two prefs.
- **The floor needs `DisableAppUpdate`, and launch arguments can carry it** without touching the bundle. Without it, the floor's updater is live.
- **Release-channel Firefox cannot be a floor.** DevEdition could be one, but it tracks beta.

Inferred:

- **Recommended floor launch.** Use configuration #9:
  - verify the DMG against signed `SHA256SUMS`;
  - copy the `.app` without quarantine and do not modify it;
  - write `xpinstall.signatures.required=false`, `extensions.experiments.enabled=true` and E5's other prefs in `user.js`;
  - pass `-EnterprisePoliciesEnabled true -DisableAppUpdate true -ExtensionSettings <plist force_installed file:// driver XPI>` on the command line.

  Avoid policy names that collide with Firefox flags.
- **Verify the floor's state at every launch.** The broker should check the update-disabled state and `EXPERIMENTS_ENABLED` through the driver's Experiment, and refuse to serve if either is wrong. Each check depends on an undocumented interaction: launch-argument policies and prefs that a release could change.
- **Re-run this on each ESR point release.** The pipeline E10 proposes could run the same check automatically. The signing constant, the policy reader and the updater gating are all Mozilla-side behaviour that could change in a point release.

## Not measured

- Update traffic with real network, and the ESR 153→175 watershed.
- A quarantined first launch.
- Detection and identity probes on ESR, including E9's pressed-buttons check.
- Widevine.
- Headed mode.
- Developer Edition's input path.
- Whether `extensions.enabledScopes` is needed on its own.
- macOS managed (MDM) preferences, which need administrator rights.
