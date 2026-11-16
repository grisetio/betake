# tests

- `tests/test_*.py` are suites. Every other module here supports them.
- `tests/test_camoufox_*.py` are the live browser suite for every engine. A plain run skips them, and `tests/live_gate.py` runs them.
- Declare each live case with `engine_neutral`, `engine_specific`, or `public_target` from `tests/live_engines.py`. The gate fails on a skip that no declaration covers.
- `devenv shell -- uv run --extra camoufox python -m tests.live_gate camoufox firefox-patched` runs the gate on both engines. `--pattern` narrows it to the files a glob matches.
- The gate reads each engine's browser from `BETAKE_CAMOUFOX_BROWSER_DIR`, `BETAKE_FIREFOX_PATCHED_BROWSER_DIR`, or `BETAKE_FIREFOX_SIGNED_BROWSER_DIR`.
- The add-on cases read uBlock Origin from `BETAKE_CAMOUFOX_ADDON_PATH` and Consent-O-Matic from `BETAKE_CONSENT_O_MATIC_PATH`, one directory each. The value an installed broker's environment holds for the first names both add-ons and fails them.
- The cases that compare against Mozilla's build read it from `BETAKE_FIREFOX_MOZILLA_APP`.
- A patched build made before the latest change to `engine/firefox/patches/` fails the cases that need the newer patch.
- A case that reaches a public site stays behind its own variable, such as `BETAKE_PUBLIC_SEARCH`.
- `tests/test_firefox_patched_build.py` runs against the app that `BETAKE_FIREFOX_PATCHED_APP` names and skips without it.
