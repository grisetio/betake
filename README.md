# betake

betake is a real Firefox that AI agents drive in the background, headless, from the command line. It keeps the accounts you sign in to, has no DRM, and blocks phishing with uBlock Origin's list in place of Google Safe Browsing.

An agent searches, reads pages, fills forms, and downloads files with it. When a step needs you, such as a password or a code sent to your phone, the agent hands you the tab as a link and takes it back when you are done.

- **License:** Fair Source, under the Functional Source License ([FSL-1.1-ALv2](LICENSE)). Each release becomes Apache-2.0 two years after it is published.
- **Platform:** macOS on Apple Silicon (`aarch64-darwin`), with or without Nix. Linux support is in progress.

## Set up with an agent

Give this prompt to Claude Code, Codex, or another coding agent on the Mac:

```text
Set up betake on this Mac by following https://github.com/grisetio/betake/blob/main/docs/setup.md from start to finish.
Stop only at the steps the guide marks as mine, and finish by showing me what `betake doctor` printed.
```

[docs/setup.md](docs/setup.md) is written for that agent. It covers the install, the agent skill, a separate tab space for each agent session, and the checks that prove the install works.

## Quick start

Without Nix, download the release archive with the GitHub CLI, unpack its programs into `~/.local/bin`, and let betake install the rest:

```sh
dir="$(mktemp -d)"
gh release download --repo grisetio/betake --pattern 'betake-[0-9]*-aarch64-darwin.tar.gz' --dir "$dir"
mkdir -p ~/.local/bin
tar -xzf "$dir"/betake-*.tar.gz -C ~/.local/bin --strip-components 2 '*/bin/*'
rm -rf "$dir"
export PATH="$HOME/.local/bin:$PATH"
betake install
betake skill --install
betake doctor
```

The archive holds one directory with the programs in `bin/`, and the `tar` command unpacks only those. Add `~/.local/bin` to `PATH` in your shell profile as well, so later shells find `betake`. `betake install` downloads the patched Firefox, uBlock Origin, Consent-O-Matic, and the phishing list, then registers the background services.

To remove betake later, run `betake uninstall`, or `betake uninstall --purge` to delete the profile, the browser, and the add-ons as well. It prints the command that removes the programs from `~/.local/bin`.

With Nix and Home Manager, declare betake in your configuration instead, then run `darwin-rebuild switch` or `home-manager switch`:

```nix
# flake.nix
inputs.betake.url = "github:grisetio/betake";

# Home Manager configuration
imports = [ inputs.betake.homeManagerModules.default ];
programs.betake.enable = true;
```

`programs.betake` installs the programs, the patched Firefox, the add-ons, the LaunchAgents, the environment variables, and `SKILL.md` for Claude Code and Codex. The handoff view stays on this Mac by default. Set `programs.betake.handoff = "tailnet"` to open it over Tailscale. Without a binary cache that holds the patched Firefox, Nix compiles it from source, which takes hours. To use the release build instead, set `firefoxPackage = null` and point `firefoxDir` at the Firefox from the release archive.

[docs/setup.md](docs/setup.md) has both paths in full, with the download check, the release Firefox for Nix, handoff over Tailscale, the update, and the uninstall.

## Learn more

- [docs/setup.md](docs/setup.md): install, verify, update, and uninstall.
- [docs/decisions.md](docs/decisions.md): why betake is built as it is, including the choice of Firefox, no DRM, and no Safe Browsing.
- [docs/research/README.md](docs/research/README.md): the dated evidence behind those decisions.
- [AGENTS.md](AGENTS.md): repository boundaries and development rules for contributors and their agents.
- [CONTRIBUTING.md](CONTRIBUTING.md): development shell, checks, and pull request workflow.
- [CHANGELOG.md](CHANGELOG.md): release notes and unreleased changes.
- [SECURITY.md](SECURITY.md): supported versions and private vulnerability reporting.
- [UPSTREAM.md](UPSTREAM.md): attribution for adapted code and the add-ons betake runs.
