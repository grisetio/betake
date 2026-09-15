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

## Start here

- [Architecture boundary](docs/architecture.md)
- [Accepted decisions](docs/decisions.md)
- [Protocol v1 contract](docs/protocol.md)
- [Research reports](docs/research/)
