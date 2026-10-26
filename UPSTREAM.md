# Upstream code provenance

This repository records every copied or adapted upstream code segment here,
with its license, source repository, pinned version, and local changes.

## Bin-Huang/camoufox-cli persistent-identity file handling

- Source repository: https://github.com/Bin-Huang/camoufox-cli
- License: MIT, copied at `licenses/camoufox-cli-MIT.txt` and included in the wheel
- Pinned version: 0.7.3 (`src/camoufox_cli/identity.py`)
- Local changes (adapted into `src/live_web/camoufox_driver.py`):
  - Simplified from the CLI's profile/daemon plumbing into one driver-internal
    identity loader that returns a raw JSON mapping for the launch transport.
  - Frozen per-identity values extended: the identity stores the whole device
    (screen, window, locale, time zone, media devices, fonts, speech voices,
    WebGL and the `audio:seed` seed), so launches never redraw them.
  - The device is a fixed Apple-Silicon Mac rather than a generated host-OS
    fingerprint; only the navigator strings and the camoufox package's own
    font, voice and WebGL draws are used, once, at creation.
  - The local record is named `identity.json` and uses the `version: 3` and
    `created_at` schema fields. It drops upstream's `locale` field, CLI
    override updates, and proxy or GeoIP derivation. The identity is immutable
    once written in the current version, except that an older version is
    replaced once with the previous file kept beside it, and it lives inside
    the broker-owned profile directory.
