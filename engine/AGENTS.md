# engine

## Firefox patches

- `engine/firefox/series` orders the patches in `engine/firefox/patches/`, and `engine/firefox/REVISION` pins the release they apply to.
- [The product direction](../docs/decisions.md) sets what a patch must be. Give each patch a behavior in `crates/betake-live/src/suites/slice6a_firefox_build/behaviour.rs`, which `crates/betake-live/tests/firefox_build.rs` requires of every patch in the series, and record its source in `UPSTREAM.md`.
- `engine/firefox/check-patches` applies each patch alone, each ordered pair, and the whole series in both orders to the pinned release.
- The build-only crate `crates/betake-engine` holds the patch, release-line, bundle and pin tooling, and `devenv shell -- cargo nextest run --locked -p betake-engine` covers it without a build or the network.
- `engine/firefox/check-patches` and `engine/firefox/build.sh` run `betake-engine` through cargo, or the binary `BETAKE_ENGINE_BIN` names.
- `engine/firefox/build.sh` builds under the directory `FIREFOX_WORK` names and refuses one inside the tracked tree.
- `nix/firefox.nix` builds the same series with Mozilla's Rust and PGO profile for Nix deployments. A new release needs its source SHA-512 from Mozilla's `SHA512SUMS` in that file.
- `betake-engine firefox release-lines` computes the counts, shares, gaps and port conflicts of [the release-line report](../docs/research/esr-or-rapid-2026-11.md). It reads Mozilla's releases and advisories with the readers in `crates/betake-security-watch`.

## Playwright bundle

- `src/betake/firefox_experiment/aria.js` is generated. Change it through `betake-engine playwright rebuild` and `engine/playwright/patches/`, never by hand.
- `engine/playwright/REVISION` pins the Playwright source, and `UPSTREAM.md` records it.
- The rebuild's test reproduces the tracked bundle only with `BETAKE_PLAYWRIGHT_REBUILD` set.

## Chrome for Testing

- `engine/chrome/pin.json` pins the one Chrome for Testing Stable build that the Mac and Linux both run, by its version and the SHA-256 of its `chrome` archive for each platform ([why](../docs/decisions/lab.md#the-full-chrome-binary-in-new-headless-mode-pinned-in-this-repository-2026-11-20-orchestrator-under-552)).
- `betake-engine chrome update` moves the pin to the Stable build in Google's last known good list. It refuses a build that lacks an archive for either platform.
- `engine/chrome/package.nix` builds the pin for `devenv.nix` and downstream flake consumers. The macOS archive stays as published; on Linux the library paths are patched and the fonts are a fixed set from the store, so neither depends on the host.
- The dev shell sets `BETAKE_CHROME_FOR_TESTING_DIR` to that build unless it is already set, and `crates/betake-cdp` finds the browser there. `crates/betake-cdp/tests/pin.rs` fails when the dev shell on a pinned platform does not set the variable, or when that build reports another version than the pin.
- Downstream host configurations build the same package from their betake flake input, so a new pin reaches those hosts only when that input updates.

## Playwright WebKit

- `engine/webkit/pin.json` pins Playwright's WPE WebKit build for Linux arm64 by its revision, browser version, and archive SHA-256 ([why](../docs/decisions/lab.md#webkit-is-offered-on-linux-only-2026-11-20-orchestrator-under-552)).
- `engine/webkit/package.nix` packages the pin for `devenv.nix` on Linux arm64 with patched library paths and the same store-only font set `engine/chrome/fontconfig.nix` builds.
- The dev shell sets `BETAKE_WEBKIT_DIR` to that build on Linux arm64 unless it is already set, and `crates/betake-webkit` finds the browser and its protocol file there. `crates/betake-webkit/tests/pin.rs` fails when the dev shell on a pinned platform does not set the variable, or when the installed build's protocol file differs from `crates/betake-webkit/data/protocol.json`.
