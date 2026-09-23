# Build and inspect the wheel

Run these commands from a clean checkout at the commit being packaged. They build the wheel with the pinned build backend, export the locked Camoufox dependency set with hashes, and install both into a new isolated environment. The commands stop rather than replace an existing `.work/distribution` directory.

```console
$ release_root="$PWD/.work/distribution"
$ test ! -e "$release_root"
$ mkdir -p "$release_root/dist"
$ devenv shell -- uv lock --check
$ devenv shell -- uv build --wheel --out-dir "$release_root/dist"
$ devenv shell -- uv export --frozen --extra camoufox --no-dev --no-emit-project --format requirements-txt --output-file "$release_root/requirements.txt"
$ devenv shell -- uv venv --python 3.12 "$release_root/venv"
$ devenv shell -- uv pip install --python "$release_root/venv/bin/python" --require-hashes -r "$release_root/requirements.txt"
$ devenv shell -- uv pip install --python "$release_root/venv/bin/python" --no-deps "$release_root/dist/live_web-0.1.0-py3-none-any.whl"
```

The lock file fixes the complete Python dependency graph. The wheel metadata also pins `camoufox==0.5.6` and `playwright==1.62.0`. The installed broker checks those versions and Camoufox browser build `152.0.4-beta.30` before launch.

Verify the installed commands, protocol fixtures, generated command reference, dependency pins, upstream license, and every wheel member:

```console
$ wheel="$release_root/dist/live_web-0.1.0-py3-none-any.whl"
$ test -x "$release_root/venv/bin/live-web"
$ test -x "$release_root/venv/bin/live-web-broker"
$ "$release_root/venv/bin/live-web" --help >/dev/null
$ LIVE_WEB_WHEEL="$wheel" "$release_root/venv/bin/python" -m unittest tests.test_wheel tests.test_protocol_fixtures -v
$ "$release_root/venv/bin/python" -m live_web.generate_reference --check "$PWD/docs/generated/command-reference.md"
$ "$release_root/venv/bin/python" -c 'from live_web.camoufox_driver import verify_pinned_distributions; verify_pinned_distributions()'
```

`tests.test_wheel` rejects any member other than package source, wheel metadata, entry points, and the recorded upstream license. Profiles, credentials, browser caches, journals, sockets, browser downloads, screenshots, and captured page data therefore fail the artifact check instead of shipping.

The commands leave all build and installation files under `.work/distribution` for inspection. Managed deployment remains in `nix-hosts`.
