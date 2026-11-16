# E10: keeping an owned Firefox engine current

Date: 2026-10-30. Evidence and a recommendation, not requirements.

The question: if live-web runs a real Firefox release with the smallest possible patch set, driven by a privileged WebExtension Experiment, how should that be set up so that security releases always ship promptly and the patches never drift into a fork? This report does not build the engine. Build time and disk use come from the sibling experiment E6.

Labels: **[M]** means measured or read from a cited source during this research. **[I]** means inferred and not yet run. Lag figures are counted in UTC days and are accurate to about ±1 day unless an hour is given.

| Reference | Identifier |
| --- | --- |
| Firefox release / beta / nightly / ESR | 159.0 (2026-10-27) / 160.0b2 / 161.0a1 / 153.6.0esr, from [product-details](https://product-details.mozilla.org/1.0/firefox_versions.json) |
| Gecko source pin | `mozilla-firefox/firefox` main at [`0b6146d`](https://github.com/mozilla-firefox/firefox/tree/0b6146da78e50813404df3e74fe0dc29257252bc), plus tags `FIREFOX_159_0_RELEASE` and `FIREFOX_153_6_0esr_RELEASE` |
| Runtime evidence from sibling experiments | E5 [#252](https://github.com/grisetio/live-web/pull/252) (honest Firefox driven by an Experiment); E9 [#256](https://github.com/grisetio/live-web/pull/256) (the same build, measured). Both are unmerged branches |

## Answer in brief

- **Layering.** A pref or env var, a privileged Experiment, or Mozilla's own build flags can carry everything except two engine changes. One is pressed buttons in headless native synthesis. The other is the headless screen's colour depth, HDR and available rect. Each is a hunk of fewer than 10 lines in `widget/headless/`. Both seams have stayed unchanged or almost unchanged through the last 12 releases. Drag and drop under native synthesis is a third, larger change, and it is optional.
- **Release line: ESR 153.** It gets the same CVE fixes on the same Tuesdays as rapid release. It sees about a tenth of the upstream churn. Mozilla's official ESR build is configured without `MOZ_REQUIRE_SIGNING`, so stock ESR should load the Experiment with prefs alone. That is measured in Mozilla's build config and source; nobody has run it yet. A rapid-release canary keeps the patches current for the 2027 ESR hop.
- **Fail-safe.** The floor is Mozilla's own signed ESR binary plus the Experiment, at the same version. When a patched build is late, the pipeline promotes the floor automatically. A patch failure then costs only that patch's benefit, never a security release. No surveyed project ships this way automatically.
- **Upstream all three headless fixes.** No Bugzilla bug exists for the buttons or screen-depth problems. A Playwright author's headless-fidelity patch with an `r=emilio` review is open now ([2083712](https://bugzilla.mozilla.org/show_bug.cgi?id=2083712)), so this kind of fix is welcome upstream.

## 1. How existing forks stay current

### 1.1 Upstream security cadence [M]

- **Firefox.** Firefox has shipped a major release every 2 weeks since 155.0 (2026-09-01). Mozilla [announced this as an experiment](https://groups.google.com/a/mozilla.org/g/dev-platform/c/qlaQ1YSlOP8) on 2026-07-09.
  - Every major in the last six months carried desktop security fixes, as did 7 of 20 dot releases. That is 16 security release events in 26 weeks, and about one a week since September.
  - Since 2026-09-15, Mozilla issues one CVE per bug, so the counts jumped. 159.0 had 167 CVEs ([mfsa2026-118](https://www.mozilla.org/en-US/security/advisories/mfsa2026-118/)) and ESR 153.6 had 145 ([mfsa2026-120](https://www.mozilla.org/en-US/security/advisories/mfsa2026-120/)).
- **Chrome.** Chrome shipped 7 security-bearing stable releases between 2026-10-01 and 10-29. Three were major promotions with 247 to 353 CVEs ([Chrome Releases](https://chromereleases.googleblog.com/)).
- **Tags precede releases.** Mozilla pushes `FIREFOX_<v>_BUILDn` tags and stages the source tarball hours to days before the public release. The 159.0 tarball was on archive.mozilla.org at 01:22 UTC on release day, and the 153.4 BUILD3 tag landed six days early.

### 1.2 Firefox-based forks [M]

The reference releases are 157.0 (09-29), 158.0.1 (10-20) and 159.0 (10-27), and ESR 153.4, 153.5 and 153.6 for the ESR-based forks. Sources are in the linked repos and release APIs.

| Project | How patches are held | Size | Security lag, days | Automation | What breaks on a rebase |
| --- | --- | --- | --- | --- | --- |
| [LibreWolf](https://codeberg.org/librewolf/source) | Patch queue (`assets/patches.txt`) applied to Mozilla's tarball, plus a separate prefs and policies repo | 66 patches, 6,919 lines; 293 prefs | Source tarball 0 / 0 / 0; binaries 1 / 1 / 0 | Forgejo CI builds against beta, RC and stable; patch-check and patch-fix scripts; no bot | UI patches (settings redesign, permissions), compile-time telemetry patch, moz.build paths. About 1 to 7 patch fixes per release. 21 commits drop patches that were upstreamed or replaced by prefs or policies |
| [Tor Browser](https://gitlab.torproject.org/tpo/applications/tor-browser) | A rebased git branch per ESR dot release, with `fixup!` and `dropme!` conventions | 258 fork commits, net +99k/-27k lines | 1 / 0 / 1 (ESR) | Rebase issue templates and wiki process, `git range-diff`; no bot. Dot rebases start on the RC tag and take hours | Android files, l10n ids, urlbar, generated tokens. Patches are not disjoint, so reordering conflicts. A major ESR hop took 19 days |
| [Mullvad Browser](https://github.com/mullvad/mullvad-browser) | Tor's base-browser branch plus its own commits | 189 commits over the ESR tag, 36 of its own | 1 / 1 / 2 | Tor's tooling | Same as Tor |
| [Zen](https://github.com/zen-browser/desktop) | `surfer` tool: one patch per touched Firefox file, plus added files | 273 patches, 14,153 lines; 1,573 added files | 4 / 1 / 2 | A sync workflow opens a PR and flags patch failures; weekly RC check | 17 of 45 merged sync PRs flagged failing patches. Fixes follow by hand, in build-fix commits |
| [Floorp](https://github.com/Floorp-Projects/Floorp) | A Gecko source repo pinned by a lock file, plus package-time patches | 40 patches, 8.2k lines; the runtime delta was not measured | 0 / 7 / 0 (no separate 158.0.1 release) | Sync PRs before release; a weekly drift report that never blocks | Modules moved into `moz-src`; Mac shim per version |
| [Waterfox](https://github.com/BrowserWorks/Waterfox) | Full fork, one replayed commit stack | 194 commits, +760k/-66k lines | 1 / 0 / 0 (ESR); skipped ESR 153.5.1 (7) | Build and release workflows only | Not documented. After the ESR 140→153 move, "almost all of the customisation options were no longer compatible" |
| [Camoufox](https://github.com/daijro/camoufox) | Ordered, stacked patch queue (each patch generated on top of the previous ones) plus additions | 54 patches, 12,850 lines; 127 added files, 55,761 lines | Beta: 157.0 skipped, 158.0.1 took 9, 159.0 not shipped. Stable channel still on 156.0.1 | Release train on the 1st and 15th; patch-guard behaviour tests; agent-assisted porting PRs | 152.0.4→156.0.1: 18 of 60 patches rejected and 8 more applied but failed to link. One applied cleanly but [collided with a new bit flag](https://github.com/daijro/camoufox/pull/806). A pref default flip caused behaviour drift with no patch failure ([#944](https://github.com/daijro/camoufox/pull/944)) |

`CloverLabsAI/camoufox` is a stale fork of `daijro/camoufox`, last pushed 2026-05-13 [M].

### 1.3 Chromium-based forks [M]

The reference releases are 156.0.8078.73, .47, 155.0.8059.84, .79, .39 and 154.0.8037.97. Lag is counted from the Chrome Releases blog post.

| Project | How patches are held | Size | Security lag, days | Automation | What breaks on a rebase |
| --- | --- | --- | --- | --- | --- |
| [ungoogled-chromium](https://github.com/ungoogled-software/ungoogled-chromium) | quilt series applied to the Chromium tarball. Patches are tiered as `core` (must track) and `extra` (droppable) | 110 patches, +2.2k/-9.3k lines; platform repos 9 to 27 each | Source 0.2 to 2.2 (median 0.95); binaries: Linux 1.8, Windows 4.4, macOS 6.8 (medians) | Hourly cron opens an update issue at 50% rollout; CI runs `validate_patches.py` against the real source; rebasing is manual | UI, prefs and build-file patches; SDK and toolchain bumps |
| [Brave](https://github.com/brave/brave-core) | `chromium_src` overrides, per-file patches, and "plaster" regex rewrites that regenerate patches | 1,302 patches; 2,103 override files (71k lines); 869 plaster files | 0.3 to 0.5 | Brockit rebase orchestrator with fixed conflict rules; CI blocks mismatched versions | A major bump conflicts in 28 to 58 patches (2 to 4.5%); a point bump touches 1 to 12. Most cost is upstream API renames, GN dependencies and tests. Overrides can [stop applying silently](https://github.com/brave/brave-core/blob/master/tools/cr/M156_codehealth.md) |
| [Helium](https://github.com/imputnet/helium) | quilt series on top of ungoogled-chromium | 346 patches, +35k/-17k lines | Core 0.6 to 1.1; every platform within 2.3 | Takes ungoogled-chromium's bump, refreshes its own patches, auto-releases | Its own UI patches |
| [Thorium](https://github.com/Alex313031/thorium) | Whole Chromium files copied over a checkout | 593 files | Never shipped any of the 7 security levels; the newest build is pre-stable 156.0.8078.28 | None | Stale overlaid files; the maintainer had no time |
| [fingerprint-chromium](https://github.com/adryfish/fingerprint-chromium) | ungoogled-chromium series plus 18 fingerprint patches. Source is published only in delayed tags | 126 patches | Newest binary, 150.0.7871.186, came 70.7 days after upstream; 6 majors behind | Workflows inherited from ungoogled-chromium only | Not observable |

### 1.4 What the survey shows [I]

1. **Patch count does not predict lag; routine does.** Brave carries over 1,300 patches and ships within 12 hours. fingerprint-chromium carries 126 and is 70 days behind, because it treats each rebase as a per-major project. Camoufox has 54 patches and lags 6 to 9 days on beta and months on stable.
2. **Day-0 forks start before the release.** LibreWolf, Tor, Waterfox, Floorp and Zen all rebase on release-candidate tags or tarballs, so their code is ready on release day. When Zen and Floorp ship 2 to 4 days late, the cause is publishing policy, not porting.
3. **Breakage falls into four classes:**
   - build-file and include-list edits (moz.build tails, unified-build chunks);
   - UI code that Mozilla is redesigning;
   - renamed or retyped internal APIs;
   - silent semantic drift, such as a pref default flip or a bit-flag collision, where the patch still applies cleanly.

   Only behaviour tests catch the fourth class (Camoufox's patch guards; Brave's code-health review).
4. **Narrow, disjoint patches in a project's own files are cheapest.** Tor's 2026 rebase retro concludes "do functionality in our own files rather than editing existing files" ([notes](https://gitlab.torproject.org/tpo/applications/wiki/-/wikis/Meetings/Rotterdam-2026-Meeting-Notes/rapid-release-rebase-retro)). The same retro warns that security patches "are now easy to reverse engineer and exploit thanks to LLMs", which argues for a tight lag target.
5. **No project auto-merges a rebase.** Every project keeps a human in the loop.

## 2. Abstraction layers and the lowest layer for each need

### 2.1 Layers, from least to most upkeep

| Layer | What it can change | Upkeep | Notes |
| --- | --- | --- | --- |
| 0. Prefs, env vars, enterprise policies | Anything Mozilla exposes as a knob | Near zero. A pref can be renamed or its default flipped, as in Camoufox #944 | The `Preferences` policy refuses `remote.*`, `marionette.*` and most `general.*` prefs [M] ([Policies.sys.mjs](https://searchfox.org/mozilla-release/source/browser/components/enterprisepolicies/Policies.sys.mjs)). A profile `user.js` has no such limit |
| 1. Privileged JS: an Experiment or autoconfig | Any chrome-only API: `windowUtils` native synthesis, `nsITextInputProcessor`, file picker, dialogs, actors | Low. These are JS API contracts, mostly additive | Experiment APIs are exposed only to extension pages, not content scripts [M] ([basics.md](https://searchfox.org/mozilla-release/source/toolkit/components/extensions/docs/basics.md)); parent-scope code reaches content through the parent process [I]. E5 drove navigation, observation, click, type, scroll, upload, dialogs, downloads, response bodies and screenshots this way [M] |
| 2a. Artifact build | JS, CSS and strings only | Low, but a development tool | "You cannot modify C, C++, or Rust source code anywhere in the tree" [M] ([docs](https://firefox-source-docs.mozilla.org/contributing/build/artifact_builds.html)). It cannot carry any of our C++ needs |
| 2b. Narrow C++ patch at one seam | One function body or constructor call | About 7 to 14% chance per rapid release that a hunk needs a refresh (section 5) | Each needs a full build |
| 3. Patches spread across many files | Anything | Camoufox-class: 6 to 18 rejections per bump | Avoid |

**Which builds can host the Experiment** [M] (source: [toolkit/moz.configure](https://searchfox.org/mozilla-release/source/toolkit/moz.configure) line 2103, [AddonSettings.sys.mjs](https://searchfox.org/mozilla-release/source/toolkit/mozapps/extensions/internal/AddonSettings.sys.mjs)). Builds default to `require_signing = is_release_or_beta and not is_esr`. When signing is required, experiments are a constant `false` and the prefs are ignored.

| Build | Experiment loads? | Evidence |
| --- | --- | --- |
| Official signed release 159 | No | Mozilla CI `config.status` has `MOZ_REQUIRE_SIGNING='1'` [M]; E5 confirmed at runtime that release ignores the prefs [M] |
| Official signed ESR 153 | Should load, with `xpinstall.signatures.required=false` and `extensions.experiments.enabled=true` | Taskcluster task `BtzauO-iRhuh79i4z10Puw` (153.7.0esr, macOS arm64) has no `MOZ_REQUIRE_SIGNING` [M]. Runtime load is untested [I] |
| Mozilla CI "add-on-devel" build of mozilla-release | Yes | E5 ran it at 159.0 [M]. It has ad-hoc signing, "Nightly" branding, and is not notarized. No ESR counterpart exists [M] |
| Any self-build with `MOZ_REQUIRE_SIGNING=` | Yes | moz.configure option; nixpkgs `enableAddonSigning = false` sets it [M] |

### 2.2 Lowest layer for each need

| Need | Seam on main (`0b6146d`) | Lowest layer | Basis |
| --- | --- | --- | --- |
| **Press `buttons`/`pressure`** | [`HeadlessWidget::SynthesizeNativeMouseEvent`, `HeadlessWidget.cpp` L397-429](https://github.com/mozilla-firefox/firefox/blob/0b6146da78e50813404df3e74fe0dc29257252bc/widget/headless/HeadlessWidget.cpp#L397-L429) sets `mButton` and `mClickCount` but never `mButtons`. [`ComputeMouseButtonPressure`](https://github.com/mozilla-firefox/firefox/blob/0b6146da78e50813404df3e74fe0dc29257252bc/widget/WidgetEventImpl.cpp#L976-L1015) returns 0 when `mButtons` is 0 | **2b**: about 8 lines plus one member that tracks pressed buttons | E9 measured `buttons` 0 and `pressure` 0 on all 1,800 native presses [M]. The privileged JS alternative `Window.synthesizeMouseEvent` takes `buttons` and `pressure`, but E5 measured that it **skips `pointerup`** [M], so it is unsafe for clicks |
| **Screen size** | [`HeadlessScreenHelper.cpp` L16-28](https://github.com/mozilla-firefox/firefox/blob/0b6146da78e50813404df3e74fe0dc29257252bc/widget/headless/HeadlessScreenHelper.cpp#L16-L28) | **0**: `MOZ_HEADLESS_WIDTH`/`HEIGHT`, in device pixels | [M] source. Whether a 2x scale needs the doubled size is untested [I] |
| **Pixel ratio** | [`nsIWidget::GetDefaultScale`, `nsIWidget.cpp` L613-620](https://github.com/mozilla-firefox/firefox/blob/0b6146da78e50813404df3e74fe0dc29257252bc/widget/nsIWidget.cpp#L613-L620) | **0**: `layout.css.devPixelsPerPx` | Matched headed in 2 of 2 launch pairs ([headless study](headless-detection-2026-10.md)) [M] |
| **Refresh rate** | [`gfxPlatform::GetSoftwareVsyncRate`](https://github.com/mozilla-firefox/firefox/blob/FIREFOX_159_0_RELEASE/gfx/thebes/gfxPlatform.cpp#L3506) | **0**: `layout.frame_rate=<Hz>` | Headless runs 60 Hz software vsync; E9 measured 16.66 ms rAF [M]. A 120 Hz identity through the pref is untested [I] |
| **`video-dynamic-range: high`** | [`nsMediaFeatures.cpp` L388-415](https://github.com/mozilla-firefox/firefox/blob/0b6146da78e50813404df3e74fe0dc29257252bc/layout/style/nsMediaFeatures.cpp#L388-L415) | **0**: `gfx.color_management.hdr.force_enabled` | [M] source |
| **Colour depth 30 and available rect** | The constructor call at [`HeadlessScreenHelper.cpp` L33-36](https://github.com/mozilla-firefox/firefox/blob/0b6146da78e50813404df3e74fe0dc29257252bc/widget/headless/HeadlessScreenHelper.cpp#L30-L39) hard-codes `rect, rect, 24, 24, 0, …, IsHDR::No` | **2b**: about 6 lines that read env vars into arguments the constructor already takes | No pref exists [M] |
| **Window frame offsets** (`mozInnerScreenY`, event `screenY`; #240) | `HeadlessWidget::WidgetToScreenOffset` (L229) | 2b, likely | Not analysed in depth |
| **HTML5 drag and drop** | No headless drag service exists. On macOS the Cocoa service aborts at [`if (!gLastDragView)`, `nsDragService.mm` L244](https://github.com/mozilla-firefox/firefox/blob/0b6146da78e50813404df3e74fe0dc29257252bc/widget/cocoa/nsDragService.mm#L235-L251) | **1** might work: test-synthesized events take the in-process session branch at [`nsBaseDragService.cpp` L333](https://github.com/mozilla-firefox/firefox/blob/0b6146da78e50813404df3e74fe0dc29257252bc/widget/nsBaseDragService.cpp#L333). The fallback is **2b**: about 3 lines adding `IsHeadlessWidget()` at L445, L526 and L592. The proper fix is a headless drag service, which is layer 3 | E5 measured native drags cancelling at once [M]. The in-process session route is untested [I]. Since 154, async-synthesized drags need the mock drag service, which exists only in test builds [M] |
| **APZ** | APZ is **not** disabled in headless. [`gfxPlatform::AsyncPanZoomEnabled`](https://github.com/mozilla-firefox/firefox/blob/0b6146da78e50813404df3e74fe0dc29257252bc/gfx/thebes/gfxPlatform.cpp#L3925-L3945) and [`nsIWidget::UseAPZ`](https://github.com/mozilla-firefox/firefox/blob/0b6146da78e50813404df3e74fe0dc29257252bc/widget/nsIWidget.cpp#L985-L1010) have no headless branch, and Mozilla runs APZ tests on headless ([1940964](https://bugzilla.mozilla.org/show_bug.cgi?id=1940964)) | **Unknown**: a runtime defect without a known seam | E5 had to set `layers.async-pan-zoom.enabled=false` because native clicks were dropped intermittently with APZ on [M]. Turning APZ off is itself a pref deviation from stock. Diagnose the cause and file it upstream (section 2.3) |

### 2.3 Upstreaming

Bugzilla searches covered summaries in Firefox::Headless (all 147 bugs) and the Widget, Panning and Zooming, Graphics, DOM: Events and Drag and Drop components. Comment search timed out, so a missing bug is not proof that none exists [M].

| Fix | Existing bugs | Chance of acceptance [I] | Effect on upkeep |
| --- | --- | --- | --- |
| Headless native synthesis tracks pressed buttons | None found | Good: small, matches real-device semantics, testable in `widget/headless/tests` | Zero once landed and reached by the tracked line |
| Env-gated headless screen description (depth, HDR, available rect), extending `MOZ_HEADLESS_WIDTH`/`HEIGHT` | [1587489](https://bugzilla.mozilla.org/show_bug.cgi?id=1587489) (screen vs window size), [1563161](https://bugzilla.mozilla.org/show_bug.cgi?id=1563161) (`availTop` on macOS headless) | Fair if additive and env-gated; poor if it changes defaults | Same |
| Headless drag service | [1806870](https://bugzilla.mozilla.org/show_bug.cgi?id=1806870) (emilio: "we could have a headless drag service"), [1812964](https://bugzilla.mozilla.org/show_bug.cgi?id=1812964) (about 108k drag-service warnings per headless test run) | Fair to good, because it helps Mozilla's own CI. It is a larger review | Same |
| Native clicks dropped with APZ on in headless | None found. Nearby: [2075035](https://bugzilla.mozilla.org/show_bug.cgi?id=2075035) (headless pan delta sign) | Needs a reduced test case first. File it as a Panning and Zooming bug (owner botond) | Lets the engine keep stock APZ |

- **Reviewers.** `widget/headless` has no owner or peers in `mots.yaml`, and the Widget module owner is spohl [M]. The latest headless patch was reviewed by emilio ([2083712](https://bugzilla.mozilla.org/show_bug.cgi?id=2083712), by dgozman of Playwright) [M].
- **Timing.** A fix that lands in Nightly reaches release in about 2 to 6 weeks on the 2-week train. It reaches ESR only at ESR 175 (2027-06-29) unless it is uplifted [I]. Upstreaming therefore removes rapid-release upkeep quickly, but ESR upkeep only after the next hop.

## 3. Fail-safe designs

**No surveyed project degrades automatically** to upstream minus a failing patch [M for the eleven projects examined]. What exists:

- **Manual dropping.**
  - Tor's rebase process allows dropping a conflicting patch and filing a ticket to restore it.
  - ungoogled-chromium removes "non-essential" (`extra`) patches until someone fixes them, and keeps `core` patches mandatory.
  - LibreWolf disables a patch by deleting one line, but its script exits 1 on any failure.
- **Continue and flag.** Zen's sync job continues past a failing patch and opens a flagged PR. Floorp's drift check never blocks, and it uses optional lookups that return "no match".
- **Deliberate hard failure.** Brave's plaster treats a zero or multiple match as "a safety feature". Camoufox's AGENTS.md says "Fail loudly instead". Both reject silent degradation, because a patch that is a silent no-op is the worse failure. Camoufox's stable channel lagging four security releases is the price.

The design in section 6.4 resolves this tension. Degradation becomes explicit and automatic: a manifest says which patches are present, and the engine falls back to a whole, known build (Mozilla's own binary). It never degrades silently or partially [I].

## 4. Release cadence and tooling

### 4.1 Cadence [M]

- **Rapid release.** Releases come every 2 weeks at 14:00 UTC, with a dot release planned a week after each major ([whattrainisitnow](https://whattrainisitnow.com/api/release/schedule/?version=160)). 160.0 is scheduled for 2026-11-10. `firefox_versions.json` says 11-06, which is unexplained.
- **ESR.** ESR 153 lives from 2026-07-21 to 2027-09-07, and its point releases ride the same 2-week train. ESR 175 arrives on 2027-06-29. ESR 140 ended at 140.17 on 09-29; ESR 115 still ships.
- **Same-day ESR fixes.** Fixes reach ESR on the same day: 153.5.1 shipped with 158.0.1. The only rapid-only security dot was 152.0.6 (07-14, critical).
- **Upstream churn per cycle** ([GitHub compare](https://github.com/mozilla-firefox/firefox)):

  | Cycle | Commits |
  | --- | --- |
  | Rapid major (156→157, 157→158, 158→159) | 3,379 to 4,214 |
  | ESR 153 point release (153.3→.4, .4→.5, .5→.6) | 140 to 465 |

### 4.2 Tooling [M]

| Tool | What it gives | Limits |
| --- | --- | --- |
| Artifact builds | Prebuilt libxul from Taskcluster | No C/C++/Rust changes, so useless for our patches |
| sccache | C++ and Rust compile cache. Mozilla CI's add-on-devel 159.0 build hit 92% and compiled in 21 min | Mozilla's shared cache is private, so a first local build is cold |
| Taskcluster | Anonymous index of official builds, symbols, `config.status`, and the exact clang, rust and cbindgen toolchains | Toolchains save the bootstrap; nothing saves the libxul build |
| Try | Mozilla's CI for patches | Needs Level 1 commit access; outsiders cannot use it |
| Official build reference | Linux cross-compile to macOS arm64 with PGO and LTO: compile 54.5 min, task 60 min | Uses private API keyfiles (Safe Browsing, location) |
| GitHub-hosted macOS arm64 runner | 3 cores, 7 GB RAM, 14 GB disk | Below Mozilla's 30 GB disk minimum |
| Source tarball | 159.0 is 815 MB, with `.asc`, `SHA256SUMS` and `SHA512SUMS` | — |
| nixpkgs `buildMozillaMach` | `extraPatches` and `enableAddonSigning`. Hydra builds `firefox-unwrapped` (159.0) and `firefox-esr-153-unwrapped` for aarch64-darwin, and both are in cache.nixos.org (118 MB) | Any override means a local build. Hydra's aarch64-darwin build took 176 min with LTO and no PGO (Darwin has none) |

**nixpkgs lag to `nixpkgs-unstable`** [M], measured from 00:00 UTC on release day over 24 events from 152.0 to 159.0:

| Event | Median | Range |
| --- | --- | --- |
| Majors | 2.0 days | 0.7 to 3.2 |
| Dot releases | 3.1 days | max 5.8 |
| Security dots (four of five) | 28 to 36 h | outlier 151.0.3 at 114 h |

The PR is usually merged before release day. The delay comes from Hydra's channel gate, which waits on a roughly 3-hour Darwin Firefox build. Waiting for nixpkgs therefore cannot meet a target under about 2 days [I].

### 4.3 ESR or rapid release for an identity that claims "any real release"

Both lines are real releases. The trade-off [M facts, I weighing]:

| | ESR 153 | Rapid |
| --- | --- | --- |
| Security | The same CVEs on the same Tuesdays, plus ESR dot releases | Gets everything first, including rare rapid-only dots |
| Rebase surface | 140 to 465 commits per cycle | 3.4k to 4.2k |
| Experiment on Mozilla's signed binary | Expected (no `MOZ_REQUIRE_SIGNING`); untested | Impossible |
| Fail-safe floor | Mozilla's signed, notarized DMG | Only an unofficial add-on-devel build or a self-build |
| Identity | `Firefox/153.0` until 2027-09. ESR-train versions are at most 11% of Firefox desktop ([StatCounter](https://gs.statcounter.com/), an upper bound). Rapid-only features show the age, for example the `image/jxl` Accept header since 158 | Matches the modal user within about a week; 157 and 158 were 1.6% of desktop each, 159 was 0.12% three days in |
| Matching the user's own Gecko | No. The user's Zen 1.24b tracks Firefox 159 (E5) | Yes |

**Recommendation: ESR 153 [I].** It is the only line where the fail-safe floor is Mozilla's own signed build and where routine rebases are about ten times rarer. The identity decision allows any real release. The residual risk is statistical: an older version may score worse on some sites. Measure challenge rates per site, as `docs/decisions.md` already requires, and switch to rapid if they show a penalty. The rapid canary keeps that switch cheap.

## 5. Patch survival evidence

Method [M]: commits per path from `gh api …/commits?path=` on `mozilla-firefox/firefox`, bucketed into release intervals 148 through 159 (12 steps). Function-body hashes were compared at each tag. The counts include backouts and mechanical tree-wide sweeps.

| Path | Commits over 148-159 | Did the seam itself change? |
| --- | --- | --- |
| `widget/headless/HeadlessWidget.cpp` | 10 | `SynthesizeNativeMouseEvent`: once, a signature type change in 153. The event-building lines never changed |
| `widget/headless/HeadlessScreenHelper.cpp` | 7 | The Screen constructor call changed once, when 154 added HDR arguments. `GetScreenRect` never changed |
| `widget/headless/` directory | 27 | — |
| `dom/base/nsDOMWindowUtils.cpp` | 53 | The `SendNativeMouseEvent` body changed once (153) |
| `widget/nsBaseDragService.cpp` | 26 | The L333 synthesized-session condition changed once (154) |
| `widget/cocoa/nsDragService.mm` | 9 | The `gLastDragView` guard never changed |
| `widget/nsIWidget.cpp` / `gfx/thebes/gfxPlatform.cpp` | 36 / 105 | `UseAPZ` and `AsyncPanZoomEnabled` never changed |
| `toolkit/mozapps/extensions/internal/AddonSettings.sys.mjs` | 0 | The signing gate is stable |

**Estimated chance a hunk needs a refresh** [I]. This uses a Laplace estimate over 12 rapid steps, counting steps where the hunk's own lines or their 3-line context changed:

| Patch | Per rapid release |
| --- | --- |
| Buttons hunk in the function body | about 7% |
| Header member | 10 to 14% |
| Screen constructor | about 14% |
| Drag-session fallback | 10 to 20% |

For a four-hunk set, the chance that at least one needs a refresh within three rapid releases is about 35 to 45%. On ESR point releases, where upstream churn is a tenth as large, a refresh should be rare. The seam bodies are identical between ESR 153 and 159, apart from the constructor arguments, so a single series is likely portable across both lines [I].

## 6. Recommended setup

### 6.1 Layering

1. **Layer 0: a pinned `user.js` and launch env vars.** These carry DPR, screen size, refresh rate, HDR media query, and the two Experiment prefs. No patch is needed.
2. **Layer 1: the Experiment.** It carries the whole driver: native mouse and wheel synthesis, `nsITextInputProcessor` keys, dialogs, picker, downloads and capture. E5 showed this parity [M]. It also carries drag, if the in-process session route proves out.
3. **Layer 2b: at most three hunks, all in `widget/headless/` or one drag-session condition:**
   - buttons tracking;
   - an env-gated screen description (depth, HDR, available rect);
   - optionally, the drag-session fallback.

   Anything else needs a new decision with a measured tell behind it.
4. **Never:**
   - layer 3;
   - stacked patches;
   - whole-file copies;
   - Juggler, Marionette or CDP.

### 6.2 Patch format

- **One git-format-patch per seam, under a plain series file.** Every patch must apply to the pristine tag on its own and in any combination: disjoint, with no shared context. CI checks each patch alone and all together with `--fuzz=0`. This is the opposite of Camoufox's stacked queue.
- **Each patch is inert unless its env var is set.** The patched binary then behaves exactly like stock when the env is absent, and the floor and patched builds differ only where the patch is enabled.
- **Each patch has a behaviour assertion in the pinned engine suite**, such as `pointerdown.buttons === 1` and `pressure === 0.5`, or `screen.colorDepth === 30`. A patch that applies but stops working fails the build. This is the lesson of Camoufox's patch guards and Brave's code-health review.
- **The build writes a manifest of the patches it applied.** The broker reports that manifest in status.
- **Record provenance in `UPSTREAM.md`** for anything adapted. Each patch links its Bugzilla bug, and is deleted once the fix reaches the tracked line.

### 6.3 Automation

- **Watcher.** An hourly job polls product-details and the archive's candidate builds, and starts work on the `BUILDn` tag before the public release. This follows ungoogled-chromium's hourly cron, and LibreWolf's and Tor's RC-tag starts.
- **Per candidate:**
  1. Fetch the tarball and verify `SHA512SUMS` and its `.asc`.
  2. Apply each patch alone, then all together.
  3. Build with sccache and Mozilla's bootstrapped toolchains.
  4. Run the deterministic pinned-engine suite against the patched build and against the floor.
  5. Publish to a local binary cache.

  The build host is the open cost question. A cross-compile from Linux, as Mozilla does, may be cheaper than the shared Mac. E6's measured build time and disk decide this; GitHub's standard macOS runners are too small [M].
- **On a failing patch:** an agent prepares the refresh from the `.rej` and opens a PR. The behaviour suite gates the merge, and a person merges. No project in the survey auto-merges, and neither should this one.
- **Rapid canary.** The same pipeline runs apply-only on every beta and release tag, with a weekly build. This catches seam drift months before it matters, and keeps the series ready for the ESR 153→175 hop.

### 6.4 Security-lag target and enforcement

| Build | Target | Benchmark |
| --- | --- | --- |
| Floor: Mozilla's signed ESR binary plus the Experiment | ≤ 24 h after Mozilla's release | Mozilla's own timing; LibreWolf, Tor and Waterfox ship day 0 or 1 [M] |
| Patched build | ≤ 48 h | Helium (≤ 1.1 days, 1 to 2 maintainers) and ungoogled-chromium source (median 0.95 days) [M] |

- **Enforcement.** The watcher, not a person, promotes. If the patched build for version V is not green within 48 h of V's release, the floor at V is promoted automatically. The broker runs whatever is promoted.
- **Status.** Status shows the engine version, the floor or patched state, the manifest, and the hours behind upstream.
- **Upstream ends ESR 153 (2027-09-07).** The canary-current series moves to ESR 175 during the overlap period, so there is no backport lane like Tor's [I].

### 6.5 The fail-safe and its one conflict

The floor is a whole, verified, signed Mozilla binary at the same version. A failed patch therefore costs only that patch's benefit:

| Patch lost | What the browser presents |
| --- | --- |
| Buttons | Presses carry 0/0 (E9's tell) |
| Screen description | Colour depth 24 and a full-screen available rect |
| Drag | Drag fails |

That is never a blocked security release [I].

**The conflict.** `docs/decisions.md` says the identity "never changes between launches". The screen patch is identity-bearing: falling back changes colour depth from 30 to 24, which a site sees as a device change. Choose one of these, or one of each:

- **(a)** Treat identity-bearing patches as must-track (ungoogled-chromium's `core`). Their failure opens an urgent fix, and the floor is used only when the 48 h budget runs out, putting security above identity stability.
- **(b)** Present only what the floor can also present until the screen patch lands upstream.

**Recommendation [I]: (a)**, and upstream the screen description first so that the conflict disappears. Given the measured seam stability, a hunk of about 6 lines missing a 48 h window should be rare.

### 6.6 Upstreaming order

1. **Headless native buttons.** It is small, has no existing bug, and removes the E9 tell for every headless Firefox user.
2. **Env-gated screen description.** It extends an existing idiom (`MOZ_HEADLESS_WIDTH`/`HEIGHT`) and removes the identity-bearing patch.
3. **A reduced test case for dropped native clicks under APZ.** That defect is what forces a pref deviation from stock today.
4. **A headless drag service**, building on emilio's suggestion in 1806870.

Check Mozilla's current contribution policy on AI-assisted patches before filing. Helium bans AI contributions outright; Mozilla's position was not researched.

### 6.7 Cost

**Measured:**
- Upstream ships about one security event a week.
- About 26 ESR point releases a year.
- One cold release-config Darwin build took 176 min on Hydra.
- The tarball is 815 MB, and the macOS build docs ask for 30 GB of free disk.
- Unpatched ESR is a 118 MB cache hit.

**Estimated** [I]:

| Item | Estimate |
| --- | --- |
| Builds | About 30 a year for ESR points and dots, plus about 50 weekly canary builds, or fewer if the canary stays apply-only |
| Machine time | 1 to 3 h per cold build; likely under 30 min with a warm sccache (Mozilla CI's add-on-devel build took 21 min) |
| Hunk refreshes on ESR | Rare, perhaps one or two a year |
| Hunk refreshes on the canary | About one every 5 to 6 weeks while 3 to 4 hunks are carried; each is a few-line refresh, minutes of agent time plus review |
| ESR hop | One a year (153→175), small because the canary keeps the series current |
| Human time | Merging refresh PRs and watching the lag status. Zero for routine security releases while the series applies cleanly |
| After the hunks land upstream | Only layers 0 and 1 remain |

For comparison, Camoufox carries 54 stacked patches, about 12,850 lines, and lags 6 to 9 days on beta. This setup would carry under 50 patch lines.

## Open items

These are the measurements the recommendation depends on. None was run here.

1. Load the Experiment on Mozilla's signed ESR 153 macOS DMG using only the two prefs, and confirm notarization survives when only the profile changes.
2. Run E5's driver on ESR 153, which carries an older `nsContentUtils::SynthesizeMouseEvent` than 159.
3. Drag through the in-process synthesized session, including a cross-origin iframe under Fission.
4. Reduce the dropped-clicks-under-APZ defect to a test case.
5. Test `layout.frame_rate=120` and `MOZ_HEADLESS_WIDTH`/`HEIGHT` with DPR 2 against the user's capture (#260).
6. Analyse the window-offset seam (#240).
7. Get E6's build time and disk figures, and choose the build host from them.
