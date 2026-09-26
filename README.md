# live-web

`live-web` will provide local, headed, authenticated browser access through Camoufox. It will expose a compact command-line client while one broker owns the browser process and persistent profile.

This repository defines the product boundary and v1 contract. Implementation ships as one uv-managed Python distribution; protocol and runtime work will land by responsibility as it is implemented.

## Repository ownership

This repository owns:

- the browser broker and its state rules
- the `live-web` and `live-web-broker` commands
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

## Wheel installation

[Build and inspect the wheel](docs/distribution.md) documents the locked build, isolated installation, installed-artifact checks, and complete wheel-member inspection. Managed deployment remains in `nix-hosts`.

## Pinned Camoufox driver

The driver core pins one tested set: `camoufox==0.5.6`, `playwright==1.62.0`, and the browser build `152.0.4-beta.30`. The two Python package pins live in the `camoufox` project extra. `PINNED_BROWSER_BUILD` in `src/live_web/camoufox_driver.py` records the browser build. Launch verifies the installed Python distributions and the browser's `version.json`; a mismatch fails closed.

Install the Camoufox extra, then run the resumable local setup:

```console
$ devenv shell -- uv sync --extra camoufox
$ export LIVE_WEB_DATA_DIR="$HOME/.local/share/live-web"
$ export LIVE_WEB_RUNTIME_DIR="${XDG_RUNTIME_DIR:-$TMPDIR/live-web-$UID}"
$ export LIVE_WEB_SOCKET_PATH="$LIVE_WEB_RUNTIME_DIR/broker.sock"
$ export LIVE_WEB_CAMOUFOX_BROWSER_DIR="$(devenv shell -- uv run python -c 'from camoufox.pkgman import INSTALL_DIR; print(INSTALL_DIR)')"
$ export LIVE_WEB_CREDENTIAL_PATH="$LIVE_WEB_DATA_DIR/admin.credential"
$ live-web admin setup
```

Setup creates the stable fingerprint record and administrator credential before it prepares `152.0.4-beta.30`. Re-running the command resumes the same installation and never replaces a valid identity or credential. A deployment may set `LIVE_WEB_CAMOUFOX_ADDON_PATH` to an extracted addon directory containing `manifest.json`; launch then uses that addon and disables Camoufox's downloadable default. The profile and private directories use mode `0700`; identity, authority, and credential files use mode `0600`.

Set `LIVE_WEB_SOCKET_PATH` and run `live-web-broker` under the process supervisor. The equivalent administrator command is `live-web admin broker serve`. The broker starts with the browser stopped. `live-web admin browser start` then launches the pinned headed browser through the public socket contract. Process supervision and machine path declarations remain in `nix-hosts`.

Source setup downloads a missing browser to the Camoufox-managed cache directory. Managed deployments may instead provide immutable browser and addon directories, which makes setup and launch independent of those downloads. Profiles and other private runtime data stay outside the repository and package store.

The opt-in browser suite reads `LIVE_WEB_CAMOUFOX_BROWSER_DIR` and exercises lifecycle, observations, input actions, workspace isolation, takeover, interruption handling, and output bounds through the public broker and CLI contract against the real headed browser:

```console
$ LIVE_WEB_CAMOUFOX_SMOKE=1 devenv shell -- uv run python -m unittest tests.test_camoufox_smoke tests.test_camoufox_observations tests.test_camoufox_actions tests.test_camoufox_acceptance tests.test_camoufox_manual_login
```

The manual-login test uses a local self-signed HTTPS fixture. Its browser context ignores certificate errors only for this test. Set `LIVE_WEB_MANUAL_LOGIN_CHECK=1` to pause after the login page opens. Confirm the page has no certificate warning, check that Firefox offers no saved data in the password, address, and card fields, enter dummy values, select "Sign in", and confirm Firefox offers no password-save prompt. Then return to the terminal and press Enter.

Without `LIVE_WEB_CAMOUFOX_SMOKE=1` the suite stays browser-free.

## Start here

- [Architecture boundary](docs/architecture.md)
- [Accepted decisions](docs/decisions.md)
- [Protocol v1 contract](docs/protocol.md)
- [Wheel build and installation](docs/distribution.md)
- [Research reports](docs/research/)
