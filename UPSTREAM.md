# Upstream code provenance

This repository records every copied or adapted upstream code segment here,
with its license, source repository, pinned version, and local changes.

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
- Local changes (test-time copy only, `tests/addon_support.py`):
  - The upstream rule-list URL is replaced with a loopback URL.
  - A probe script is prepended to `service.js` to report background starts,
    the rejected onboarding tab, and tab and window counts.

## microsoft/playwright injected accessibility snapshot

- Source repository: https://github.com/microsoft/playwright
- License: Apache-2.0, upstream `NOTICE` and `LICENSE` copied at
  `licenses/playwright-Apache-2.0.txt` and included in the wheel
- Pinned version: the tag and commit in `engine/playwright/REVISION`, at first
  1.62.0 (`e3950d9c140d007bd52853b45813c6274b24e36f`), the release the
  `viewer` extra pins
- Adapted: `src/betake/firefox_experiment/aria.js` bundles
  `packages/injected/src/{ariaSnapshot,ariaSnapshotDistiller,roleUtils,domUtils,selectorUtils}.ts`
  and `packages/isomorphic/{stringUtils,cssTokenizer}.ts`.
  The Firefox driver runs it in the extension's isolated content-script world.
- Local changes:
  - `engine/playwright/patches` exports `ariaNodeElement` from
    `injected/ariaSnapshot.ts`; every other source file is unchanged.
  - `engine/playwright/rebuild.py` regenerates the file byte for byte from the
    pinned commit, `engine/playwright/entry.ts` and the esbuild release pinned
    by hash in `engine/playwright/ESBUILD`, then strips comments and bundler
    annotations and writes a provenance header. It resolves `@isomorphic/*`
    through a paths-only tsconfig, because Playwright's own `strict` and
    `useDefineForClassFields` options change the output.
    `tests/test_playwright_bundle.py` holds the opt-in check that rebuilds and
    compares.

## microsoft/playwright cookie URL filter

- Source repository: https://github.com/microsoft/playwright
- License: Apache-2.0, upstream `NOTICE` and `LICENSE` copied at
  `licenses/playwright-Apache-2.0.txt` and included in the wheel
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
- License: MPL-2.0, the same text as `licenses/firefox-MPL-2.0.txt`. It is
  not included in the wheel, because the records are test data only.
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

## mozilla/readability main-content extraction

- Source repository: https://github.com/mozilla/readability
- License: Apache-2.0, copied at `licenses/readability-Apache-2.0.txt` and included in the wheel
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
- Copied as data into `tests/network_fingerprint.py`: the 257 Huffman codes
  as `HUFFMAN_CODES`, rewritten as `code:length` hexadecimal pairs in symbol
  order, and the 61 RFC 7541 static-table entries as `STATIC_TABLE`. The
  decoder and encoder around them are local; no Firefox code is copied.

## mozilla-firefox/firefox headless patches and build configuration

- Source repository: https://github.com/mozilla-firefox/firefox
- License: MPL-2.0, copied at `licenses/firefox-MPL-2.0.txt`, byte-identical
  to https://www.mozilla.org/media/MPL/2.0/index.txt. It is not included in
  the wheel, because no Firefox code ships in it.
- Pinned version: the tag and commit in `engine/firefox/REVISION`, at first
  `FIREFOX_159_0_RELEASE` (`9a2dc53c369c7ae5172018b35988e1d2ffeff402`).
  Mozilla's add-on-devel build of 160.0 used for comparison was built from
  the pinned commit. `build.sh mozilla` fetches its
  `target.dmg` from task `OEDGWKQyTMSCXx0R5FdW9g`
  (`build-macosx64-aarch64-add-on-devel/opt`, indexed as
  `gecko.v2.mozilla-release.revision.2887d9de….firefox.macosx64-aarch64-add-on-devel`),
  checks the hash recorded in `engine/firefox/MOZILLA_BUILD`, and unpacks the
  app with 7-Zip without mounting the image. `devenv.nix` fetches and unpacks
  the same image through Nix for the dev shell. The image's SHA-512 matches that
  task's `target.checksums`. The build is not stored in the repository.
- Adapted, not copied: `engine/firefox/patches/*.patch` modify
  `widget/headless/HeadlessWidget.{h,cpp}`,
  `widget/headless/HeadlessScreenHelper.{h,cpp}`,
  `widget/cocoa/nsDragService.mm` and `gfx/thebes/gfxPlatformMac.cpp`. They
  derive from research patches 0001–0003 (#267) and 0004 (#275):
  - 0001 tracks pressed buttons in file-static state instead of a class
    member, maps buttons to flags without `nsContentUtils`, and takes effect
    only when `MOZ_HEADLESS_MOUSE_BUTTONS` is 1;
  - 0003 no longer builds on 0001, moves its drag routing into
    `HeadlessWidget::SynthesizeDragFromMouse`, and takes effect only when
    `MOZ_HEADLESS_DRAG` is 1. It ports the event sequence of
    `-[ChildView doDragAction:sender:]` and
    `-draggingSession:endedAtPoint:operation:` in
    `widget/cocoa/nsCocoaWindow.mm` to the headless widget;
  - 0002 and 0004 are unchanged apart from their commit messages.
  Each patch file keeps the upstream MPL-2.0 headers of the files it touches.
- `engine/firefox/mozconfig` follows the macOS aarch64 `add-on-devel`
  mozconfig of the pinned release, which Mozilla builds without PGO or LTO.
  It omits Mozilla's API keys, the JS shell and `--enable-rust-simd`.
- `engine/firefox/mozconfig.shippable` adds the optimization of Mozilla's
  `build-macosx64-aarch64-shippable/opt` task for 160.0: cross-language
  ThinLTO, `--enable-profile-use=cross` and `--enable-rust-simd`. It links
  with lld instead of ld64, because configure does not recognize Apple's
  current linker. `build.sh profile` fetches that task's PGO profile from task
  `arBuuAedTgWrotxwtlES9w` (`generate-profile-macosx64-aarch64-shippable/opt`)
  and checks the hash recorded in `engine/firefox/PGO_PROFILE`. The profile is
  not stored in the repository.
- `engine/firefox/LINUX_PGO_PROFILE` pins the profile of Mozilla's
  `build-linux64-aarch64-shippable/opt` task for 160.0, which Mozilla builds
  with the x86-64 profile from task `dRRnDxMKQ3-FPOlXeY_FWA`
  (`generate-profile-linux64-shippable/opt`), cross-language ThinLTO and
  `--enable-profile-use=cross`. Linux packaging reads it instead of
  `PGO_PROFILE`. The profile is not stored in the repository.

## tailscale/tailscale test DERP and STUN servers

- Source repository: https://github.com/tailscale/tailscale
- License: BSD-3-Clause, copied at `licenses/tailscale-BSD-3-Clause.txt`. It
  is not included in the wheel, because the adapted code is test-only.
- Pinned version: v1.102.2, the version `tailnet/go.mod` requires
  (`tstest/integration/integration.go`, `RunDERPAndSTUN`)
- Adapted into `tailnet/internal/serve/serve_test.go` (`relays`):
  - Built from `derp/derpserver` and `net/stun/stuntest` directly, so the
    module does not take on `tstest/integration`'s dependencies.
  - Drops the WebSocket DERP handler, the listener address parameter and the
    debug logging; the relay always listens on 127.0.0.1 and discards its
    logs.

## python/cpython URL parsing, MIME types, base64 and str rules in result wording

- Source repository: https://github.com/python/cpython
- License: PSF-2.0, copied at `licenses/cpython-PSF-2.0.txt`. The character
  data comes from the Unicode Character Database 15.0.0, under Unicode-3.0,
  copied at `licenses/unicode-Unicode-3.0.txt`. Neither is included in the
  wheel, because the adapted code is in the Rust crate only.
- Pinned version: 3.12.14, tag `v3.12.14`, the interpreter Devenv provides
- Adapted into `crates/betake-core/src/python/url.rs`: `urlsplit`,
  `urlparse`, `urlunsplit`, `urlunparse`, `urljoin`, `hostname`, `unquote`,
  `unquote_to_bytes`, `unquote_plus`, `parse_qs` and `quote_plus`, with the
  `uses_relative`, `uses_netloc` and `uses_params` lists, from
  `Lib/urllib/parse.py`, and the IPv4 and IPv6 address checks from
  `Lib/ipaddress.py`.
- Adapted into `crates/betake-core/src/python/base64.rs`: `b64decode` and
  `urlsafe_b64decode` from `Lib/base64.py`, decoding as the non-strict
  `binascii.a2b_base64` in `Modules/binascii.c` does.
- Adapted into `crates/betake-core/src/python/mimetypes.rs`:
  `MimeTypes.guess_type` and `guess_extension` from `Lib/mimetypes.py`, and
  `_splitext` from `Lib/genericpath.py`.
- Adapted into `crates/betake-core/src/python/repr.rs` and
  `crates/betake-core/src/python/text.rs`: `str` repr from `unicode_repr` and
  the `str.lower` special cases from `handle_capital_sigma` and
  `_PyUnicode_ToLowerFull` in `Objects/unicodeobject.c`, and string escaping
  from `py_encode_basestring` in `Lib/json/encoder.py`.
- Generated: `crates/betake-core/src/python/tables.rs`, written by
  `tests/test_wording_vectors.py` from that interpreter's `str.isspace`,
  `str.lower`, `str.islower`, `str.isupper`, `str.isprintable`,
  `str.isdecimal`, `unicodedata.category`, `unicodedata.decimal` and NFKD
  `unicodedata.normalize`, and from the default `types_map`, `common_types`,
  `suffix_map` and `encodings_map` of `Lib/mimetypes.py`.
- Local changes:
  - URL functions take `str` only, with fragments always split and no
    cache; `parse_qs` drops blank values and has no other options.
  - `_checknetloc` looks for delimiters in the NFKD ASCII fold of the netloc
    instead of its NFKC form; both contain the same ASCII delimiters.
  - `b64decode` takes `str` only, has no `validate` mode, and its errors drop
    the character count and offending value.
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
  `tests/test_wording_vectors.py` as the first extension
  `mimetypes.guess_extension` returns for each lower-case media type, from
  that file together with the `Lib/mimetypes.py` defaults.

## python/cpython difflib ratio and Unicode case tables

- Source repository: https://github.com/python/cpython
- License: PSF-2.0, copied at `licenses/cpython-PSF-2.0.txt`. The character
  data comes from the Unicode Character Database 15.0.0, under Unicode-3.0,
  copied at `licenses/unicode-Unicode-3.0.txt`. Neither is included in the
  wheel, because the adapted code is in the Rust crate only.
- Pinned version: 3.12.14, tag `v3.12.14`, the interpreter Devenv provides
- Adapted into `crates/betake-observation/src/difflib.rs`:
  `SequenceMatcher(None, a, b).ratio()` from `Lib/difflib.py`, over
  characters. It keeps the autojunk rule and drops junk callbacks, the cached
  tables and the opcode methods, since only the ratio is used.
- Generated: `crates/betake-observation/src/unicode_tables.rs`, written by
  `tests/test_observation_vectors.py` from that interpreter's `str.isalnum`,
  `str.casefold`, `_sre.unicode_tolower` and `re._casefix._EXTRA_CASES`.
  `crates/betake-observation/src/python.rs` matches characters under
  `re.IGNORECASE` the way `Modules/_sre/sre_lib.h` does for literals.

## python/cpython re search, json, URL parsing and Unicode tables

- Source repository: https://github.com/python/cpython
- License: PSF-2.0, copied at `licenses/cpython-PSF-2.0.txt`. The character
  data comes from the Unicode Character Database 15.0.0, under Unicode-3.0,
  copied at `licenses/unicode-Unicode-3.0.txt`. Neither is included in the
  wheel, because the adapted code is in the Rust crate only.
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
  `tests/page_data_unicode.py` from that interpreter's `str` predicates,
  `str.casefold`, `_sre.unicode_iscased`, `_sre.unicode_tolower`,
  `_PyUnicode_ToUppercase`, `re._casefix._EXTRA_CASES`, and the NFKC check in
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
  copied at `licenses/unicode-Unicode-3.0.txt`. Neither is included in the
  wheel, because the adapted code is in the Rust crate only.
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
- License: MIT-CMU, copied at `licenses/pillow-MIT-CMU.txt`. It is not included
  in the wheel, because the adapted code is in the Rust crate only.
- Pinned version: 13.0.0, the release `pyproject.toml` pins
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
- License: BSD-3-Clause, copied at `licenses/numpy-BSD-3-Clause.txt`. It is not
  included in the wheel, because the adapted code is in the Rust crate only.
- Pinned version: 2.5.3, the release `pyproject.toml` pins
- Adapted into `crates/betake-image/src/python.rs`: `numpy_argsort` from
  `aquicksort_` in `numpy/_core/src/npysort/quicksort.hpp` and `aheapsort_` in
  `numpy/_core/src/npysort/npysort_heapsort.h`, the scalar introsort
  `np.argsort` runs for `float64` wherever NumPy does not dispatch to
  x86-simd-sort, so keys at equal distance keep NumPy's order there.
- Platform scope: NumPy builds x86-simd-sort into its x86 and x86-64 wheels
  alone (`use_intel_sort` in `numpy/_core/meson.build`). On a CPU with AVX2 or
  AVX-512, `aquicksort_dispatch` hands every ascending 32- and 64-bit argsort
  to it, and equal keys can then land in another order. aarch64, and an
  x86-64 build or CPU that falls back to the scalar introsort, match the port.
  Every betake host and CI runner is aarch64: oracle on Linux and the Apple
  Silicon Mac. On an x86-64 host that dispatches to x86-simd-sort, the Python
  `ink_weight` can seed other clusters than the Rust port, and the tied-colour
  vector in `tests/test_image_vectors.py` can differ (#788).
- Local changes: indices and the partition stack are Rust values instead of
  pointers.

## python/cpython float sum

- Source repository: https://github.com/python/cpython
- License: PSF-2.0, copied at `licenses/cpython-PSF-2.0.txt`. It is not included
  in the wheel, because the adapted code is in the Rust crate only.
- Pinned version: 3.12.14, tag `v3.12.14`, the interpreter Devenv provides
- Adapted into `crates/betake-image/src/python.rs`: `python_sum` from the
  float path of `builtin_sum_impl` in `Python/bltinmodule.c`, Neumaier's
  compensated summation after the integer start `0`.
- Local changes: it sums only floats.
