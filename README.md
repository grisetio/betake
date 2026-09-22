# live-web

`live-web` will provide local, headed, authenticated browser access through Camoufox. It will expose a compact command-line client while one broker owns the browser process and persistent profile.

This repository defines the product boundary and v1 contract. Implementation ships as one uv-managed Python distribution; protocol and runtime work will land by responsibility as it is implemented.

## Repository ownership

This repository owns:

- the browser broker and its state rules
- the `live-web` command
- the Camoufox and Playwright integration
- the command registry and generated command reference
- protocol, behavior, and browser integration tests
- upstream attribution for adapted code

The `nix-hosts` repository owns:

- installation and version pinning
- Pi's `/live-web` administration UI
- the model-facing skill policy
- subagent capability grants
- machine-specific paths and lifecycle wiring

Browser profiles, cookies, sockets, journals, downloads, and other runtime data stay outside both repositories.

## Development

The Devenv shell provides Python 3.12 and uv, then installs the locked project environment. Enter it directly:

```console
$ devenv shell
```

With direnv installed, run `direnv allow` once instead. Run project commands through `uv run`, and check the locked environment with `devenv test`.

## Pinned Camoufox driver

The driver core pins one tested set: `camoufox==0.5.6`, `playwright==1.62.0`, and the browser build `152.0.4-beta.30`. The two Python package pins live in the `camoufox` project extra. `PINNED_BROWSER_BUILD` in `src/live_web/camoufox_driver.py` records the browser build. Launch verifies the installed Python distributions and the browser's `version.json`; a mismatch fails closed.

To run the driver for real, install the extra and fetch the pinned browser build:

```console
$ devenv shell -- uv sync --extra camoufox
$ devenv shell -- uv run camoufox fetch official/152.0.4-beta.30
$ export LIVE_WEB_CAMOUFOX_BROWSER_DIR="$(devenv shell -- uv run camoufox path)"
```

The browser downloads to the camoufox-managed cache directory. Production wiring passes that directory to `CamoufoxDriverConfig.browser_dir` and supplies a separate `profile_dir`; the driver does not read environment variables. Browser builds and profiles are runtime data and stay outside the repository.

The opt-in browser suite reads `LIVE_WEB_CAMOUFOX_BROWSER_DIR` and exercises lifecycle, observations, and input actions through the public broker and CLI contract against the real headed browser:

```console
$ LIVE_WEB_CAMOUFOX_SMOKE=1 devenv shell -- uv run python -m unittest tests.test_camoufox_smoke tests.test_camoufox_observations tests.test_camoufox_actions
```

Without `LIVE_WEB_CAMOUFOX_SMOKE=1` the suite stays browser-free.

## Start here

- [Architecture boundary](docs/architecture.md)
- [Accepted decisions](docs/decisions.md)
- [Protocol v1 contract](docs/protocol.md)
- [Research reports](docs/research/)
