# Widevine on the patched Firefox build: what the published terms say

Date: 2026-11-02. Evidence, not requirements. Not legal advice.

Issue: [#304](https://github.com/grisetio/live-web/issues/304), first Acceptance item. Builds on E14 [#273](https://github.com/grisetio/live-web/issues/273), section 2, and the user's decision of 2026-10-31 to keep Widevine on until this finding lands.

## Conclusion

**No published term covers a modified build.** No Mozilla or Google document says whether Mozilla's Widevine arrangement reaches a Firefox rebuilt from source. The one licence text attached to the CDM itself requires an agreement with Google for any use.

- The CDM package that Mozilla's service points to carries Google's `LICENSE` file. It says: "You may not use, modify, sell, or otherwise distribute the Software without a separate license agreement with Google." Measured: the text is identical in 4.10.3050.0 and 4.10.3112.0.
- Google's public Widevine overview lists "Mozilla Firefox" as a supported platform and says "A license agreement is required for the use of Widevine products or services." The agreement between Google and Mozilla is not published.
- Firefox's Terms of Use cover only the "Executable Code" version "from an authorized source". They do not apply to a build compiled from source. Their only CDM passage is descriptive: Firefox "may download content decryption modules from third parties".
- Mozilla publishes no terms for its GMP update service (`aus5.mozilla.org`).
- The trademark and distribution policies govern redistribution under Mozilla's marks. live-web builds the browser on the user's machine and does not distribute it.
- No third-party Firefox build publishes a position on whether Mozilla's arrangement covers it.
  - Zen and Floorp say they do not have a Widevine licence and are seeking one from Google.
  - Tor Browser and Mullvad Browser compile EME out.
  - Distributions that ship Mozilla-branded, near-unmodified Firefox fetch the CDM as stock Firefox does, and say nothing about the licence.

**Confidence.**
- *High* that no published term grants the patched build use of the CDM. Every source a reader can reach was checked, and the sources are listed below.
- *Medium* on what that means legally. Read literally, the `LICENSE` file binds every Firefox user, and no Firefox user signs anything with Google. So in practice it is satisfied through Mozilla's unpublished agreement. Whether that agreement extends to a Firefox someone else compiled is the open question, and only Mozilla or Google can answer it.

**A separate, technical risk.** On macOS the patched build runs the CDM without Mozilla's host signatures.
- From source: Firefox loads and initialises the CDM whatever the verification result.
- From partner documentation: licence servers see an unverified platform, and production services on macOS "will typically not work".
- From inference: a site's licence proxy can then tell this build apart from Mozilla's Firefox on the same Mac. That bears on presenting as a real release.
- Not measured. Testing it needs a real licence server and the user's go.

**The user's options** (the user chooses; this report does not):
1. **Keep Widevine on as now.** Accept that no published term covers it and that premium services may refuse playback. Accept also that licence requests may mark the browser as unverified.
2. **Turn EME off with Firefox's own setting**, "Play DRM-controlled content". A page then gets the same `NotSupportedError` that a stock Firefox user with the box unticked gets, and that Linux Firefox gives by default.
3. **Disable only the Widevine plugin.** Clear Key still works, and Widevine requests fail with the same error type.
4. **Ask Mozilla** at `trademark-permissions@mozilla.com` or `legal-notices@mozilla.com`, **or ask Google** through widevine.com, whether Mozilla's arrangement covers a locally built, unredistributed Firefox. This is the only way to resolve the legal question. It is outward-facing, so the user would need to send it.
5. **Seek a Widevine licence and VMP signing of live-web's own**, as Zen and Floorp say they are doing. The only published route without a direct Google agreement is Castlabs' VMP service, which covers Electron for Content Security and Castlabs-audited Chromium or Electron builds. It does not cover Firefox.

## Question 1: Mozilla's and Google's published terms

Every source was fetched on 2026-11-02 with `curl`. Dates in brackets are the source's own.

### Firefox Terms of Use [effective 2026-09-16]

<https://www.mozilla.org/en-US/about/legal/terms/firefox/>

- Scope: "Mozilla grants you a personal, non-exclusive license to install and use the "Executable Code" version of the Firefox web browser, which is the ready-to-run version of Firefox from an authorized source that you can open and use right away."
- Source code: "We make the source code for Firefox available to you under the terms of various open source licenses, including the Mozilla Public License. This means you may use, copy, modify, and distribute Firefox to others, as long as you follow the open source licenses and the Mozilla Trademark Guidelines. These Terms only apply to the Executable Code version of Firefox, not the Firefox source code."
- CDMs, the only passage on them: "In order to play certain types of video, Firefox may download content decryption modules from third parties which may not be open source."
- Services: "You will not do anything that interferes with or disrupts Mozilla's services or products (or the servers and networks which are connected to Mozilla's services)."

The Terms of Use do not apply to the patched build, because it is not Executable Code "from an authorized source". Even for stock Firefox, they grant nothing about the CDM. They only say Firefox may download one.

### Firefox EULA [undated]

<https://www.mozilla.org/en-US/about/legal/eula/>: "Mozilla software is made available to you under the terms of the Mozilla Public License 2 … There is no separate End User License Agreement (EULA)." The only EULAs listed are outdated ones for Firefox 2.0 and 3.0.

### Mozilla's GMP update service

- Mozilla's legal index (<https://www.mozilla.org/en-US/about/legal/>) lists terms for websites, subscription services, Firefox services, Pocket, MDN Plus, Smart Window, Firefox and Thunderbird. None covers the GMP service or `aus5.mozilla.org`.
- The Mozilla Accounts terms [last updated 2026-09-16] (<https://www.mozilla.org/en-US/about/legal/terms/services/>) cover VPN, Relay, Monitor, Notes, Sync and Pocket.
- The Websites and Communications terms (<https://www.mozilla.org/en-US/about/legal/terms/mozilla/>) cover Mozilla's websites, feeds and similar.
- The Firefox Privacy Notice [effective 2026-05-04] (<https://www.mozilla.org/en-US/privacy/firefox/>) says desktop Firefox "regularly connect[s] to Mozilla's servers … to check for software updates". It does not mention CDMs, Widevine or GMP.
- **No published terms for the GMP service were found.**

The service itself, measured on 2026-11-02 with `curl` and no browser, at the GMP URL Firefox 159 formats for `Darwin_aarch64-gcc3`:
- The `release` channel and the patched build's `default` channel get byte-identical responses.
- Both point to `gmp-widevinecdm` 4.10.3112.0 on Google's CDN, `edgedl.me.gvt1.com`.
- Mozilla's service serves only the URL and a SHA-512. Google's host serves the bytes. Firefox's built-in fallback list (`toolkit/content/gmp-sources/widevinecdm.json`) points to the same CDN.

### Mozilla Trademark Guidelines [undated]

<https://www.mozilla.org/en-US/foundation/trademarks/policy/>

- "If you choose to build on or modify Mozilla's open source code for your own project, You Must: … Choose branding, logos, and trademarks that denotes your own unique identity so as to clearly signal to users that there is no affiliation with or endorsement by Mozilla."
- "You Must NOT: Use any Mozilla trademark in connection with the user-facing name or branding of your project."

The patched build uses Mozilla's own `browser/branding/unofficial`, which displays "Nightly", with `-brand-product-name = Firefox` and `-vendor-short-name = Mozilla`. Read from source at the 159.0 tag. The guidelines say nothing about CDMs.

### Distribution Policy for Mozilla Software [undated]

<https://www.mozilla.org/en-US/foundation/trademarks/distribution-policy/>

- "If you wish to distribute Firefox and other Mozilla software branded with our trademarks, you must comply with the relevant software licenses, the Mozilla Trademark Guidelines and either the Unaltered Software Distribution Policy or the terms of a written distribution agreement with Mozilla."
- "If you make any changes to Firefox or other Mozilla software, you may not redistribute that product using any Mozilla trademark without Mozilla's prior written consent and, typically, a distribution agreement with Mozilla."
- It lists "Adding extensions, add-ons or plugins" among the changes that need permission.

The policy governs redistribution. It says nothing about running a local build or fetching a CDM.

### What the CDM package says about itself

Measured on 2026-11-02. Both CDMs were downloaded from Google's CDN at the URLs Mozilla publishes, and their SHA-512 matched Mozilla's values. The packages were unpacked, not run. The `mac_arm64` package for 4.10.3050.0 (the in-tree fallback, files dated 2026-04-13) and the one for 4.10.3112.0 (served by Mozilla's service, files dated 2026-09-08) carry the same 473-byte `LICENSE`:

> Google LLC and its affiliates ("Google") own all legal right, title and interest in and to the content decryption module software ("Software") and related documentation, including any intellectual property rights in the Software. You may not use, modify, sell, or otherwise distribute the Software without a separate license agreement with Google. The Software is not open source software.
>
> If you are interested in licensing the Software, please contact www.widevine.com

Each package also contains `libwidevinecdm.dylib.sig`, Google's signature for the CDM itself. Its `manifest.json` names `clients2.google.com` as its own update URL. In about:addons, Firefox's "License information" link for Widevine points to `https://www.google.com/policies/privacy/` (`GMPProvider.sys.mjs`), which is a privacy policy, not a licence.

### Google's Widevine documentation

- Widevine DRM overview [last updated 2024-10-09] (<https://developers.google.com/widevine/drm/overview>):
  - "Note: A license agreement is required for the use of Widevine products or services."
  - "Widevine does not assess any fee for use of its products and services."
  - The platform table lists "Firefox Browser" and "Mozilla Firefox".
  - On how licences are issued: "A license request from the originating client device will be received by a partner-operated proxy mechanism (over HTTPS). This proxy mechanism will validate the request and append business rules before sending the payload to be fulfilled by the Widevine License Service."
- Widevine landing page (<https://developers.google.com/widevine>): "Available documentation is contingent upon licensing Widevine and the access level granted."
  - Google's CDM integration, VMP and browser-licensing documents are not public.
- widevine.com (<https://www.widevine.com/solutions/widevine-drm>) lists "Completion of legal agreements" as a step towards using Widevine. It does not mention browsers.

### Mozilla's announcements

- "DRM and the Challenge of Serving Users" [2014-05-14] (<https://blog.mozilla.org/en/mozilla/drm-and-the-challenge-of-serving-users/>) explains the original choice of Adobe's CDM. It does not cover rebuilt Firefox.
- Firefox 47.0 release notes [2016-06-07] (<https://www.mozilla.org/en-US/firefox/47.0/releasenotes/>): "Support for Google's Widevine CDM on Windows and Mac OS X so streaming services like Amazon Video can switch from Silverlight to encrypted HTML5 video."
- Mozilla's support article "Watch DRM content on Firefox" (<https://support.mozilla.org/en-US/kb/enable-drm>) returned a client challenge to `curl`, so it was not read.

## Question 2: How third-party Firefox builds handle Widevine

All sources were fetched on 2026-11-02. Repository files are cited at pinned commits.

**Firefox's own defaults.**
- Read from source: Firefox 159's configure enables EME for every desktop browser build, whatever the branding. `toolkit/moz.configure` says "Widevine is enabled by default in desktop browser builds."
- On Linux, `media.eme.enabled` defaults to false. `StaticPrefList.yaml` explains: "DRM requires downloading and installing proprietary binaries, which users on an open source operating systems didn't opt into."

| Build | Widevine | How the CDM arrives | What it says about the licence |
| --- | --- | --- | --- |
| Debian `firefox`, `firefox-esr` | Built in; Linux default off | Firefox's default GMP service; no override found | Nothing. The changelog has "Do not disable EME. Closes: #838478." (49.0-2, 2016) |
| Ubuntu snap (Canonical) | Built in, official branding, `MOZILLA_OFFICIAL=1` | Firefox's default GMP service; no override found | Nothing |
| Fedora | Built in, official branding | Firefox's default GMP service; no override found | Nothing. A changelog entry reads "Call restorecon for widevine only (rhbz#2342243)" |
| Arch | Built in, official branding | Firefox's default GMP service; no override found | Nothing. The wiki [revised 2026-10-17] says Widevine on Linux plays "720p video (or lower)" |
| LibreWolf | Built in; off, and `media.gmp-manager.url` set to `data:` | Mozilla's GMP service once the user enables it | FAQ: DRM off "due to privacy, security, and freedom concerns". No licence position from the project |
| Waterfox | Built in; off by default from 6.7.1 | Mozilla's service for the list, Google's hosts for the bytes | Support page: "The Widevine CDM is proprietary software from Google, downloaded from Google's servers." A maintainer says DRM needs the official tarball "due to DRM signing requirements" |
| Floorp | CDM installs, playback not supported | Downloaded at startup (maintainer, 2023); service not stated | "Widevine integration requires legal and technical onboarding with Google, and may also require product-specific signing" |
| Zen | Built with `--enable-eme=widevine` | Not stated | "Zen Browser currently lacks DRM support, as it does not yet have a Widevine license." The FAQ points users to "a browser that has a Widevine license, such as Mozilla Firefox" |
| Tor Browser | Removed at build: `--disable-eme` | None | Mozconfig: "Let's make sure no preference is enabling either Adobe's or Google's CDM." |
| Mullvad Browser | Removed at build: `--disable-eme` | None | Same mozconfig line |

Sources:
- Debian: <https://salsa.debian.org/mozilla-team/firefox/-/blob/ea69814427d353bd7b809656eae7ca20d3afb07d/debian/browser.mozconfig.in>, and `debian/changelog` at the same commit.
- Ubuntu: <https://github.com/canonical/firefox-snap/blob/1f5c5b2c48ff1b4403beadd39b380adbf25ee318/mozconfig.in>.
- Fedora: <https://src.fedoraproject.org/rpms/firefox/blob/7166581ea34f2b167d3662872cd3c928600bff05/f/firefox.spec>.
- Arch: <https://gitlab.archlinux.org/archlinux/packaging/packages/firefox/-/blob/c282cd3f6d9a80ac2cf1c763979313e62218a3ad/PKGBUILD> and <https://wiki.archlinux.org/title/Firefox>.
- LibreWolf: <https://codeberg.org/librewolf/settings/src/commit/590dd1c2e3c248f4b3023093520e9fcd642dd899/librewolf.cfg> and <https://librewolf.net/docs/faq/>.
- Waterfox:
  - <https://www.waterfox.com/support/drm-content/>
  - <https://www.waterfox.com/releases/6.7.1/>
  - <https://github.com/BrowserWorks/waterfox/issues/3948#issuecomment-3824813678>, by the maintainer account MrAlex94 [2026-01-30]
- Floorp: <https://github.com/Floorp-Projects/floorp-docs-neo/blob/83d14336bbcecde62cd5b5db99b31bbb7823918f/docs/issue-tracker/drm.mdx>.
  - An earlier revision said a licence costs "at least $5,000". It was removed on 2026-08-28 as outdated.
  - A maintainer wrote in 2023 that videos "will not play because they are not signed by Google": <https://github.com/Floorp-Projects/Floorp/issues/272#issuecomment-1589005540>.
- Zen: <https://github.com/zen-browser/docs/blob/765737d3e70e29994e23d66a617bc09f17e74653/content/docs/faq.mdx> [last changed 2025-08-09] and <https://github.com/zen-browser/desktop/blob/8f3ca12613c8d1794467389fcb287766107fd7f3/configs/macos/mozconfig>.
- Tor Browser: <https://gitlab.torproject.org/tpo/applications/tor-browser/-/blob/a4d48f41e52899feabc710ef77355562fdc94e3d/mozconfig-linux-x86_64> (tag `tor-browser-153.6.0esr-16.0-1-build3`).
- Mullvad Browser: <https://gitlab.torproject.org/tpo/applications/mullvad-browser/-/blob/fcefe3abd32cda00b19b321ce7abf34fa7098cba/mozconfig-linux-x86_64>.

What the builds have in common:
- No project says that Mozilla's agreement with Google covers it, or that it does not.
- Builds with their own branding that want full playback (Zen, Floorp) describe their own licence and signing process with Google.
- Projects that fetch the CDM without one (LibreWolf, Waterfox from repositories, Floorp) report failures on some services. One of them is HBO's `vmp_platform_not_verified`, in LibreWolf issue [#1434](https://codeberg.org/librewolf/issues/issues/1434) [2024-07-16].
- These are statements by the projects themselves, not Google's terms.

## Question 3: Host verification, unverified CDMs and licence servers

Firefox source was read at `FIREFOX_159_0_RELEASE` (`9a2dc53c`), the patched build's base. Chromium source was read at `main` (`b68f030d`) on 2026-11-02. Each claim is marked measured, read from source, or inferred.

1. **Which files Firefox offers for verification on macOS.** *Read from source.*
   - `GMPChild::MakeCDMHostVerificationPaths` pairs each host file with a `.sig` path: the CDM library (`<lib>.sig`), the plugin-container, `firefox` and `XUL`.
   - On macOS the `.sig` for a binary is expected in the bundle's `Contents/Resources/` (`GetSigPath`), for example `Contents/Resources/XUL.sig`.
2. **Who makes those `.sig` files.** *Read from source.*
   - Mozilla's release signing does. `taskcluster/gecko_taskgraph/util/signed_artifacts.py` applies the `gcp_prod_autograph_widevine` format to the macOS `.dmg`, the Windows build and the Linux tarball.
   - `taskcluster/docs/signing.md`: "We sign specific files inside the package and rebuild the `precomplete` file that we use for updates."
   - Partner repacks are stripped of this format so they are not re-signed (`_strip_widevine_for_partners`).
   - *Inferred:* the patched build has no host `.sig` files, because `engine/firefox/build.sh` has no signing step and Mozilla's signing keys are not available outside its pipeline. Not measured on a built bundle. The CDM's own `.sig` does ship inside Google's package (measured above).
3. **Whether Firefox asks the CDM to verify.** *Read from source.*
   - `ChromiumCDMAdapter::GMPInit` calls the CDM's `VerifyCdmHost_0` only `#ifdef MOZILLA_OFFICIAL`.
   - The patched mozconfig sets `MOZILLA_OFFICIAL=1`, so the patched build makes the call.
   - A missing `.sig` opens as `kInvalidPlatformFile` (`HostFile`), so the CDM receives an invalid signature handle for each host file.
4. **Whether a failed verification stops the CDM.** *Read from source.* No.
   - Firefox logs the result and passes it to `MOZ_DIAGNOSTIC_ASSERT(result, "Verification failed!")`, then initialises the CDM.
   - `MOZ_DIAGNOSTIC_ASSERT` is a no-op unless `MOZ_DIAGNOSTIC_ASSERT_ENABLED`. That flag is set only for debug, Nightly or Developer Edition builds (`moz.configure`).
   - The 159.0 milestone with `--disable-debug` is none of these.
   - The CDM API header says that `VerifyCdmHost_0` "returns true as soon as possible and processes the files asynchronously". The outcome therefore lives in the CDM, not the host.
   - Chromium does the same: `cdm_module.cc` records `Media.EME.CdmHostVerificationStatus` and loads the CDM anyway. Chromium enables host verification only for Chrome-branded builds (`media/media_options.gni`, `enable_cdm_host_verification`).
   - *Measured* (E14): on the patched build, EME obtained and used CDM 4.10.3112.0 against a loopback fixture.
5. **Whether licence servers refuse an unverified CDM.**
   - Google's VMP documentation is not public (see Question 1).
   - Castlabs, a Widevine partner, publishes the status the licence server returns. Source: <https://github.com/castlabs/electron-releases/wiki/VMP> [edited 2026-10-23].
     - "PLATFORM_UNVERIFIED — Widevine is working but VMP is not enabled. Expected on Linux. On macOS/Windows this means production streaming services will typically not work."
     - "PLATFORM_TAMPERED — VMP is enabled but one or more signatures are broken or missing. Production playback will likely fail."
   - Castlabs' README: "Previously a license agreement with Google Widevine was required to get your own VMP signing certificate" (<https://github.com/castlabs/electron-releases/blob/059d79860d288044df48e8839d9c621dee4a17e1/README.md>).
   - *Inferred:*
     - On macOS the patched build's licence requests report one of those two statuses.
     - Services that enforce VMP refuse them, as the Waterfox, Floorp and LibreWolf reports describe.
     - Services that do not enforce it still see the status.
     - Since Mozilla's signed build reports a verified platform, a licence proxy can tell the patched build apart from Firefox on the same machine.
   - *Not measured.* Measuring this needs a real licence server, which #304 leaves out of scope without the user's go.

## Question 4: What a person can choose in stock Firefox

All read from source at the 159.0 tag.

- **"Play DRM-controlled content"** (`play-drm-content` in `preferences.ftl`, under "Digital Rights Management (DRM) Content").
  - This is the `media.eme.enabled` pref (`config/tabs-browsing.mjs`). It is shown when `browser.eme.ui.enabled` is true.
  - It defaults to on, except on desktop Linux, where it is off.
  - The enterprise policy `EncryptedMediaExtensions` can set it and lock it.
- **What a page sees when it is off.**
  - `navigator.requestMediaKeySystemAccess` stays defined; the WebIDL has no pref guard.
  - For any key system except Clear Key, the call rejects with `NotSupportedError` and the message "EME has been preffed off" (`MediaKeySystemAccessManager.cpp`).
  - Clear Key keeps working: "we want the pref "media.eme.enabled" only taking effect on proprietary DRMs".
  - Unless the pref is locked, the browser shows the notification bar "You must enable DRM to play some audio or video on this page." with an "Enable DRM" button. In headless live-web nobody sees it.
- **Disabling only the Widevine plugin** (about:addons, `media.gmp-widevinecdm.enabled`): Widevine requests reject with `NotSupportedError` and "Widevine EME disabled". The same notification is offered.
- **Effect on the installed CDM.**
  - Turning EME off marks every EME plugin `appDisabled` and uninstalls it (`GMPProvider.sys.mjs`, `onPrefEMEGlobalEnabledChanged`).
  - The update check skips a plugin whose own pref is off: "has been disabled; skipping check" (`GMPInstallManager.sys.mjs`).
  - The GMP service is still queried for OpenH264, which is not an EME plugin.

The page-visible result of turning EME off is the same on the patched build and on Mozilla's build, because it comes from unpatched Gecko code. A page cannot tell "off by choice" from Linux Firefox's default, or from LibreWolf. It can tell either from a Firefox that grants Widevine.

## Method and limits

- Only public sources were read, with `curl`, `gh` and `git ls-remote`. No browser was run, and no request carried identifying data.
- Two Widevine CDM packages were downloaded from Google's public CDN, checked against Mozilla's published SHA-512 values and unpacked into scratch space. They were not executed. Nothing was kept.
- The Google–Mozilla agreement, Google's partner-only Widevine documents and Mozilla's support article could not be read.
- This report records what published sources say. It is not a legal opinion.
