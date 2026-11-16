# firefox_experiment

- A file reaches the browser only when `EXPERIMENT_FILES` in `src/betake/firefox_driver.py` lists it.
- `src/betake/firefox_experiment/aria.js` is generated. [engine/AGENTS.md](../../../engine/AGENTS.md) says how to change it.
- `devenv shell -- uv run python -m unittest discover -s tests -p 'test_firefox_*.py'` runs the browser-free suites.
- A change here requires the live gate on the patched Firefox before completion: `devenv shell -- uv run python -m tests.live_gate firefox-patched`.
