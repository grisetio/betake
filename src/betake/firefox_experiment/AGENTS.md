# firefox_experiment

- A file reaches the browser only when `FILES` in `crates/betake-firefox/src/extension.rs` lists it.
- `src/betake/firefox_experiment/aria.js` is generated. [engine/AGENTS.md](../../../engine/AGENTS.md) says how to change it.
- `devenv shell -- cargo nextest run --locked -p betake-firefox -p betake-firefox-adapter` runs the browser-free tests.
- A change here requires the live gate on the patched Firefox before completion: `devenv shell -- ci/live firefox-patched`.
