# tests

- `tests/test_*.py` are suites. Every other module here supports them, except `tests/done.py` and `tests/live.py`, which `ci/done` and `ci/live` run.
- `tests/test_live_*.py` are the live browser suite for every engine. A plain run skips them, and `tests/live_gate.py` runs them.
- Declare each live case with `engine_neutral`, `engine_specific`, or `public_target` from `tests/live_engines.py`. The gate fails on a skip that no declaration covers.
- A live case that needs one platform's own tools carries `platform_specific` from `tests/live_engines.py` with the platforms it runs on and what it needs. On other platforms the gate counts it as a declared skip and lists it.
- A live test that fails under load carries `quarantined` from `tests/live_engines.py` with its open issue and platforms, and is not retried ([why](../docs/decisions/testing.md)). A test that skips whenever another runs carries `alternative_to`. A test that skips while the host display sleeps carries `display_awake_only` with that skip's reason. The gate lists each skip either one accepts.
- `devenv shell -- ci/live firefox-patched` runs the gate on the patched build. `--pattern` narrows it to the files a glob matches.
- A live case reaches the broker the way an agent or operator does: through the CLI, the socket, and the files the broker writes. `LiveHarness` in `tests/live_support.py` spawns the broker binary that `BETAKE_BROKER_BIN` names, and `tests/test_spawned_broker_boundary.py` fails if a live case or its support imports the Python broker or journal again.
- Suites and live cases run the CLI that `BETAKE_BIN` names and the broker that `BETAKE_BROKER_BIN` names. `devenv shell -- ci/tier1 unit` and `devenv shell -- ci/live firefox-patched` build the Rust `betake` and `betake-broker` with cargo when they are unset.
- The gate reads each engine's browser from `BETAKE_FIREFOX_PATCHED_BROWSER_DIR` or `BETAKE_FIREFOX_SIGNED_BROWSER_DIR`.
- The add-on cases read uBlock Origin from `BETAKE_UBLOCK_ORIGIN_PATH` and Consent-O-Matic from `BETAKE_CONSENT_O_MATIC_PATH`, one directory each.
- The cases that compare against Mozilla's build read it from `BETAKE_FIREFOX_MOZILLA_APP`. On Apple silicon the dev shell sets it, unless already set, to the build `engine/firefox/MOZILLA_BUILD` pins.
- A patched build made before the latest change to `engine/firefox/patches/` fails the cases that need the newer patch.
- A case that reaches a public site stays behind its own variable, such as `BETAKE_PUBLIC_SEARCH`.
- `tests/test_tailnet_phone_viewer.py` drives the handoff view in Chromium as a phone. It skips unless `BETAKE_CHROME_PHONE` is 1 and Playwright is installed: `devenv shell -- uv run --extra viewer python -m unittest tests.test_tailnet_phone_viewer`.
- `tests/test_firefox_patched_build.py` runs against the app that `BETAKE_FIREFOX_PATCHED_APP` names and skips without it.
- `tests/fates.tsv` gives each module here that imports `betake` its fate in the Rust rewrite (#552): a CLI or broker boundary case, a Rust unit test, driven directly on both binaries with what to run, dropped with the reason, or staying Python with what it needs from the Rust binaries. A module whose tests part ways is listed per class or test. Mark a boundary entry covered once its cases pin each of its tests, and any entry done once its target is gone or no longer imports `betake`; `tests/test_fates.py` checks the table. `devenv shell -- uv run python -m tests.fates` prints the open counts and the Python bytes left, for the receipts on #552.
