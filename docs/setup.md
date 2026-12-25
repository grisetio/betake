# Set up betake on macOS (Apple Silicon)

This guide is written for an AI coding agent that sets up betake on a person's Mac. Run the steps in order. A step marked **For the person** needs them: say what you need, then wait for their reply.

betake has three parts: the `betake` command that agents run, a broker that runs in the background as a LaunchAgent, and a patched Firefox that the broker starts when an agent needs a page. `betake install` or the Home Manager module sets up the last two.

## 1. Check the machine

```sh
uname -sm
```

Continue only if this prints `Darwin arm64`. Other platforms are not supported yet, so stop and tell the person.

```sh
sw_vers -productVersion
```

Continue only if the major version is 14 or higher. The programs need macOS 14 Sonoma or newer, so on an older macOS stop and tell the person to update it first.

```sh
command -v home-manager darwin-rebuild
```

If this prints a path, the person manages this Mac with Home Manager, alone or inside nix-darwin: ask them whether to declare betake in that configuration, which is [path B](#3-path-b-install-with-home-manager), or to install it on its own, which is [path A](#2-path-a-install-without-nix). Otherwise follow path A. Path A needs no Nix, so it also suits a Mac that has Nix but no Home Manager.

## 2. Path A: install without Nix

1. Check the GitHub CLI. It downloads the release here, and `betake install` uses it to download the patched Firefox.

   ```sh
   gh auth status
   ```

   **For the person:** if `gh` is missing or not signed in, ask them to install it and run `gh auth login`.

2. Download the release archive, check it, and unpack its binaries. The archive is named `betake-VERSION-aarch64-darwin.tar.gz` and holds one directory with the programs in `bin/`. The `tar` command puts only those programs into `~/.local/bin`. Keep them together in one directory, because `betake install` looks for the broker beside `betake`.

   ```sh
   dir="$(mktemp -d)"
   gh release download --repo grisetio/betake --pattern 'betake-[0-9]*-aarch64-darwin.tar.gz' --pattern SHA256SUMS --dir "$dir"
   (cd "$dir" && shasum -a 256 --ignore-missing -c SHA256SUMS)
   mkdir -p ~/.local/bin
   tar -xzf "$dir"/betake-*.tar.gz -C ~/.local/bin --strip-components 2 '*/bin/*'
   rm -rf "$dir"
   ```

   Stop if `shasum` does not print `OK` for the archive. A file that `gh` downloads carries no quarantine flag, so macOS runs the programs without a prompt. If the person downloaded and unpacked the archive in Finder instead, copy the contents of its `bin` directory into `~/.local/bin` and clear the flag:

   ```sh
   xattr -dr com.apple.quarantine ~/.local/bin/betake*
   ```

3. Put the directory on `PATH` for this shell and for later ones.

   ```sh
   export PATH="$HOME/.local/bin:$PATH"
   grep -q '.local/bin' ~/.zprofile 2>/dev/null || echo 'export PATH="$HOME/.local/bin:$PATH"' >> ~/.zprofile
   betake --version
   ```

   The last command prints `betake` and the version.

4. Install the browser and the background services.

   ```sh
   betake install
   ```

   This downloads the patched Firefox from the newest release, and uBlock Origin, Consent-O-Matic, and the `curben-phishing` list that stands in for Google Safe Browsing, each at the version this betake pins. It records the install in `install.json`, where `betake` finds the broker, so no shell needs an environment variable. It then registers the LaunchAgents:

   - The broker runs with `ProcessType=Interactive`, so macOS gives it the resources of an app instead of those of a background job, and with `ExitTimeOut=45`, so launchd gives the broker 45 seconds to close the browser cleanly before it kills it.
   - The broker gets `BETAKE_SERVE_VIEW_ON_LOOPBACK=1`, so a handed-over tab opens in a browser on this Mac with no further setup.
   - A timer runs the security watch, which compares the installed Firefox with Mozilla's newest release.

   When `betake install` cannot go on, it prints one line that names the fix. A home directory with a long path needs `--socket-path` with a shorter path. If the line says that betake is already managed by environment, or by the person's Nix or Home Manager configuration, that configuration already declares the install: leave it as it is and skip this step.

Continue at [section 4](#4-install-the-agent-skill).

## 3. Path B: install with Home Manager

The flake in this repository exports the Home Manager module `homeManagerModules.default`. Its `programs.betake` options declare the whole install: the programs, the patched Firefox, uBlock Origin, Consent-O-Matic and the phishing list, the LaunchAgents with the settings listed in path A, the broker's environment, and `SKILL.md` for Claude Code and Codex. It also writes `~/Library/Application Support/betake/install.json`, so `betake` finds the broker even when Home Manager does not manage the person's shell. This path never runs `betake install`, which refuses to run once the module manages the install.

1. **For the person:** this changes their configuration repository, so find the flake that holds their Home Manager configuration, propose the edit, and let them review it. Add the input, and pass `inputs` to the Home Manager modules if the flake does not already, for example through `extraSpecialArgs`:

   ```nix
   # flake.nix
   inputs.betake.url = "github:grisetio/betake";
   ```

   Then enable the module in their Home Manager configuration:

   ```nix
   { inputs, ... }:
   {
     imports = [ inputs.betake.homeManagerModules.default ];
     programs.betake.enable = true;
   }
   ```

   The defaults serve a handed-over tab on this Mac (`handoff = "loopback"`) and install the skill for both agents (`skills = [ "claude" "codex" ]`). Set `handoff = "tailnet"` only through [section 7](#7-optional-handoff-from-another-device).

2. Choose where the browser comes from. By default, `firefoxPackage` builds the patched Firefox with Nix, which compiles it from source unless a binary cache the person uses already holds this build. That takes hours, so tell the person before they switch. To skip it, download the release build of the browser and unpack it outside the Nix store. This needs the GitHub CLI, signed in as in step 1 of path A:

   ```sh
   dest="$HOME/.local/state/betake/firefox"
   dir="$(mktemp -d)"
   gh release download --repo grisetio/betake --pattern '*firefox*aarch64-darwin*.tar.*' --pattern SHA256SUMS --dir "$dir"
   (cd "$dir" && shasum -a 256 --ignore-missing -c SHA256SUMS)
   mkdir -p "$dir/unpacked" "$(dirname "$dest")"
   tar -xf "$dir"/*firefox*aarch64-darwin*.tar.* -C "$dir/unpacked"
   app="$(find "$dir/unpacked" -maxdepth 3 -name '*.app' -type d -print -quit)"
   test -n "$app" && rm -rf "$dest" && mv "$(dirname "$app")" "$dest"
   rm -rf "$dir"
   ls "$dest"
   ```

   Stop if `shasum` does not print `OK` for the archive or if no `.app` bundle is found. The last command prints the browser bundle (for example `Nightly.app`). Then point the module at that directory instead of the Nix build:

   ```nix
   { config, inputs, ... }:
   {
     imports = [ inputs.betake.homeManagerModules.default ];
     programs.betake = {
       enable = true;
       firefoxPackage = null;
       firefoxDir = "${config.home.homeDirectory}/.local/state/betake/firefox";
     };
   }
   ```

3. **For the person:** apply the configuration with the command they use for it, such as `darwin-rebuild switch --flake .` or `home-manager switch --flake .`.

4. Open a new shell, so the programs that the module installs are on `PATH`, and check the command. The shell needs Home Manager's `hm-session-vars.sh` only for variables set through `extraEnvironment`.

   ```sh
   betake --version
   ```

   The command prints `betake` and the version.

## 4. Install the agent skill

The skill is the page an agent loads to learn betake's commands. betake generates it, so it always matches the installed version.

```sh
betake skill --install
```

This writes `SKILL.md` into the skill directory of Claude Code and of Codex, whichever it finds under the home directory (defaulting to `~/.claude/skills/betake/SKILL.md` when neither `~/.claude` nor `~/.codex` exists), and prints each path it wrote. A line that starts with `skipped` names a path that the person's configuration manages, such as a Home Manager symlink. Leave that path alone: its skill updates with their configuration. For an agent that keeps its skills elsewhere, write the file where that agent reads it:

```sh
betake skill --out /path/to/skills/betake/SKILL.md
```

Run this step again after each update.

On path B, `programs.betake.skills` already installs the skill, so this command prints only `skipped` lines. Skip this section unless an agent keeps its skills elsewhere, and then use `--out`.

## 5. Give each agent session its own tabs

The broker keeps one set of tabs per value of `BETAKE_SESSION`. Agents that run with the same value, or with none, share tabs and get in each other's way. Give each agent session a value that is unique to it and stays the same until it ends. A value is at most 256 bytes of printable characters. Where `BETAKE_SESSION` is unset or empty, betake takes the value of `T3CODE_THREAD_ID`, then of `T3_THREAD_ID`, so each T3 Code thread has its own tabs without further setup.

**Claude Code.** Add a `SessionStart` hook to `~/.claude/settings.json`. Claude Code passes the session's id on standard input and loads every line the hook appends to `CLAUDE_ENV_FILE` into the commands of that session. Merge this into the existing file and keep what is already there:

```json
{
  "hooks": {
    "SessionStart": [
      {
        "hooks": [
          {
            "type": "command",
            "command": "id=$(jq -r '.session_id // empty'); if [ -n \"$id\" ] && [ -n \"$CLAUDE_ENV_FILE\" ]; then printf 'export BETAKE_SESSION=claude-%s\\n' \"$id\" >> \"$CLAUDE_ENV_FILE\"; fi"
          }
        ]
      }
    ]
  }
}
```

The hook writes nothing when Claude Code passes no session id or no `CLAUDE_ENV_FILE`. It needs `jq`, which ships with macOS 15 and later. On macOS 14, install `jq` first, or the hook sets nothing. Subagents that a session starts inherit its value and share its tabs. If you also use [latch](https://github.com/grisetio/latch) for blind secret capture outside T3 Code, export `LATCH_SESSION_ID` with the same value so each session keeps its own captures instead of sharing `cli-session`.

**Codex and other harnesses.** Set the variable in the environment the harness starts in, so the commands it runs inherit it:

```sh
BETAKE_SESSION="codex-$(uuidgen)" codex
```

Set `LATCH_SESSION_ID` to the same value if you also isolate `latch` captures per session outside T3 Code. A harness that exposes its own session id should use that id instead, so a resumed session finds its tabs again.

## 6. Verify the install

Start a new shell or agent session first, so `PATH` and `BETAKE_SESSION` are in effect. Run each command and read its whole output.

```sh
betake doctor
```

`betake doctor` checks the install from end to end and prints one line per check, each starting with `ok`, `warn`, or `fail`. It exits 0 when no check fails. A `warn` or `fail` line ends with the fix: do what it says and run `betake doctor` again before you continue. A `skip` line means that this host is only a client of a broker installed elsewhere, so a full install never prints one.

```sh
betake machine identity
betake security status
betake view status
betake search "example" --limit 1 --private
```

- `betake machine identity` shows the device the browser presents to sites, measured from this Mac.
- `betake security status` shows the installed Firefox version and whether a newer security release is waiting.
- `betake view status` shows whether a handed-over tab can open. It should report the `local` mode and no reason why the view is unavailable.
- `betake search` starts the browser and returns one result. The first run takes longer, because Firefox creates its profile.

Then check a handoff from start to finish:

```sh
betake tab new https://example.com/
betake handoff "Setup check: confirm you see the Example Domain page"
```

`betake handoff` prints a link on `127.0.0.1`. Open it in the person's browser with `open LINK`. **For the person:** confirm that the page appears and that a click on it works. After they confirm:

```sh
betake takeback
betake tab close TAB_ID
```

`TAB_ID` is the id that `betake tab new` printed.

The profile starts with no accounts. The person signs in to a site the first time an agent needs it there: the agent hands the tab over, they sign in, and the profile keeps the session. Nothing needs to be signed in during setup.

## 7. Optional: handoff from another device

The loopback view opens only in a browser on this Mac, and any program running on this Mac can reach it. To open a handed-over tab from a phone or another computer, betake can serve the view on the person's Tailscale network instead. The switch takes three steps.

1. Serve the view on the tailnet.
   - Path A: run the install again with `--tailnet`. It needs `betake-tailnet`, which the release archive puts beside `betake`.

     ```sh
     betake install --tailnet
     ```

   - Path B: **For the person:** set `programs.betake.handoff = "tailnet";` in their configuration and switch again.

   Either way, the broker restarts without `BETAKE_SERVE_VIEW_ON_LOOPBACK` and waits for the person to sign in.

2. **For the person:** run this once in a terminal they open themselves on this Mac, never inside an agent session. It asks them to sign in to Tailscale, and it refuses to run where `BETAKE_SESSION`, `T3CODE_THREAD_ID` or `T3_THREAD_ID` is set or where no person is typing.

   ```sh
   betake setup
   ```

   It finds the data directory and the helper in `install.json`, which `betake install` writes on path A and the module writes on path B.

3. Verify the view.

   ```sh
   betake view status
   ```

   It reports the `tailnet` mode, the node's state, and when its key expires. Until the person has signed in, it reports the node as `not_set_up`.

To go back to the loopback view, run `betake install` without `--tailnet` on path A, or set `handoff = "loopback"` and switch on path B.

## 8. Update

Path A:

1. Repeat step 2 of path A to replace the programs.
2. Run `betake install` again with the same options as the first time, so the browser, the add-ons, and the LaunchAgents match the new programs. The profile stays. A plain `betake install` keeps the Firefox it already unpacked, so name the release to replace it:

   ```sh
   betake install --release "$(gh release view --repo grisetio/betake --json tagName --jq .tagName)"
   ```

3. Run `betake skill --install` and `betake doctor`.

Path B:

1. **For the person:** update the input in their configuration repository and switch again:

   ```sh
   nix flake update betake
   ```

   If they set `firefoxPackage = null`, repeat step 2 of path B first, so the browser matches the new programs.
2. Run `betake doctor`.

When a command prints a `security_update_pending` warning, a newer Firefox security release is waiting. Browsing keeps working. Update as above.

## 9. Uninstall

Path A:

```sh
betake uninstall
```

This stops and removes the background services, `install.json`, and the `SKILL.md` files that `betake skill --install` wrote. It keeps the profile, with its sign-ins, so a later install picks them up again. Run `betake uninstall --purge` instead to delete the profile, the downloaded browser, and the add-ons as well. Its last line is an `rm -f` command that removes the programs from `~/.local/bin`: run it to finish.

Path B: **For the person:** set `programs.betake.enable = false;`, or remove the import and the input, and switch again. That removes the programs, the LaunchAgents, the environment, `install.json`, and the skill. `betake uninstall` refuses to run here, because the configuration owns the install. The profile stays in `~/.local/share/betake`. To remove the sign-ins too, delete it, and the release browser if step 2 of path B unpacked one. Firefox leaves some directories read-only, so make them writable first:

```sh
chmod -R u+rwx ~/.local/share/betake
/bin/chmod -RN ~/.local/share/betake
rm -rf ~/.local/share/betake ~/.local/state/betake ~/Library/Caches/betake
```
