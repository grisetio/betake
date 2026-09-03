# live-web

`live-web` will provide local, headed, authenticated browser access through Camoufox. It will expose a compact command-line client while one broker owns the browser process and persistent profile.

This repository currently defines ownership boundaries and carries the completed research. It does not yet choose a package layout, wire format, service manager, or release process.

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

## Start here

- [Architecture boundary](docs/architecture.md)
- [Accepted decisions](docs/decisions.md)
- [Research reports](docs/research/)
