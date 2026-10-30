# E13: Chromium patch set, the twin of E6

Date: 2026-10-30. Evidence, not requirements.

E13 measures a Chromium release built from source with the smallest patch set live-web would own, the same way E6 measures Firefox 159. This pass stopped at the first step: **a supported macOS Chromium build needs full Xcode, and this Mac has only the Command Line Tools.** No source was fetched, nothing was built, and no patch was written. The task said to stop at this point rather than download about 100 GB that could not be built.

Labels:
- **Measured**: run on this Mac in this experiment.
- **Source**: read in Chromium at tag `156.0.8078.80` (`fb096c0011f9`), cited as `path:line`.
- **Inference**: reasoning not yet measured.

## Target versions (Measured)

From `chromiumdash.appspot.com/fetch_releases` for Mac on 2026-10-30:

| Channel | Version | Chromium commit |
| --- | --- | --- |
| Stable | 156.0.8078.80 | `fb096c0011f9` |
| Beta | 158.0.8127.2 | `681cd621e82e` |
| Dev | 159.0.8130.0 | `e135fb9d360c` |

Beta's previous version was 157.0.8103.15, so Beta moved straight from M157 to M158. The Beta and Dev `--fuzz=0` checks are therefore against M158 and M159, two and three milestones past Stable.

## Toolchain gate

### Host (Measured)

- macOS 26.5 (25F71), Apple M4 Pro, 12 cores, 24 GiB, 450 GB free.
- `xcode-select -p` is `/Library/Developer/CommandLineTools`. CLT 26.4.0.0.1774242506, which ships SDKs 15, 15.4 and 26.4. No Xcode is installed.
- `xcodebuild`, `actool` and `ibtool` are absent. `xcrun -sdk macosx --show-sdk-path`, `--show-sdk-version` and `--show-sdk-build-version` answer from the CLT. `--show-sdk-platform-path` fails: "unable to lookup item 'PlatformPath' from command line tools installation".

### Where `gn gen` stops (Measured, Source)

`gn gen` needs the full checkout, so it was not run. Instead, `engine/chromium/check-toolchain.sh` fetches the two SDK probes from the pinned revision and runs them as `gn gen` would. `build/config/mac/mac_sdk.gni` calls both through `exec_script` before anything is built (`:113`, `:131`). Both fail here:

| Probe | Called from | Failure on CLT only |
| --- | --- | --- |
| `build/config/apple/sdk_info.py` | `mac_sdk.gni:113` | It runs `xcodebuild -version` whenever system Xcode is used (`sdk_info.py:66`). That exits 1: "tool 'xcodebuild' requires Xcode". It would also ask for the SDK platform path (`:103`), which the CLT cannot answer. |
| `build/mac/find_sdk.py` | `mac_sdk.gni:131` | It looks for SDKs under `<developer dir>/Platforms/MacOSX.platform/Developer/SDKs` (`find_sdk.py:85–92`), a layout only Xcode has, and raises "Install Xcode, launch it, accept the license agreement…". |

`docs/mac_build_instructions.md:17` lists Xcode as a requirement.

The only alternative to system Xcode is the hermetic toolchain in `build/mac_toolchain.py`. It downloads `infra_internal/ios/xcode/xcode_binaries` from CIPD and needs a Google account (`mac_toolchain.py:11, 58`). That is Google-internal and excluded.

### What else the macOS build needs from Xcode (Source)

Beyond those two probes, the macOS toolchain deliberately avoids Xcode tools:
- Asset catalogs (`actool`) are compiled only for iOS (`build/toolchain/apple/toolchain.gni:907–910`, crbug.com/965663).
- `nm` and `otool` are LLVM's (`toolchain.gni:628–633`).
- `chrome`'s `Assets.car` is a prebuilt file that is copied in (`chrome/BUILD.gn:677–680`).

**Inference:** a CLT-only build might get past `gn gen` with a local shim for the two probes, using the CLT's 26.4 SDK. That is unsupported, and it would add a toolchain patch that every release has to carry. Whether it works can only be found out after the full fetch, and any later step that needs Xcode would only show up mid-build. It was not attempted.

## What the user must provide

| Need | Value | Basis |
| --- | --- | --- |
| Xcode | **Xcode 26.4 or newer.** Chromium's bots use Xcode 26.4 (17E192), which runs only on macOS 26.2 and later (`mac_toolchain.py:61–66`). This Mac runs 26.5. The SDK must be at least 15 (`mac_sdk_overrides.gni:10`). Bots build with SDK 26.5 (25F70) (`mac_sdk.gni:51, 56`), so an Xcode that ships SDK 26.5 matches them exactly. | Source |
| Who installs it | The user. Xcode comes from the App Store or developer.apple.com and needs an Apple ID. The license must be accepted once with admin rights (`sudo xcodebuild -license accept`, or by launching Xcode). Installing it is a host change for `nix-hosts`, not for this repository. | Source (`mac_build_instructions.md:395–402`) |
| No global switch | `xcode-select -p` honours `DEVELOPER_DIR` (Measured). Setting `DEVELOPER_DIR` for the Chromium build alone avoids `sudo xcode-select -s`, so the active developer directory stays the CLT and E6's Firefox build is unaffected. | Measured |
| Xcode disk | About 10–15 GB installed with only the macOS platform, plus the `.xip` while it unpacks. | Inference |
| Chromium disk | A `fetch --no-history` checkout of about 30 GB, plus an official-like `out/` of about 20–50 GB. ThinLTO and PGO objects push it towards the top of that range. Free disk is 450 GB, far above the 50 GB floor. | Inference from `mac_build_instructions.md:92` and E11 |

To check the gate after installing Xcode, run `engine/chromium/check-toolchain.sh` with `DEVELOPER_DIR` pointing into the Xcode bundle. It exits 0 when both probes pass.

## Not done in this pass

Each of these needs a buildable toolchain, so none was done:
- the source fetch and its time and disk;
- the clean official-like build, the patch set, and incremental rebuilds;
- `--fuzz=0` application to Beta and Dev;
- efficiency and input-fidelity runs.

For the same reason there are no E13 rows to put beside the Firefox numbers from E9, E11 and E6. The tables come with the build.

When Xcode is installed, the plan is unchanged:
- **Fetch:** a no-history fetch of Stable `156.0.8078.80` into `.work/e13/`.
- **Build args:** `is_official_build`, `is_debug=false`, `symbol_level=0`, `proprietary_codecs`, `ffmpeg_branding="Chrome"`, and not Chrome-branded. Non-branded builds may use system Xcode (`mac_sdk.gni:79–83`).
- **Patches:** one per seam, at E11's seams: press buttons and pressure, headless screen and DPR from the identity, drag-and-drop, frame clock if headless gets it wrong, and E11's router-level input seam (P2).
- **Parallelism:** capped so that it plus any E6 jobs never exceeds 12.

## Reproduce

- `engine/chromium/REVISION` pins the Stable commit.
- `engine/chromium/check-toolchain.sh` fetches the SDK probes from that commit into `$E13_WORK` and runs them.
