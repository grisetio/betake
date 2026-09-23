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
  - Frozen seed set extended: the generated fingerprint and host OS are frozen
    as upstream, plus explicit canvas (`canvas:aaOffset`, `canvas:aaCapOffset`,
    `canvas:seed`), font (`fonts:spacing_seed`), and audio (`audio:seed`)
    seeds frozen at identity creation.
  - Fingerprint is a host-OS browserforge `Fingerprint`, regenerated from the
    stored mapping at each launch instead of being passed through directly.
  - The local record is named `identity.json` and retains the `version: 1`
    and `created_at` schema fields. It drops upstream's `locale` field, CLI
    override updates, and proxy or GeoIP derivation. The identity is immutable
    after first creation and lives inside the broker-owned profile directory.
