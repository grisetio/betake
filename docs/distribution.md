# Build and inspect the wheel

Run this block from a clean checkout at the commit being packaged. It builds the wheel with the pinned build backend, exports the locked Camoufox dependency set with hashes, and installs both into a new isolated environment. The explicit branch refuses to run any build, export, environment, installation, or verification command when `.work/distribution` already exists. The `&&` chain also stops the procedure when any command fails.

```bash
release_root="$PWD/.work/distribution"
if test -e "$release_root"; then
  printf 'refusing to replace existing release directory: %s\n' "$release_root" >&2
  false
else
  mkdir -p "$release_root/dist" &&
    devenv shell -- uv lock --check &&
    devenv shell -- uv build --wheel --out-dir "$release_root/dist" &&
    devenv shell -- uv export --frozen --extra camoufox --no-dev --no-emit-project --format requirements-txt --output-file "$release_root/requirements.txt" &&
    devenv shell -- uv venv --python 3.12 "$release_root/venv" &&
    devenv shell -- uv pip install --python "$release_root/venv/bin/python" --require-hashes -r "$release_root/requirements.txt" &&
    set -- "$release_root"/dist/*.whl &&
    if test "$#" -eq 1 && test -f "$1"; then
      wheel="$1"
      devenv shell -- uv pip install --python "$release_root/venv/bin/python" --no-deps "$wheel" &&
        test -x "$release_root/venv/bin/live-web" &&
        test -x "$release_root/venv/bin/live-web-broker" &&
        "$release_root/venv/bin/live-web" --help >/dev/null &&
        LIVE_WEB_WHEEL="$wheel" "$release_root/venv/bin/python" -m unittest tests.test_wheel tests.test_protocol_fixtures -v &&
        "$release_root/venv/bin/python" -m live_web.generate_reference --check "$PWD/docs/generated/command-reference.md" &&
        "$release_root/venv/bin/python" -c 'from live_web.camoufox_driver import verify_pinned_distributions; verify_pinned_distributions()'
    else
      printf 'expected exactly one built wheel in %s\n' "$release_root/dist" >&2
      false
    fi
fi
```

The lock file fixes the complete Python dependency graph. The wheel metadata also pins `camoufox==0.5.6` and `playwright==1.62.0`. The installed broker checks those versions and Camoufox browser build `152.0.4-beta.30` before launch. The final commands verify both installed entry points, protocol fixtures, generated command reference, dependency pins, upstream license, and every wheel member.

`tests.test_wheel` rejects any member other than package source, wheel metadata, entry points, and the recorded upstream license. Profiles, credentials, browser caches, journals, sockets, browser downloads, screenshots, and captured page data therefore fail the artifact check instead of shipping.

The commands leave all build and installation files under `.work/distribution` for inspection. Managed deployment remains in `nix-hosts`.
