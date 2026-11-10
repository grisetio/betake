# Firefox background requests: production launch against stock Firefox

Date: 2026-11-02. Evidence, not requirements.

Issue: [#340](https://github.com/grisetio/live-web/issues/340). Found while measuring PR #339 for #297.

## Questions

1. Does the production Firefox launch make any background request that stock Firefox of the same version, with a fresh profile and default prefs, does not make over the same period?
2. Why does `aus5.mozilla.org` appear when the launch passes `-DisableAppUpdate`?
3. Why did the live tests' Remote Settings ignore a server pref pointing at `127.0.0.1:9`, and does Camoufox reach outside hosts?

## Answers

1. Yes, one request on each build: the daily add-on update check for the driver's Experiment, sent to `versioncheck-bg.addons.mozilla.org` about 30 s after start. Stock Firefox has no add-on that can be updated, so it never makes this request. An `ExtensionSettings` policy now disables updates for that one add-on. The other requests that production makes, stock makes too, at the same hosts with the same counts within one tunnel. Stock also makes requests that production does not (see "Requests only stock makes").
2. The policy blocks only app update. The GMP media-plugin check and the system add-on update check also use `aus5.mozilla.org`, and the policy does not cover either. In production, `aus5` is contacted once, about 20 s after start, together with the GMP downloads from `update.googleapis.com`, Google's Widevine CDN and `ciscobinary.openh264.org`. Stock ESR makes the same connection at the same time.
3. Firefox ignores the Remote Settings server pref on every release or beta build. That includes the patched 159.0 build, whose version has no `a1` suffix. The exceptions are `MOZ_DISABLE_NONLOCAL_CONNECTIONS=1` and `MOZ_REMOTE_SETTINGS_DEVTOOLS=1`, and the driver strips every `MOZ_` variable from the browser's environment. Camoufox 158.0.1-beta.41 does reach outside hosts. Its configuration turns GMP media-plugin updates on, to match stock Firefox, so any run that lasts past the first GMP check contacts the same GMP hosts that Firefox does.

## Conditions

| Component | Identifier |
| --- | --- |
| Patched Firefox | `159.0` add-on-devel build `20261101031749` (`Nightly.app`), run only through the driver |
| Stock release | Mozilla-signed `159.0`, build `20261022150525`, mozilla-release `5add844c2661` |
| Stock ESR | Mozilla-signed ESR `153.6.0`, build `20261022211647`, mozilla-esr153 `d63de7b96092` |
| live-web | branch `loopback-only-test-profiles-stock-match` at `ca4d121` for the main runs, `6c22f7a` for the check after the fix |
| Host | macOS 26.5, Apple M4 Pro |

PR #319 later added `termsofuse.bypassNotification` to the production prefs, after these runs. In Firefox 159 that pref only decides whether the terms-of-use and data-reporting notices appear, and the accepted terms version already suppresses both. So it does not change these results.

PR #348 later added three more:

- `browser.download.alwaysOpenPanel` off. Stock sets it on in `firefox.js`. Only `DownloadsCommon` and the toolbar context menu read it, to decide whether the downloads panel opens when a download starts.
- `print.always_print_silent` off and `print.prefer_system_dialog` off. Both are stock's defaults in `StaticPrefList.yaml`. Only print code reads them: `nsGlobalWindowOuter`, `nsPrintJob`, `printUtils.js` and content analysis. They choose between the tab-modal preview, the system dialog and silent printing.

None of the three is read by any code that makes a request, so they do not change these results either.

PR for #260 adds two more, set only when a machine identity is configured:

- `layout.css.devPixelsPerPx`. Layout and widget scaling read it, and the telemetry environment records it.
- `intl.accept_languages`. It sets `navigator.languages` and the `Accept-Language` header of requests that are made anyway. Translations, resist-fingerprinting and the user-characteristics Glean ping read it too.

Neither decides whether a request is made. The telemetry environment and the Glean ping only carry the values, and the driver keeps data submission and health-report upload off.

Both signed builds were downloaded into a scratch directory. Each `SHA256SUMS` file was verified with GPG against Mozilla's release key, each dmg was checked against its `SHA256SUMS` entry, and each app passed `codesign --verify --deep --strict`. They were deleted afterwards.

## Method

Four runs ran side by side, 2026-11-02 05:39 to 05:58 UTC. Each run lasted 1142 s:

- `patched-prod`: the production launch on the patched build;
- `rel-stock`: stock release 159.0;
- `esr-prod`: the production launch on signed ESR 153.6.0;
- `esr-stock`: stock ESR 153.6.0.

Each run went through the same steps:

- It started with a fresh profile.
- It loaded loopback page 0.
- It loaded nine more loopback pages, one every 60 s. The last navigation came at about 542 s.
- It then stayed idle for 600 s.

Each run had its own forwarding proxy on loopback. The proxy recorded every `CONNECT` tunnel and every plain-HTTP request: host, time since start, and bytes in each direction. It then forwarded the traffic.

- **Production runs:** the driver launched the browser exactly as production does, through `FirefoxDriver` with its production prefs and policy arguments. The only extra prefs were the proxy settings. The driver made the navigations.
- **Stock runs:** the browser ran headless with `-no-remote -profile`, a scratch `HOME` and `TMPDIR`, and an environment with no `MOZ_`, `XRE_` or `LIVE_WEB_` variables. Its `user.js` held only the proxy settings and an accepted terms-of-use version, as production sets. Without those, a fresh profile on 159.0 shows the terms-of-use flow instead of loading pages. Stock has no automation channel, so each loopback page sent the browser to the next one after 60 s.
- **Refused hosts:** the proxy refused `www.mozilla.org`, `mozilla.org`, `download.mozilla.org`, `archive.mozilla.org` and `download-installer.cdn.mozilla.net`. This kept stock app update from downloading a build and kept every run from loading a real site.

A check after the fix ran both production launches again, 10 navigations 5 s apart and 20 s idle. That covers the 30 s add-on update check.

Limits:

- The counts are tunnels, not HTTP requests. HTTP/2 carries several requests on one connection. Two services that share a host, such as the GMP check and system add-on updates on `aus5`, show up as one tunnel.
- The tunnels hide the paths. Services are named from their timing, their prefs in `prefs.js` and the Firefox source.
- Each configuration ran once. Times are rounded to the second.

## Results

The tables show tunnels or plain-HTTP connections per host, the first time in seconds after launch, and the KiB received.

### Patched 159.0 production against stock release 159.0

| Host | `patched-prod` | `rel-stock` |
| --- | --- | --- |
| `location.services.mozilla.com` | 1 at 0 s, 6 | 1 at 6 s, 6 |
| `firefox.settings.services.mozilla.com` | 2 at 0 s, 412 | 2 at 6 s, 415 |
| `firefox-settings-attachments.cdn.mozilla.net` | 6 at 0 s, 20 929 | 6 at 6 s, 20 859 |
| `content-signature-2.cdn.mozilla.net` | 1 at 0 s, 22 | 1 at 6 s, 22 |
| `firefox-portal-detection.com` (HTTP) | 6 at 0 s and 60 s, 2 | 6 at 6 s and 66 s, 2 |
| `ads.mozilla.org` | 1 at 1 s, 7 | 1 at 6 s, 7 |
| `ads-img.mozilla.org` | 3 at 1 s, 47 | 3 at 7 s, 47 |
| `push.services.mozilla.com` | 2 at 1 s, 9 | 2 at 6 s, 9 |
| `prod.ohttp-gateway.prod.webservices.mozgcp.net` | 1 at 1 s, 7 | 1 at 6 s, 7 |
| `mozilla-ohttp.fastly-edge.com` | 1 at 1 s, 17 | 2 at 7 s and 9 s, 24 |
| `incoming.telemetry.mozilla.org` | 1 at 1 s, 7 (3 KiB sent) | 1 at 7 s, 10 (36 KiB sent) |
| `aus5.mozilla.org` | 1 at 20 s, 6 | 1 at 6 s, 7 |
| `archive.mozilla.org` | none | 1 at 11 s, refused |
| `normandy.cdn.mozilla.net` | none | 1 at 7 s, 8 |
| `classify-client.services.mozilla.com` | none | 1 at 7 s, 7 |
| `update.googleapis.com` | 1 at 20 s, 5 | 1 at 26 s, 5 |
| Widevine download | `www.google.com`, 1 at 20 s, 17 068 | `edgedl.me.gvt1.com`, 1 at 26 s, 17 041 |
| `ciscobinary.openh264.org` | 1 at 20 s, 474 | 1 at 26 s, 475 |
| `services.addons.mozilla.org` | 1 at 30 s, 6 | 1 at 36 s, 6 |
| `versioncheck-bg.addons.mozilla.org` | **1 at 30 s, 6** | none |
| `safebrowsing.googleapis.com` | none | 1 at 64 s, 6 403 |
| Total | 31 | 35 |

Production times count from the end of the driver's start, and stock times from process launch, so stock release's first-run start shows as a 6 s offset.

### ESR 153.6.0 production against stock ESR 153.6.0

| Host | `esr-prod` | `esr-stock` |
| --- | --- | --- |
| `location.services.mozilla.com` | 1 at 0 s, 6 | 1 at 0 s, 6 |
| `firefox.settings.services.mozilla.com` | 2 at 0 s, 407 | 2 at 1 s, 407 |
| `firefox-settings-attachments.cdn.mozilla.net` | 6 at 0 s, 20 923 | 6 at 1 s, 20 859 |
| `content-signature-2.cdn.mozilla.net` | 1 at 0 s, 22 | 1 at 1 s, 22 |
| `detectportal.firefox.com` (HTTP) | 6 at 0 s and 60 s, 2 | 6 at 1 s and 61 s, 2 |
| `ads.mozilla.org` | 1 at 0 s, 7 | 1 at 1 s, 7 |
| `ads-img.mozilla.org` | 3 at 1 s, 47 | 3 at 2 s, 42 |
| `merino.services.mozilla.com` | 1 at 0 s, 8 | 1 at 1 s, 8 |
| `push.services.mozilla.com` | 2 at 1 s, 9 | 2 at 1 s, 9 |
| `prod.ohttp-gateway.prod.webservices.mozgcp.net` | 1 at 1 s, 7 | 1 at 1 s, 7 |
| `mozilla-ohttp.fastly-edge.com` | 1 at 1 s, 17 | 2 at 1 s and 2 s, 24 |
| `incoming.telemetry.mozilla.org` | 1 at 1 s, 7 (3 KiB sent) | 1 at 1 s, 9 (22 KiB sent) |
| `normandy.cdn.mozilla.net` | none | 1 at 2 s, 8 |
| `classify-client.services.mozilla.com` | none | 1 at 2 s, 7 |
| `safebrowsing.googleapis.com` | 1 at 7 s, 6 403 | 1 at 48 s, 6 403 |
| `aus5.mozilla.org` | 1 at 20 s, 6 | 1 at 20 s, 6 |
| `update.googleapis.com` | 1 at 20 s, 5 | 1 at 21 s, 5 |
| `dl.google.com` | 1 at 20 s, 5 | 1 at 21 s, 5 |
| `edgedl.me.gvt1.com` | 1 at 21 s, 16 800 | 1 at 21 s, 16 799 |
| `ciscobinary.openh264.org` | 1 at 20 s, 476 | 1 at 21 s, 473 |
| `services.addons.mozilla.org` | 1 at 30 s, 6 | 1 at 31 s, 6 |
| `versioncheck-bg.addons.mozilla.org` | **1 at 30 s, 6** | none |
| Total | 34 | 36 |

No run opened a new tunnel after about 66 s. The connections that stayed open, such as the push WebSocket, carried the rest of the traffic. None of the runs reached an outside host because of the loopback navigations.

### After the fix

With the add-on's updates disabled by policy, the check after the fix recorded:

- `patched-prod`: 30 tunnels;
- `esr-prod`: 34 tunnels.

Neither run reached `versioncheck-bg.addons.mozilla.org`. `services.addons.mozilla.org` stayed at 30 s. That request is the add-on metadata and blocklist work that stock makes too. The other hosts were the same as in the main runs. Two hosts differed only as CDN variation:

- the patched build fetched Widevine from `dl.google.com` instead of `www.google.com`;
- ESR made eight captive-portal connections instead of six.

## `aus5.mozilla.org` under `-DisableAppUpdate`

- `DisableAppUpdate` makes `Services.policies.isAllowed("appUpdate")` false. Only the app update service asks that question.
- `GMPInstallManager` checks `aus5.mozilla.org/update/3/GMP/...` on its own timer, about 20 s after start. It then downloads Widevine and OpenH264 from the URLs in the reply. That is the cluster of `aus5`, `update.googleapis.com`, Google's CDN and `ciscobinary.openh264.org` at 20 s in every run.
- The system add-on update check uses `aus5.mozilla.org/update/3/SystemAddons/...` and is not covered by the policy either.
- Stock release made its `aus5` connection at 6 s for an app update, then tried to download the update from `archive.mozilla.org` at 11 s, which the proxy refused. Its GMP check at 26 s did not open a second `aus5` tunnel; it likely reused the first. Stock ESR opened no `aus5` tunnel before 20 s; from tunnels alone it is not possible to tell whether its app update check shared the GMP connection. Production never makes the app update request.

Stock Firefox makes the GMP and system add-on checks too, so production keeps them.

## The removed request

`versioncheck-bg.addons.mozilla.org` is the background update check of the add-on manager. It runs once a day for every add-on that is allowed to upgrade, starting with the first run.

- The production profile sideloads the driver's Experiment as a temporary-scope add-on that can upgrade. The check sends its ID and version to Mozilla.
- A fresh stock profile has no such add-on, so stock never makes this request.

Turning off add-on updates for the whole profile would also remove the `services.addons.mozilla.org` work that stock does. So the launch instead passes `ExtensionSettings` with `updates_disabled` for the Experiment's ID alone, as a flattened policy argument that the macOS policy parser expands. The production prefs and policy arguments are now pinned in `tests/test_firefox_launch.py`.

## Requests only stock makes

Production makes fewer requests than stock in three places. Each comes from an existing choice.

| Requests | Cause in production | Assessment |
| --- | --- | --- |
| `normandy.cdn.mozilla.net`, `classify-client.services.mozilla.com` | Normandy and studies are off | Keep them off. Recipes and studies can change prefs and features in the middle of a session, so the browser could behave differently from the build that was tested. |
| App update check on `aus5` and the download | `DisableAppUpdate` | Keep. live-web pins the build it drives, and an update that applies in place would replace it. |
| Telemetry upload volume, 3 KiB sent against 22 to 36 KiB | Data submission and health report are off | Keep. The connection still opens, as in stock. |
| `safebrowsing.googleapis.com` on the patched build only | The patched build has no Google Safe Browsing API key | Packaging follow-up. Stock release and ESR production both fetch the lists, so a packaged patched build should carry the key that Mozilla's builds use, or document why it differs. |

These differences make production quieter than stock, not louder, and do not add any request a page or account could see. A short entry in `docs/decisions.md` could record the rule: production background requests may be a subset of stock's but never a superset, and the exceptions are listed here.

The patched build is also branded `Nightly.app` and probes captive portals on `firefox-portal-detection.com`, as stock 159.0 does. Its update channel and branding are part of the same packaging follow-up.

## Live tests

The live tests now add test-only settings to every Firefox profile, on both builds, unless the test class is declared a public target:

- every proxy pref points at a recording proxy on loopback, which refuses every request and records its host;
- `MOZ_DISABLE_NONLOCAL_CONNECTIONS=1` in the browser's environment. Socket transport then refuses non-loopback addresses as a second layer, and Remote Settings honours the loopback server pref and keeps its bundled dumps;
- GMP, system add-on update, Glean, usage reporting and New Tab wallpapers are off. When the server is unreachable, the wallpaper feed falls back to `firefox-settings-attachments.cdn.mozilla.net` for its dump records. This was the last outside request on ESR after the proxy was in place.

Each live class fails at teardown if the recording proxy saw any request. `test_camoufox_loopback_only.py` checks, on every engine, that a page off loopback reaches only the recording proxy, and that 45 s of idling and navigating records nothing.

With those settings, the gate files recorded nothing on firefox-patched or firefox-signed. An `lsof` sampler on the browser processes, polling every 0.2 s, saw no socket to a non-loopback address.

Camoufox 158.0.1-beta.41 sets `media.gmp-manager.updateEnabled` on in its own configuration, so that pages see H.264 and Widevine as they do in stock Firefox. In `test_camoufox_actions.py`, whose browser runs for minutes, it contacted `aus5.mozilla.org`, `update.googleapis.com`, Google's download hosts and `ciscobinary.openh264.org`. Shorter files finished before the check ran.

Camoufox itself is unchanged. Two launch settings, both off in production, keep its live tests on loopback:

- Every channel goes through Playwright's browser-level proxy, pointed at the same recording proxy. Juggler applies this proxy to background channels as well as pages. Loopback names and `.invalid` go direct.
- A launch setting turns GMP updates off.

A fresh test profile never installs the plugins anyway, so tests see no difference. Public targets launch as production does.

`.invalid` skips the proxy on every engine. A name under that domain then fails to resolve in the browser, as `test_camoufox_recovery.py` expects, and opens no connection.
