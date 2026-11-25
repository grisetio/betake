# engine

## Firefox patches

- `engine/firefox/series` orders the patches in `engine/firefox/patches/`, and `engine/firefox/REVISION` pins the release they apply to.
- [The product direction](../docs/decisions.md) sets what a patch must be. Give each patch a behavior test in `tests/test_firefox_patched_build.py` and record its source in `UPSTREAM.md`.
- `engine/firefox/check-patches` applies each patch alone, each ordered pair, and the whole series in both orders to the pinned release.
- `devenv shell -- uv run python -m unittest tests.test_firefox_patchset tests.test_firefox_release_lines` covers the patch tooling without a build.
- `engine/firefox/build.sh` builds under the directory `FIREFOX_WORK` names and refuses one inside the tracked tree.
- No module under `engine/` imports `betake`, because these tools outlive the Python package; `tests/test_engine_isolation.py` fails if one does. `engine/firefox/release_data.py` is the release and advisory reader `engine/firefox/release_lines.py` uses.

## Playwright bundle

- `src/betake/firefox_experiment/aria.js` is generated. Change it through `engine/playwright/rebuild.py` and `engine/playwright/patches/`, never by hand.
- `engine/playwright/REVISION` pins the Playwright source, and `UPSTREAM.md` records it.
- `devenv shell -- uv run python -m unittest tests.test_playwright_bundle` covers the rebuild. It reproduces the tracked bundle only with `BETAKE_PLAYWRIGHT_REBUILD` set.
