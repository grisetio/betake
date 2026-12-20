# Contributing to betake

Read [AGENTS.md](AGENTS.md) for repository boundaries, architecture constraints, and the agent experience standard. For security vulnerabilities, follow [SECURITY.md](SECURITY.md). Contributions are licensed under [LICENSE](LICENSE) (`FSL-1.1-ALv2`).

## Development Shell

Install [Nix](https://nixos.org/) and [devenv](https://devenv.sh/), then enter the pinned development shell from the repository root:

```sh
devenv shell
```

You can also run a single command inside it with `devenv shell -- <command>`.

## Common Tasks

`Justfile` wraps the repository's formatting, linting, and test entrypoints (run inside `devenv shell`):

- `just fmt`: format Rust and Go sources.
- `just lint`: run comment, script, Rust lint, and Go lint checks (`comments`, `scripts`, `rust-lint`, `go-lint`).
- `just comments`: verify the repository comment policy.
- `just scripts`: lint shell scripts and GitHub Actions workflows.
- `just test`: run Rust unit tests, boundary suites, and Go race tests.
- `just test --verbose`: run the test suite with verbose output.
- `just advisories`: run `cargo deny` security advisory checks.
- `just check`: run `ci/done`.

Native CI and verification scripts live under `ci/`:

- `devenv shell -- ci/done`: run the local completion check before opening or updating a pull request.
- `devenv shell -- ci/tier1 <step>`: run a single tier1 step directly (`comments`, `scripts`, `boundary`, `broker-boundary`, `go-fmt`, `go-lint`, `go`, `rust-lint`, `rust-test`, `test`, `package`, `advisories`).
- `devenv shell -- ci/live`: run the live browser gate on each engine your change reaches (required for observation, ref, find, bounds, or browser-driver changes).
- `devenv test`: run the full devenv test suite after changing project or devenv metadata.

## Pull Requests

1. Start a branch from the remote `main` branch and keep browser-runtime work separate from packaging or integration changes.
2. Add or update unit tests in the affected crate and boundary cases under `boundary/` for user-facing CLI or broker behavior.
3. Run `devenv shell -- ci/done` until it passes, and run `devenv shell -- ci/live` when your change touches browser-driver or observation paths.
4. Open a pull request against `main`. Merging requires the `tier1` check to pass.
