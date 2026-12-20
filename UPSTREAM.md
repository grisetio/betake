# Upstream code provenance

This repository records every copied or adapted upstream code segment here,
with its license, source repository, pinned version, and local changes.

The Nix package installs `LICENSE` and every text in `licenses/` under
`share/licenses/betake/` in its output, and `ci/tier1 package` fails when one
is missing or differs.

## cavi-au/Consent-O-Matic OneTrust rule and add-on

- Source repository: https://github.com/cavi-au/Consent-O-Matic
- License: MIT, copied at `licenses/consent-o-matic-MIT.txt`
- Pinned version: 1.1.5, tag `v1.1.5`, commit `a539a8e06101d53496ac71c2a45abe3f4287ac7c`
- Copied unchanged: `rules/onetrust.json` as
  `fixtures/consent-o-matic/onetrust-rules.json`, test data only. The 1.1.5
  engine reads `childFilterNegated`, so the rule's `childFilterNegate` has no
  effect and detection requires an `.otPcCenter` descendant of
  `#onetrust-banner-sdk`; the loopback fixture reproduces that structure.
- Add-on: the signed release is not vendored. Version 1.1.5 (`gdpr@cavi.au.dk`)
  from
  https://addons.mozilla.org/firefox/downloads/file/4515369/consent_o_matic-1.1.5.xpi
  with SHA-256 `a2119abc329638d6e7af1ab4e5548a348465e02eec11de08dee0af84919923dc`
  runs unmodified in production: its stored-preference defaults reject every
  non-essential category, and the browser rejects the onboarding tab it
  requests at first start.
- Local changes (test-time copy only, `crates/betake-live/src/suites/slice5_helpers.rs`):
  - The upstream rule-list URL is replaced with a loopback URL.
  - A probe script is prepended to `service.js` to report background starts,
    the rejected onboarding tab, and tab and window counts.

## gorhill/uBlock (uBlock Origin) add-on

- Source repository: https://github.com/gorhill/uBlock
- License: GPL-3.0 (not vendored; fetched at install or Nix build time, so no
  license text is copied under `licenses/`)
- Pinned version: 1.75.0 (`uBlock0@raymondhill.net`), pinned in
  `nix/assets.json` and `crates/betake-cli/src/install/assets.rs`
- Add-on: the signed release is not vendored. Version 1.75.0 from
  https://addons.mozilla.org/firefox/downloads/file/5034826/ublock_origin-1.75.0.xpi
  with SHA-256
  `5b74415860456370644bd80f16125e865b0e6c356bb5dfcfb84069967eaa5287` runs
  unmodified in production.

## curbengh/phishing-filter (`curben-phishing`) blocklist

- Source repository: https://github.com/curbengh/phishing-filter
- License: MIT (not vendored; fetched at install or Nix build time, so no
  license text is copied under `licenses/`)
- Pinned version: commit `2726973b1dc9c5c5b41e61b594bda2300aa5ce2c`, pinned in
  `nix/assets.json` and `crates/betake-cli/src/install/assets.rs`
- Filter list: `phishing-filter.txt` from
  https://raw.githubusercontent.com/curbengh/phishing-filter/2726973b1dc9c5c5b41e61b594bda2300aa5ce2c/phishing-filter.txt
  with SHA-256
  `8c9ae542638323caa5ef8c0b4fe1e532bdad80c99203caf87eb7eebb7147a0bc`, loaded
  locally into uBlock Origin in place of Google Safe Browsing.

## microsoft/playwright injected accessibility snapshot

- Source repository: https://github.com/microsoft/playwright
- License: Apache-2.0, upstream `NOTICE` and `LICENSE` copied at
  `licenses/playwright-Apache-2.0.txt`
- Pinned version: the tag and commit in `engine/playwright/REVISION`, at first
  1.62.0 (`e3950d9c140d007bd52853b45813c6274b24e36f`), the release the former
  Python `viewer` extra pinned at tag `pre-python-removal`
- Adapted: `src/betake/firefox_experiment/aria.js` bundles
  `packages/injected/src/{ariaSnapshot,ariaSnapshotDistiller,roleUtils,domUtils,selectorUtils}.ts`
  and `packages/isomorphic/{stringUtils,cssTokenizer}.ts`.
  The Firefox driver runs it in the extension's isolated content-script world.
- Local changes:
  - `engine/playwright/patches` exports `ariaNodeElement` from
    `injected/ariaSnapshot.ts`; every other source file is unchanged.
  - `betake-engine playwright rebuild` regenerates the file byte for byte from the
    pinned commit, `engine/playwright/entry.ts` and the esbuild release pinned
    by hash in `engine/playwright/ESBUILD`, then strips comments and bundler
    annotations and writes a provenance header. It resolves `@isomorphic/*`
    through a paths-only tsconfig, because Playwright's own `strict` and
    `useDefineForClassFields` options change the output.
    `crates/betake-engine/src/playwright.rs` holds the opt-in check that
    rebuilds and compares.

## microsoft/playwright cookie URL filter

- Source repository: https://github.com/microsoft/playwright
- License: Apache-2.0, upstream `NOTICE` and `LICENSE` copied at
  `licenses/playwright-Apache-2.0.txt`
- Pinned version: 1.62.0, commit `e3950d9c140d007bd52853b45813c6274b24e36f`
- Adapted: `filterCookies` and `isLocalHostname` from
  `packages/playwright-core/src/server/network.ts` as `sentTo` in
  `src/betake/firefox_experiment/signals_parent.js`, so the Firefox driver
  selects the cookies for a page the way Playwright's
  `context.cookies(url)` does.
- Local changes:
  - Reads Firefox's `nsICookie` fields (`host`, `path`, `isSecure`) and the
    tab's `nsIURI` (`asciiHost`, `pathQueryRef`, `schemeIs`) instead of
    Playwright's cookie records and WHATWG `URL`.
  - Filters for one URL rather than a list.

## mozilla/foundation-security-advisories advisory records

- Source repository: https://github.com/mozilla/foundation-security-advisories
- License: MPL-2.0, the same text as `licenses/firefox-MPL-2.0.txt`
- Pinned version: branch `main`, commit
  `dc82650a7cac9a46e72cbac90ab2a3b07ed7ec8e`, fetched 2026-11-02.
- Copied: `announce/<year>/<name>.yml` for MFSA 2016-92, 2019-18, 2020-50,
  2021-32, 2022-09, 2022-24, 2023-40, 2024-51, 2025-19, 2026-67, 2026-118 and
  2026-120 as `fixtures/mozilla-security-advisories/<name>.yml`.
- Local changes: each file keeps its header lines verbatim and only the
  advisory blocks the tests use, also verbatim; `##` comment lines are
  dropped and a final newline is added.

## mozilla-releng/product-details Firefox release list

- Source: https://product-details.mozilla.org/1.0/firefox.json, published
  from https://github.com/mozilla-releng/product-details, which declares no
  license. The copied entries are factual release records.
- Fetched: 2026-11-02.
- Copied: ten entries of `releases` as
  `fixtures/mozilla-product-details/firefox.json`, test data only.
- Local changes: all other entries are dropped; the kept entries are
  unchanged.

## yaml/pyyaml safe loader resolution and construction

- Source repository: https://github.com/yaml/pyyaml
- License: MIT, copied at `licenses/pyyaml-MIT.txt`
- Pinned version: 6.0.3, the version `uv.lock` installed at tag
  `pre-python-tooling-removal`
- Adapted: `crates/betake-security-watch/src/yaml.rs` ports the implicit
  resolver patterns and `SafeConstructor` of `lib/yaml/resolver.py` and
  `lib/yaml/constructor.py`: merge-key flattening, `=` value keys, the
  int, float, bool, null, timestamp, binary, set, omap and pairs
  constructors, and breadth-first construction. `src/yaml/scanner.rs` and
  `src/yaml/parser.rs` port `lib/yaml/scanner.py` and `lib/yaml/parser.py`,
  and the composer follows `lib/yaml/composer.py`.
- Local changes: Python's recursion limit is modelled as a frame count;
  Python exceptions become `Crash` values; scanner, parser and composer
  errors carry no marks or messages; scalars are sequences of code points,
  so escapes of lone surrogates survive as they do in a Python string.

## python/cpython text, date and number semantics

- Source repository: https://github.com/python/cpython
- License: PSF-2.0, copied at `licenses/cpython-PSF-2.0.txt`
- Pinned version: 3.12.14, the interpreter devenv provides
- Copied: `crates/betake-security-watch/src/python_tables.rs` holds the
  HTML5 entity table and invalid character reference tables of
  `Lib/html/__init__.py` and `Lib/html/entities.py`, and Unicode
  whitespace, word, decimal and case-folding ranges as this interpreter
  reports them; the Python vector suite at tag `pre-python-removal`
  generated it.
- Adapted: `crates/betake-security-watch/src/pydate.rs` follows
  `datetime.fromisoformat` in `Modules/_datetimemodule.c`;
  `src/pynum.rs` follows `int()`, `float()`, float `repr` and `round`; and
  `src/advisory.rs` follows `html.unescape` and `_strptime` for `%B %d, %Y`;
  `src/proxy.rs` follows `getproxies_environment` and
  `_proxy_bypass_macosx_sysconf` in `Lib/urllib/request.py`, `translate` in
  `Lib/fnmatch.py`, and the settings `Modules/_scproxy.c` reads;
  `src/pyurl.rs` and the redirect loop of `src/fetch.rs` follow
  `HTTPRedirectHandler`, `Request.full_url` and `Request._parse` in
  `Lib/urllib/request.py`, `urlparse`, `urlunparse`, `urljoin`, `quote`
  and `unquote` in `Lib/urllib/parse.py`, and
  `HTTPConnection._get_hostport`, `_validate_host`, `_validate_path` and
  `putrequest` in `Lib/http/client.py`; `src/wire.rs` splits, unfolds
  and reads response headers as `FeedParser._parsegen` and `_parse_headers`
  in `Lib/email/feedparser.py` and `Compat32.header_source_parse` in
  `Lib/email/_policybase.py` do, reads each status line and head as `_read_status` and
  `_read_headers` do within `_MAXLINE` and `_MAXHEADERS`, and skips
  `100 Continue` heads up to `_MAXINTERIMRESPONSES` and returns any other
  interim status as `HTTPResponse.begin` in `Lib/http/client.py` does;
  `src/pyhttp.rs` drains a redirect body with the framing
  `HTTPResponse.begin` chooses and the chunk, chunk size and
  trailer reading of `_read_next_chunk_size`, `_read_and_discard_trailer`,
  `_get_chunk_left`, `_read_chunked` and `_safe_read`, and refuses a
  negative chunk size as `BufferedReader.read` in `Modules/_io/bufferedio.c`
  refuses its read length.
- Local changes: only the behaviour the security watch reaches is ported;
  macOS proxy settings come from `scutil --proxy` instead of the
  SystemConfiguration framework; a redirect away from HTTPS is refused with
  its status, as `fetch_public` of the Python security watch at tag
  `pre-python-removal` refused it; ureq receives no response bytes until
  the head is read whole, and every final head reaches ureq as a bare
  `200` with no headers, so ureq hands over each body, even that of a
  `204`, for the framing http.client reads, `100 Continue` heads are
  removed before ureq reads them, and an
  interim status or a head http.client refuses ends the request through a
  transport error; a reset or aborted connection fails the read as the
  socket error does in Python, where ureq would end the body; a redirect
  body is drained and discarded instead of read into memory; a Python
  exception that `fetch_public` caught as `OSError` or `ValueError`, such
  as the `ValueError` for a negative read length, becomes a refusal, and any
  other exception becomes a `Crash` value.

## HowardHinnant/HowardHinnant.github.io civil date algorithms

- Source repository: https://github.com/HowardHinnant/HowardHinnant.github.io,
  published at https://howardhinnant.github.io/date_algorithms.html
- License: public domain; the page says "Consider these donated to the
  public domain."
- Pinned version: commit `c4852d230081ba5504e60db12f5f55c57990ed0b`
- Adapted: `days_from_civil` and `civil_from_days` in
  `crates/betake-security-watch/src/pydate.rs`.
- Local changes: ported from C++ templates to `i64`; `div_euclid` replaces
  the negative-year adjustment; day numbers count from 0000-03-01, so the
  719468-day shift to the Unix epoch is dropped.

## Stratis deployment of the Nginx-Lua-Anti-DDoS check page

- Source: the HTTP 418 response of https://www.ghu-paris.fr/, served by
  Stratis's French template of C0nw0nk/Nginx-Lua-Anti-DDoS
  (`lua/anti_ddos_challenge.lua`, commit
  `fbc13649a74d34d0af22919f1c540a1e49ca5203`). No license is declared for
  the template; the copied markup is the page's visible structure.
- Fetched: 2026-11-16, one unauthenticated request.
- Copied: `fixtures/challenge-pages/nginx-lua-anti-ddos-stratis.html`, test
  data only.
- Local changes: the obfuscated challenge script, the stylesheet, the font
  link, the empty advert comments and the inline image data are dropped; the
  remaining markup and text are unchanged.

## IANA tz database compiled zone files

- Source: https://www.iana.org/time-zones, as compiled by the nixpkgs
  `tzdata` package the dev shell pins, which is also the tzdata Python's
  zoneinfo reads there.
- License: public domain, as each file's source declares.
- Pinned version: 2026c.
- Copied: under `fixtures/machine/zoneinfo/`, the TZif files of the zones
  `fixtures/machine/identity.json`, `fixtures/machine/setup.json` and
  `fixtures/machine-measure/cases.json` record as known, and the first four lines
  of `zone.tab` and `tzdata.zi`, test data only.
- Local changes: linked zones are copied as regular files; `zone.tab` and
  `tzdata.zi` keep only their first four lines.

## mozilla/readability main-content extraction

- Source repository: https://github.com/mozilla/readability
- License: Apache-2.0, copied at `licenses/readability-Apache-2.0.txt`; `crates/betake-broker/src/web_reader.rs` embeds `src/betake/readability.js` in the Rust broker binary
- Pinned version: `@mozilla/readability` 0.6.0, commit `4d5dd0bbe0bfbc44e219dc86865131e79639e30b`
- Copied unchanged: `Readability.js` as `src/betake/readability.js`, SHA-256
  `34dcab3d0832d0019f02990eed6b6124e029e8c32b9f0c6f2550544ff8dff174`. Upstream
  comments stay so the file remains byte-identical to the pinned source.
- The browser driver evaluates it inside the rendered page; no local changes.

## mozilla-firefox/firefox devtools response capture

- Source repository: https://github.com/mozilla-firefox/firefox
- License: MPL-2.0, the same text as `licenses/firefox-MPL-2.0.txt`
- Pinned version: `FIREFOX_159_0_RELEASE`
  (`9a2dc53c369c7ae5172018b35988e1d2ffeff402`),
  `devtools/shared/network-observer/NetworkObserver.sys.mjs` and
  `NetworkResponseListener.sys.mjs`
- Followed, not copied: `src/betake/firefox_experiment/data_parent.js`
  reads response bodies with the same interface sequence as the devtools
  network observer: `nsITraceableChannel.setNewListener` with an
  `nsIStreamListenerTee` that copies into an unbounded `nsIPipe`, and
  `nsIStreamConverterService.asyncConvertData` for content codings. No
  upstream text is copied. Local differences:
  - it captures only JSON and image responses of the broker's own tabs, and
    stops at the broker's size bound by failing its own sink, which the tee
    drops without affecting the page;
  - it drains the pipe on the main thread and keeps the bytes in memory only
    until the broker reads them;
  - it reads an image the page drew from the image memory cache from the HTTP
    cache with `OPEN_READONLY | OPEN_SECRETLY`, which devtools does not do.

## mozilla-firefox/firefox Login Manager field pairing and fill

- Source repository: https://github.com/mozilla-firefox/firefox
- License: MPL-2.0, the same text as `licenses/firefox-MPL-2.0.txt`
- Pinned version: the patched rapid-release build, 160.0
  (`2887d9de1f69c0e9776413da80e7ba0d1225dd9b`),
  `toolkit/components/passwordmgr/LoginManagerChild.sys.mjs`
  (`LoginFormState.getUserNameAndPasswordFields`, `LoginFormState._highlightFilledField`,
  `LoginManagerChild._fillForm`) and `LoginManager.shared.sys.mjs`
  (`Logic.isProbablyANewPasswordField`)
- Followed, not copied: `src/betake/firefox_experiment/field_actor.sys.mjs`
  calls Firefox's own pairing and new-password heuristics at run time and
  fills each field with the same two steps `_fillForm` uses: `setUserInput`
  when the value differs, then `_highlightFilledField`. No upstream text is
  copied. Local differences:
  - it fills only the focused element's login form, from values the viewer
    sends, and never stores or captures a login;
  - it skips a disabled or read-only password field as well as such a
    username field, and does not keep a username typed in another case;
  - it treats a field whose autocomplete token is `one-time-code` as a code
    field, which the Login Manager does not fill.

## mozilla-firefox/firefox same-site test against the top-level document

- Source repository: https://github.com/mozilla-firefox/firefox
- License: MPL-2.0, the same text as `licenses/firefox-MPL-2.0.txt`
- Pinned version: the patched rapid-release build, 160.0
  (`2887d9de1f69c0e9776413da80e7ba0d1225dd9b`),
  `toolkit/components/antitracking/AntiTrackingUtils.cpp`
  (`ComputeIsThirdPartyToTopWindow`, `IsThirdPartyToPartitionKeySite`),
  `netwerk/cookie/CookieCommons.cpp` (`IsSameSiteSchemeEqual`) and
  `caps/OriginAttributes.cpp` (`SetPartitionKey`)
- Followed, not copied: `src/betake/firefox_experiment/field_actor.sys.mjs`
  treats a frame as same-site with the tab only when the parent process left
  `nsILoadInfo.isThirdPartyContextToTopWindow` false on the frame document's
  channel, and the document's partition key equals the key
  `ChromeUtils.getPartitionKeyFromURL` builds for the frame's own principal
  as a top-level site. Under Fission the content process cannot read the top
  document's principal; the parent compares base domains when it opens the
  frame's channel and hands the frame the top-level site, with its scheme, in
  the partition key, which `IsThirdPartyToPartitionKeySite` also reads as the
  top-level site. No upstream text is copied. Local differences:
  - the base-domain comparison ignores scheme, so the scheme comes from the
    partition key, as `IsSameSiteSchemeEqual` adds scheme to the same-site
    cookie test, without its exception for schemes other than http and https;
  - a document with no channel, a non-content principal, or no partition key
    counts as cross-site.

## mozilla-firefox/firefox HPACK Huffman code and RFC 7541 static table

- Source repository: https://github.com/mozilla-firefox/firefox and
  RFC 7541 Appendices A and B
- License: MPL-2.0 for the Firefox file, the same text as
  `licenses/firefox-MPL-2.0.txt`; the table contents are the RFC's protocol
  constants
- Pinned version: `FIREFOX_159_0_RELEASE`
  (`9a2dc53c369c7ae5172018b35988e1d2ffeff402`),
  `netwerk/protocol/http/http2_huffman_table.txt`
- Copied as data into
  `crates/betake-live/src/suites/slice6a_network_fingerprint/hpack.rs`: the 257 Huffman codes
  as `HUFFMAN_CODES`, rewritten as `code:length` hexadecimal pairs in symbol
  order, and the 61 RFC 7541 static-table entries as `STATIC_TABLE`. The
  decoder and encoder around them are local; no Firefox code is copied.

## mozilla-firefox/firefox headless patches and build configuration

- Source repository: https://github.com/mozilla-firefox/firefox
- License: MPL-2.0, copied at `licenses/firefox-MPL-2.0.txt`, byte-identical
  to https://www.mozilla.org/media/MPL/2.0/index.txt
- Pinned version: the tag and commit in `engine/firefox/REVISION`, at first
  `FIREFOX_159_0_RELEASE` (`9a2dc53c369c7ae5172018b35988e1d2ffeff402`).
  Mozilla's task graph for 161.0.1 (group `P6MA_-MITXqOYp40IFERZg`) builds
  add-on-devel for Linux x86-64 only, so the comparison build is Mozilla's
  add-on-devel build of 161.0, built from `FIREFOX_161_0_RELEASE`
  (`9c70d5d48c866afc2e581d6b7ff6de98a1371d99`), 23 commits before the pinned
  one. Its `application.ini` reports version 161.0. `build.sh mozilla` fetches
  its `target.dmg` from task `YUWsg2JqT-i-N3ZNtYGYoA`
  (`build-macosx64-aarch64-add-on-devel/opt`, indexed as
  `gecko.v2.mozilla-release.revision.9c70d5d4….firefox.macosx64-aarch64-add-on-devel`),
  checks the hash recorded in `engine/firefox/MOZILLA_BUILD`, and unpacks the
  app with 7-Zip without mounting the image. `devenv.nix` fetches and unpacks
  the same image through Nix for the dev shell. The image's SHA-512 matches that
  task's `target.checksums`. The build is not stored in the repository.
- Adapted, not copied: `engine/firefox/patches/*.patch` modify
  `widget/headless/HeadlessWidget.{h,cpp}`,
  `widget/headless/HeadlessScreenHelper.{h,cpp}`,
  `widget/cocoa/nsDragService.mm`, `gfx/thebes/gfxPlatformMac.cpp`,
  `widget/cocoa/CompositorWidgetChild.{h,cpp}`,
  `widget/cocoa/CompositorWidgetParent.h`,
  `widget/cocoa/PCompositorWidget.ipdl`,
  `widget/headless/HeadlessCompositorWidgetParent.{h,cpp}`,
  `widget/headless/moz.build`, `dom/webserial/SerialManagerParent.cpp`,
  `dom/webserial/SerialPermissionRequest.cpp`,
  `gfx/webrender_bindings/RenderCompositor.h`,
  `gfx/webrender_bindings/RenderCompositorSWGL.{h,cpp}`, and
  `gfx/webrender_bindings/RendererOGL.cpp`, and add
  `widget/headless/HeadlessFrameCapture.{h,cpp}`,
  `widget/headless/HeadlessVideoEncoder.{h,cpp}`,
  `widget/headless/components.conf`, and
  `widget/headless/nsIHeadlessFrameCapture.idl`. Patches `0001`-`0004` derive
  from research patches 0001-0003 (#267) and 0004 (#275), and `0005`-`0008` are
  local betake patches against the pinned Firefox tree:
  - 0001 (`0001-Report-held-buttons-on-synthesized-headless-mouse-ev.patch`):
    tracks pressed buttons in file-static state instead of a class member, maps
    buttons to flags without `nsContentUtils`, and takes effect only when
    `MOZ_HEADLESS_MOUSE_BUTTONS` is 1;
  - 0002 (`0002-Take-headless-screen-colour-depth-and-HDR-from-the-e.patch`):
    unchanged from research patch 0002 apart from its commit message;
  - 0003 (`0003-Drive-in-process-drag-sessions-from-synthesized-head.patch`):
    no longer builds on 0001, moves its drag routing into
    `HeadlessWidget::SynthesizeDragFromMouse`, and takes effect only when
    `MOZ_HEADLESS_DRAG` is 1. It ports the event sequence of
    `-[ChildView doDragAction:sender:]` and
    `-draggingSession:endedAtPoint:operation:` in
    `widget/cocoa/nsCocoaWindow.mm` to the headless widget;
  - 0004 (`0004-Drive-headless-vsync-from-a-strict-timer-at-MOZ_HEAD.patch`):
    unchanged from research patch 0004 apart from its commit message;
  - 0005 (`0005-Count-repeated-presses-on-synthesized-headless-mouse.patch`,
    #335): counts repeated presses of one button within the double-click
    interval and 3 desktop pixels when `MOZ_HEADLESS_CLICK_COUNT` holds an
    interval from 1 to 5000 ms;
  - 0006 (`0006-Capture-composited-headless-frames-for-a-chrome-list.patch`,
    #354, #388, #400): adds `nsIHeadlessFrameCapture` so parent-process chrome
    can capture composited headless frames (JPEG, or hardware VideoToolbox
    H.264 on macOS with PNG stills), including GPU-process compositing over
    `PCompositorWidget`, when `MOZ_HEADLESS_FRAME_CAPTURE` is 1;
  - 0007 (`0007-Refuse-Web-Serial-port-requests-without-touching-por.patch`,
    #387): skips platform serial enumeration and rejects `requestPort()` as
    blocked when `MOZ_HEADLESS_SERIAL_BLOCKED` is 1;
  - 0008 (`0008-Skip-the-blits-a-headless-widget-discards-when-MOZ_H.patch`,
    #392): allocates a 2x2 temporary framebuffer for discarded software
    WebRender composites without readback when
    `MOZ_HEADLESS_SKIP_DISCARDED_BLITS` is 1.
  Each patch file keeps the upstream MPL-2.0 headers of the files it touches.
- `engine/firefox/mozconfig` follows the macOS aarch64 `add-on-devel`
  mozconfig of the pinned release, which Mozilla builds without PGO or LTO.
  It omits Mozilla's API keys, the JS shell and `--enable-rust-simd`.
- `engine/firefox/mozconfig.shippable` adds the optimization of Mozilla's
  `build-macosx64-aarch64-shippable/opt` task for 161.0.1: cross-language
  ThinLTO, `--enable-profile-use=cross` and `--enable-rust-simd`. It links
  with lld instead of ld64, because configure does not recognize Apple's
  current linker. `build.sh profile` fetches that task's PGO profile from task
  `S6LtBbE9RUuU7oC0oohWpw` (`generate-profile-macosx64-aarch64-shippable/opt`)
  and checks the hash recorded in `engine/firefox/PGO_PROFILE`. The profile is
  not stored in the repository.
- `engine/firefox/LINUX_PGO_PROFILE` pins the profile of Mozilla's
  `build-linux64-aarch64-shippable/opt` task for 161.0.1, which Mozilla builds
  with the x86-64 profile from task `dsnkpkKsQdiSPduj37T4jQ`
  (`generate-profile-linux64-shippable/opt`), cross-language ThinLTO and
  `--enable-profile-use=cross`. Linux packaging reads it instead of
  `PGO_PROFILE`. The profile is not stored in the repository.

## tailscale/tailscale test DERP and STUN servers

- Source repository: https://github.com/tailscale/tailscale
- License: BSD-3-Clause, copied at `licenses/tailscale-BSD-3-Clause.txt`
- Pinned version: v1.102.2, the version `tailnet/go.mod` requires
  (`tstest/integration/integration.go`, `RunDERPAndSTUN`)
- Adapted into `tailnet/internal/serve/serve_test.go` (`relays`):
  - Built from `derp/derpserver` and `net/stun/stuntest` directly, so the
    module does not take on `tstest/integration`'s dependencies.
  - Drops the WebSocket DERP handler, the listener address parameter and the
    debug logging; the relay always listens on 127.0.0.1 and discards its
    logs.

## python/cpython float summation

- Source repository: https://github.com/python/cpython
- License: PSF-2.0, upstream `LICENSE` copied at
  `licenses/cpython-PSF-2.0.txt`
- Pinned version: 3.12.14, tag `v3.12.14`, commit
  `2abcf904b8dac8c999d2b3aac76681abb333798a`, the interpreter the former Python
  broker ran on at tag `pre-python-removal`
- Ported into `crates/betake-core/src/handoff/python_float.rs`, so the Rust
  handoff merges wheel and pan deltas and spaces pointer paths to the same
  bits as Python:
  - `fsum` from `math_fsum` in `Modules/mathmodule.c`: the partials loop,
    then the exact sum from the top with the half-even fix-up across
    partials.
  - `sum` from the float path of `builtin_sum_impl` in
    `Python/bltinmodule.c`: Neumaier compensation, added at the end only
    when it is nonzero and finite, starting from the integer 0 that `sum`
    adds the first float to.
- Local changes:
  - `fsum` keeps its partials in a growable vector instead of a fixed array
    that reallocates, and drops the infinity, NaN and intermediate-overflow
    branches, because its callers pass deltas the viewer message already
    bounds to finite values.
  - `sum` takes only floats and drops the integer fast path and the fallback
    to generic addition for other objects.

## Howard Hinnant's `civil_from_days` date algorithm

- Source repository: https://github.com/HowardHinnant/howardhinnant.github.io,
  `date_algorithms.html`, published at
  https://howardhinnant.github.io/date_algorithms.html#civil_from_days
- License: public domain; the page's Summary section says "Consider these
  donated to the public domain." No license text is copied.
- Pinned version: branch `master`, commit
  `c4852d230081ba5504e60db12f5f55c57990ed0b`, the last change to the page
- Adapted: `civil_from_days` as the `Display` implementation of `UnixSeconds`
  in `crates/betake-core/src/site_pacing/time.rs`, so a breaker's reopen time
  prints as Python's `format_reopen_time` prints it.
- Local changes:
  - Ported from C++ to Rust over `i64`; `div_euclid` and `rem_euclid` replace
    the negative-era adjustment and the unsigned day-of-era cast.
  - Unix seconds are first split into whole days and the second of the day,
    and the result is written as `YYYY-MM-DDTHH:MM:SSZ` with the time of day.
  - The constants 719468 and 146097 are named, and the variables take
    descriptive names.

## python/cpython URL parsing, MIME types, base64 and str rules in result wording

- Source repository: https://github.com/python/cpython
- License: PSF-2.0, copied at `licenses/cpython-PSF-2.0.txt`. The character
  data comes from the Unicode Character Database 15.0.0, under Unicode-3.0,
  copied at `licenses/unicode-Unicode-3.0.txt`.
- Pinned version: 3.12.14, tag `v3.12.14`, the interpreter Devenv provides
- Adapted into `crates/betake-core/src/python/url.rs`: `urlsplit`,
  `urlparse`, `urlunsplit`, `urlunparse`, `urljoin`, `hostname`, `unquote`,
  `unquote_to_bytes`, `unquote_plus`, `parse_qs` and `quote_plus`, with the
  `uses_relative`, `uses_netloc` and `uses_params` lists, from
  `Lib/urllib/parse.py`, and the IPv4 and IPv6 address checks from
  `Lib/ipaddress.py`.
- Adapted into `crates/betake-core/src/python/base64.rs`: `b64decode` and
  `urlsafe_b64decode` from `Lib/base64.py`, decoding as
  `binascii.a2b_base64` in `Modules/binascii.c` does, without and with its
  `strict_mode`.
- Adapted into `crates/betake-core/src/python/mimetypes.rs`:
  `MimeTypes.guess_type` and `guess_extension` from `Lib/mimetypes.py`, and
  `_splitext` from `Lib/genericpath.py`.
- Adapted into `crates/betake-core/src/python/repr.rs` and
  `crates/betake-core/src/python/text.rs`: `str` repr from `unicode_repr` and
  the `str.lower` special cases from `handle_capital_sigma` and
  `_PyUnicode_ToLowerFull` in `Objects/unicodeobject.c`, and string escaping
  from `py_encode_basestring` in `Lib/json/encoder.py`.
- Generated: `crates/betake-core/src/python/tables.rs`, written by
  `tests/test_wording_vectors.py` at tag
  `pre-python-removal`, from that interpreter's `str.isspace`,
  `str.lower`, `str.islower`, `str.isupper`, `str.isprintable`,
  `str.isdecimal`, `unicodedata.category`, `unicodedata.decimal` and NFKD
  `unicodedata.normalize`, and from the default `types_map`, `common_types`,
  `suffix_map` and `encodings_map` of `Lib/mimetypes.py`.
- Local changes:
  - URL functions take `str` only, with fragments always split and no
    cache; `parse_qs` drops blank values and has no other options.
  - `_checknetloc` looks for delimiters in the NFKD ASCII fold of the netloc
    instead of its NFKC form; both contain the same ASCII delimiters.
  - `b64decode` takes `str` only, and its errors drop the character count
    and offending value. `b64decode_strict` stands for `validate=True` and
    only says whether the text decodes.
  - `guess_type` takes a file name, not a URL, and the tables are fixed when
    generated rather than read at run time.

## pagure.io/mailcap media type extensions

- Source repository: https://pagure.io/mailcap
- License: public domain; its `COPYING` says Red Hat disclaims any copyright
  on the `mime.types` file.
- Pinned version: 2.1.54, the `mime.types` that nixpkgs sets as the only
  entry of `mimetypes.knownfiles` in the Devenv interpreter
- Generated: the `MIME_EXTENSIONS` table in
  `crates/betake-core/src/python/tables.rs`, written by
  `tests/test_wording_vectors.py` at tag
  `pre-python-removal`, as the first extension
  `mimetypes.guess_extension` returns for each lower-case media type, from
  that file together with the `Lib/mimetypes.py` defaults.

## python/cpython difflib ratio and Unicode case tables

- Source repository: https://github.com/python/cpython
- License: PSF-2.0, copied at `licenses/cpython-PSF-2.0.txt`. The character
  data comes from the Unicode Character Database 15.0.0, under Unicode-3.0,
  copied at `licenses/unicode-Unicode-3.0.txt`.
- Pinned version: 3.12.14, tag `v3.12.14`, the interpreter Devenv provides
- Adapted into `crates/betake-observation/src/difflib.rs`:
  `SequenceMatcher(None, a, b).ratio()` from `Lib/difflib.py`, over
  characters. It keeps the autojunk rule and drops junk callbacks, the cached
  tables and the opcode methods, since only the ratio is used.
- Generated: `crates/betake-observation/src/unicode_tables.rs`, written by
  `tests/test_observation_vectors.py` at tag
  `pre-python-removal`, from that interpreter's `str.isalnum`,
  `str.casefold`, `_sre.unicode_tolower` and `re._casefix._EXTRA_CASES`.
  `crates/betake-observation/src/python.rs` matches characters under
  `re.IGNORECASE` the way `Modules/_sre/sre_lib.h` does for literals.

## python/cpython re search, json, URL parsing and Unicode tables

- Source repository: https://github.com/python/cpython
- License: PSF-2.0, copied at `licenses/cpython-PSF-2.0.txt`. The character
  data comes from the Unicode Character Database 15.0.0, under Unicode-3.0,
  copied at `licenses/unicode-Unicode-3.0.txt`.
- Pinned version: 3.12.14, tag `v3.12.14`, the interpreter Devenv provides
- Adapted into `crates/betake-page-data/src/pyre.rs`: `re.search` from
  `Lib/re/_parser.py` (parsing and `getwidth`), `Lib/re/_compiler.py`
  (`_compile`, `_optimize_charset`, `_simple`, `_compile_info`'s minimum
  width capped at `MAXCODE`) and `Modules/_sre/sre_lib.h` (the matcher, and
  the search that skips starts shorter than that minimum).
- Adapted into `crates/betake-page-data/src/json.rs`: `json.loads` from
  `Lib/json/__init__.py` (`detect_encoding`), `Lib/json/decoder.py` and
  `Modules/_json.c` (`scanstring_unicode`, `_match_number_unicode`), and
  `json.dumps` from `Lib/json/encoder.py`.
- Adapted into `crates/betake-page-data/src/url.rs`: `urlsplit`,
  `urlunsplit`, `hostname`, `port`, `parse_qsl`, `unquote_plus` and `quote`
  from `Lib/urllib/parse.py`, with the IPv4 and IPv6 address checks from
  `Lib/ipaddress.py`.
- Adapted into `crates/betake-page-data/src/text.rs`: `str` repr from
  `unicode_repr` in `Objects/unicodeobject.c`.
- Generated: `crates/betake-page-data/src/unicode_tables.rs`, written by
  `tests/page_data_unicode.py` at tag `pre-python-tooling-removal`, from that
  interpreter's `str` predicates, `str.casefold`, `_sre.unicode_iscased`,
  `_sre.unicode_tolower`, `_PyUnicode_ToUppercase`,
  `re._casefix._EXTRA_CASES`, and the NFKC check in
  `urllib.parse._checknetloc`.
- Local changes:
  - `re` supports only the truth of a search under `re.IGNORECASE`, with no
    match objects or other entry points, and refuses patterns nested deeper
    than `MAX_PATTERN_NESTING` instead of raising `RecursionError`.
  - `json` keeps integers as digit strings, decodes and nests without
    recursion up to `MAX_JSON_NESTING`, and dumps only the options
    `DumpOptions` names.
  - `urllib.parse` handles `str` only and drops the fragment.

## python/cpython str rules, int and UUID parsing in protocol messages

- Source repository: https://github.com/python/cpython
- License: PSF-2.0, copied at `licenses/cpython-PSF-2.0.txt`. The character
  data comes from the Unicode Character Database 15.0.0, under Unicode-3.0,
  copied at `licenses/unicode-Unicode-3.0.txt`.
- Pinned version: 3.12.14, tag `v3.12.14`, the interpreter Devenv provides
- Adapted into `crates/betake-protocol/src/python.rs`: `str` repr from
  `unicode_repr` in `Objects/unicodeobject.c`, and `str.isprintable`,
  `str.isspace` and `unicodedata.decimal` from `_PyUnicode_IsPrintable`,
  `_PyUnicode_IsWhitespace` and `_PyUnicode_ToDecimalDigit` in
  `Objects/unicodectype.c`.
- Adapted into `crates/betake-protocol/src/debug.rs`: the `uuid.UUID(hex)`
  check from `Lib/uuid.py`, and `int(text, 16)` from `PyLong_FromUnicodeObject`
  and `_PyUnicode_TransformDecimalAndSpaceToASCII` in `Objects/longobject.c`
  and `Objects/unicodeobject.c`.
- Local changes:
  - Characters are classed by the `unicode-general-category` crate's Unicode
    15.0.0 tables instead of CPython's generated tables, and a digit's value
    is its offset in its run of decimal digits.
  - The UUID and integer checks only answer whether CPython would parse the
    text; they build no value.

## python-pillow/Pillow separable resampling, decoding limits and mode conversion

- Source repository: https://github.com/python-pillow/Pillow
- License: MIT-CMU, copied at `licenses/pillow-MIT-CMU.txt`
- Pinned version: 13.0.0, the release `pyproject.toml` pinned at tag
  `pre-python-tooling-removal`
- Adapted into `crates/betake-image/src/resample.rs`: separable horizontal and
  vertical resampling (`ResampleFilter::Bilinear`, `ResampleFilter::Bicubic`,
  `ResampleFilter::Lanczos`) with 22-bit fixed-point coefficients from
  `src/libImaging/Resample.c`, and the box handling of `_resize` in
  `src/_imaging.c`: the box is converted to `float` before it is checked, a
  whole-pixel box of the output's size is a plain crop of the truncated box
  that zero-fills pixels past the source, as `ImagingCrop` in
  `src/libImaging/Crop.c` does, and a coefficient table over `INT_MAX` bytes
  fails as Pillow's `MemoryError` does.
- Adapted into `crates/betake-image/src/codec.rs`: `rgb_to_luma` uses Pillow's
  ITU-R 601-2 fixed-point weights `(19595 * R + 38470 * G + 7471 * B + 32768) >> 16`
  from `src/libImaging/Convert.c`; `MAX_IMAGE_PIXELS` and the
  decompression-bomb check from `_decompression_bomb_check` in
  `src/PIL/Image.py`; 16-bit grayscale PNG samples clamp to 255 as `I;16`
  converts in `src/libImaging/Convert.c`, and other 16-bit PNG samples keep
  their high byte as the `;16B` raw modes unpack in `src/libImaging/Unpack.c`.
- Local changes:
  - Resampling operates only on 8-bit 1-channel (`L`) and 3-channel (`RGB`)
    buffers with no `reducing_gap` pre-reduction and no SIMD/unsafe paths.
  - Only the three filters used by `betake` (bilinear, bicubic with `a = -0.5`,
    Lanczos-3) are implemented.
  - The horizontal pass covers every row the vertical pass reads, as Pillow's
    does; other buffers fail as `ImageError::TooLarge` when they cannot be
    allocated, where Python raises `MemoryError`.

## numpy/numpy argsort quicksort

- Source repository: https://github.com/numpy/numpy
- License: BSD-3-Clause, copied at `licenses/numpy-BSD-3-Clause.txt`
- Pinned version: 2.5.3, the release `pyproject.toml` pinned at tag
  `pre-python-removal`
- Adapted into `crates/betake-image/src/python.rs`: `numpy_argsort` from
  `aquicksort_` in `numpy/_core/src/npysort/quicksort.hpp` and `aheapsort_` in
  `numpy/_core/src/npysort/npysort_heapsort.h`, the scalar introsort
  `np.argsort` runs for `float64` wherever NumPy does not dispatch to
  x86-simd-sort, so keys at equal distance keep NumPy's order there.
- Platform scope: NumPy builds x86-simd-sort into its x86 and x86-64 wheels
  alone (`use_intel_sort` in `numpy/_core/meson.build`), and compiles its
  argsort for the `X86_V4` and `X86_V3` targets only. `X86_V3` is the
  x86-64-v3 level and needs AVX, AVX2, FMA3, BMI, BMI2, LZCNT, F16C and MOVBE
  together; `X86_V4` adds AVX-512 F, CD, VL, BW and DQ. On a CPU that meets
  either target, `aquicksort_dispatch` hands every ascending 32- and 64-bit
  argsort to it, and equal keys can then land in another order. aarch64, and an
  x86-64 build or CPU that falls back to the scalar introsort, match the port.
  Supported betake hosts and CI runners are aarch64: Linux aarch64 and Apple
  Silicon macOS. On an x86-64 host that dispatches to x86-simd-sort, the Python
  `ink_weight` can seed other clusters than the Rust port, and the tied-colour
  vector that `tests/test_image_vectors.py` recorded, at tag
  `pre-python-removal`, can differ (#788).
- Local changes: indices and the partition stack are Rust values instead of
  pointers.

## python/cpython float sum

- Source repository: https://github.com/python/cpython
- License: PSF-2.0, copied at `licenses/cpython-PSF-2.0.txt`
- Pinned version: 3.12.14, tag `v3.12.14`, the interpreter Devenv provides
- Adapted into `crates/betake-image/src/python.rs`: `python_sum` from the
  float path of `builtin_sum_impl` in `Python/bltinmodule.c`, Neumaier's
  compensated summation after the integer start `0`.
- Local changes: it sums only floats.

## python/cpython fnmatch in page waits

- Source repository: https://github.com/python/cpython
- License: PSF-2.0, copied at `licenses/cpython-PSF-2.0.txt`
- Pinned version: 3.12.14, tag `v3.12.14`, the interpreter Devenv provides
- Adapted into `crates/betake-page/src/glob.rs`: `fnmatchcase` and
  `translate` from `Lib/fnmatch.py`, with character classes read as
  `Lib/re/_parser.py` reads the class text `translate` writes.
- Local changes:
  - The pattern is matched directly, with star backtracking, instead of
    being compiled to a regular expression, and nothing is cached.

## publicsuffix/list and ko-zu/psl public suffix lookup

- Source repositories: https://github.com/publicsuffix/list and
  https://github.com/ko-zu/psl
- License: MPL-2.0 for both, copied at `licenses/firefox-MPL-2.0.txt`
- Pinned version: the list bundled in the `publicsuffixlist` 1.1.2.20261023
  wheel that `uv.lock` pinned at tag `pre-python-removal`, list version
  2026-10-22_08-36-41_UTC, commit
  `8437e5262f13305f94087abe699b4fe2be1d1de8`
- Copied unchanged: the bundled `public_suffix_list.dat` as
  `crates/betake-classifier/data/public_suffix_list.dat`.
  `tests/test_classifier_vectors.py`, at tag `pre-python-removal`, checked
  that the copy matched the bundled file.
- Adapted: `PublicSuffixList._parse`, `_preparedomain`, `_countpublic` and
  `privatesuffix` from `publicsuffixlist/__init__.py` as
  `crates/betake-classifier/src/suffixes.rs`, with unknown suffixes accepted
  and encoded IDN entries added.
- Local changes: only `privatesuffix` on a `str` domain is ported; the ICANN
  section filter, `bytes` domains and `keep_case` are dropped.

## python/cpython URL, address, IDNA and normalization code

- Source repository: https://github.com/python/cpython
- License: PSF-2.0, the CPython 3.12.14 `LICENSE` copied at
  `licenses/cpython-PSF-2.0.txt`
- Pinned version: 3.12.14, the interpreter `devenv.nix` provides
- Adapted, as the Rust crate `crates/betake-classifier`:
  - `urlsplit`, `_checknetloc`, `_check_bracketed_netloc`,
    `_check_bracketed_host` and `SplitResult.hostname` from
    `Lib/urllib/parse.py` as `src/url.rs`, for `http` and `https` URLs only,
    and `urldefrag` with the `urlparse`, `_splitparams`, `urlunparse` and
    `urlunsplit` steps it takes, for any scheme.
  - `ip_address`, the IPv4 and IPv6 string parsers, `_compress_hextets`, the
    `is_loopback`, `is_private`, `is_link_local` and `is_unspecified`
    properties and their network tables from `Lib/ipaddress.py` as `src/ip.rs`.
  - `Codec.encode`, `ToASCII` and `nameprep` from `Lib/encodings/idna.py`, and
    `punycode_encode` from `Lib/encodings/punycode.py`, as `src/idna.rs`.
  - The NFKC decomposition, canonical ordering and composition loop of
    `Modules/unicodedata.c`, including its Unicode 3.2 mode, and the final
    sigma rule of `str.lower` from `Objects/unicodeobject.c`, as
    `src/unicode.rs`.
- Local changes: decoding, error messages, `bytes` inputs and every other
  normalization form are dropped; the tables these functions read come from
  `crates/betake-classifier/data/python-unicode.txt` instead of compiled
  CPython data.

## Unicode Character Database tables recorded from CPython

- Source: the Unicode 15.0.0 Character Database and the Unicode 3.2.0
  `stringprep` tables as CPython 3.12.14 compiles them into `unicodedata` and
  `Lib/stringprep.py`
- License: Unicode License v3, copied at `licenses/unicode-Unicode-3.0.txt`, and
  PSF-2.0 for `Lib/stringprep.py`
- Derived: `crates/betake-classifier/data/python-unicode.txt`, which
  `tests/test_classifier_vectors.py`, at tag `pre-python-removal`, wrote from
  the running interpreter. It records lowercase mappings, case-ignorable and cased
  code points, compatibility decompositions, combining classes, primary
  compositions, the Unicode 3.2 assigned set and decomposition changes, the
  nameprep mapping, prohibited and bidirectional tables, Python's decimal,
  word and space classes, and the case variants `re.IGNORECASE` gives each
  ASCII letter.

## NixOS/nixpkgs Playwright Chromium packaging

- Source repository: https://github.com/NixOS/nixpkgs
- License: MIT, copied at `licenses/nixpkgs-MIT.txt`
- Pinned version: c8f90650c15282fa8656a041bfbbd2403997a9a7, the nixpkgs that
  `devenv.lock`'s devenv-nixpkgs imports
  (`pkgs/development/web/playwright/chromium.nix`, `chromium-linux`)
- Adapted into `engine/chrome/package.nix` for Linux:
  - Fetches the archive `engine/chrome/pin.json` pins by its SHA-256 instead
    of Playwright's build.
  - Sets `FONTCONFIG_FILE` instead of defaulting it, to the file
    `engine/chrome/fontconfig.nix` writes instead of `makeFontsConf`'s. It
    names only fonts from the store and fontconfig's own rules without the
    ones that include user or local files, and its build fails when a font
    planted in the home directory or a user rule is listed.
  - Drops `SSL_CERT_FILE`, `gobject-introspection` and `patchelf`.

## NixOS/nixpkgs Playwright WebKit packaging

- Source repository: https://github.com/NixOS/nixpkgs
- License: MIT, copied at `licenses/nixpkgs-MIT.txt`
- Pinned version: c8f90650c15282fa8656a041bfbbd2403997a9a7, the nixpkgs that
  `devenv.lock`'s devenv-nixpkgs imports
  (`pkgs/development/web/playwright/webkit.nix`, `webkit-linux` and `libjxl'`)
- Adapted into `engine/webkit/package.nix` for Linux arm64:
  - Fetches the archive `engine/webkit/pin.json` pins by its SHA-256 instead
    of nixpkgs's `browser-downloads.nix`.
  - Copies only `minibrowser-wpe` and `protocol.json`, drops `minibrowser-gtk`
    and `minibrowser-wpe/sys`, and drops `libvpx'` and `woff2` which the WPE
    binaries of revision 2336 do not link.
  - Wraps `minibrowser-wpe/bin/MiniBrowser` with `FONTCONFIG_FILE` from
    `engine/chrome/fontconfig.nix`, `__EGL_VENDOR_LIBRARY_FILENAMES`,
    `GBM_BACKENDS_PATH`, and `LIBGL_DRIVERS_PATH` from `mesa`,
    `WEBKIT_EXEC_PATH`, `WEBKIT_INJECTED_BUNDLE_PATH`,
    `WEBKIT_INSPECTOR_RESOURCES_PATH`, `WEBKIT_FORCE_COMPLEX_TEXT`,
    `GIO_EXTRA_MODULES`, and `LD_LIBRARY_PATH`.

## WebKit and microsoft/playwright inspector protocol definition

- Source repositories: https://github.com/WebKit/WebKit and
  https://github.com/microsoft/playwright
- Licenses: BSD-2-Clause for WebKit's inspector protocol definitions, copied
  at `licenses/webkit-BSD-2-Clause.txt`; Apache-2.0 for Playwright's added
  domains (`Dialog`, `Emulation`, `Input`, `Playwright`, `Screencast`), copied
  at `licenses/playwright-Apache-2.0.txt`.
- Pinned version: Playwright WebKit build revision 2336 (browser version 26.5,
  from Playwright `v1.62.0`, WebKit base commit
  `343e13bf22dca9d0ec227801419aab0f9001a32f`), pinned in
  `engine/webkit/pin.json`
- Copied unchanged: `protocol.json` from `webkit-ubuntu-24.04-arm64.zip` as
  `crates/betake-webkit/data/protocol.json`, SHA-256
  `448bdfe4851c841182a686d85cf3080672adbebf5dfc54d516eb3e3cd967e5fe`.
  `crates/betake-webkit/build.rs` generates the Rust protocol types from this
  copy, and `crates/betake-webkit/tests/pin.rs` fails when the installed
  build's `protocol.json` differs from it.
