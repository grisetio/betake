# Set up betake on macOS (Apple Silicon)

This guide is written for an AI coding agent that sets up betake on a person's Mac. Run the steps in order. A step marked **For the person** needs them: say what you need, then wait for their reply.

betake has three parts: the `betake` command that agents run, a broker that runs in the background as a LaunchAgent, and a patched Firefox that the broker starts when an agent needs a page. `betake install` sets up the last two.

## 1. Check the machine

```sh
uname -sm
```

Continue only if this prints `Darwin arm64`. Other platforms are not supported yet, so stop and tell the person.

```sh
command -v nix
```

If this prints a path, follow [path B](#3-path-b-install-with-nix). Otherwise follow [path A](#2-path-a-install-without-nix). On a Mac whose configuration is managed by Nix, ask the person which they prefer before you choose.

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

   When `betake install` cannot go on, it prints one line that names the fix. A home directory with a long path needs `--socket-path` with a shorter path. If the line says that betake is already managed by environment, this Mac's configuration already declares the install: leave those variables set and skip this step.

Continue at [section 4](#4-install-the-agent-skill).

## 3. Path B: install with Nix

Path B uses these packages, which the flake in this repository builds for `aarch64-darwin`:

- `betake`: the command, the broker, and the other programs.
- `betake-firefox`: the patched browser, as an app in `Applications`.
- `betake-addons`: uBlock Origin and Consent-O-Matic, unpacked in `addons`, and the phishing list, `filter-lists/curben-phishing.txt`.
- `betake-tailnet`: the helper for handoff over Tailscale, used only in section 7.

1. Install the command and build the rest.

   ```sh
   flake=github:grisetio/betake
   mkdir -p ~/.local/state/betake
   nix profile install "$flake#betake"
   nix build "$flake#betake-firefox" -o ~/.local/state/betake/nix-firefox
   nix build "$flake#betake-addons" -o ~/.local/state/betake/nix-addons
   betake --version
   ```

   Each `-o` leaves a symlink that Nix treats as a garbage-collection root, so `nix-collect-garbage` never deletes the browser or the add-ons while betake uses them. Keep both symlinks for as long as betake is installed.

   Nix compiles Firefox from source unless a binary cache the person uses already holds this build. That takes hours, so tell the person before you start and run the build in the background. To skip it, leave out that `nix build` and the `--firefox-dir` option of the next step: `betake install` then downloads the release build with `gh`, as in path A.

2. Point the install at those builds, so it downloads nothing.

   ```sh
   betake install \
     --firefox-dir ~/.local/state/betake/nix-firefox/Applications \
     --addons-dir ~/.local/state/betake/nix-addons/addons \
     --phishing-list ~/.local/state/betake/nix-addons/filter-lists/curben-phishing.txt
   ```

   The LaunchAgents, `install.json`, and the one-line refusals are the same as in path A.

On a Mac managed by Home Manager, declare this in the person's configuration instead of running `betake install`: the four packages, the LaunchAgents with the settings listed in path A, and the broker's environment. [environment.rs](../crates/betake-installation/src/environment.rs) names every variable the broker reads. `betake install` refuses to run where that environment is already set. **For the person:** this changes their configuration repository, so propose the change and let them apply it.

## 4. Install the agent skill

The skill is the page an agent loads to learn betake's commands. betake generates it, so it always matches the installed version.

```sh
betake skill --install
```

This writes `SKILL.md` into the skill directory of Claude Code and of Codex, whichever it finds under the home directory, and prints each path it wrote. A line that starts with `skipped` names a path that the person's configuration manages, such as a Home Manager symlink. Leave that path alone: its skill updates with their configuration. For an agent that keeps its skills elsewhere, write the file where that agent reads it:

```sh
betake skill --out /path/to/skills/betake/SKILL.md
```

Run this step again after each update.

## 5. Give each agent session its own tabs

The broker keeps one set of tabs per value of `BETAKE_SESSION`. Agents that run with the same value, or with none, share tabs and get in each other's way. Give each agent session a value that is unique to it and stays the same until it ends. A value is at most 256 bytes of printable characters.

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

The hook writes nothing when Claude Code passes no session id or no `CLAUDE_ENV_FILE`. It needs `jq`, which ships with macOS 15 and later. On macOS 14, install `jq` first, or the hook sets nothing. Subagents that a session starts inherit its value and share its tabs.

**Codex and other harnesses.** Set the variable in the environment the harness starts in, so the commands it runs inherit it:

```sh
BETAKE_SESSION="codex-$(uuidgen)" codex
```

A harness that exposes its own session id should use that id instead, so a resumed session finds its tabs again.

## 6. Verify the install

Start a new shell or agent session first, so `PATH` and `BETAKE_SESSION` are in effect. Run each command and read its whole output.

```sh
betake doctor
```

`betake doctor` checks the install from end to end and prints one line per check, each starting with `ok`, `warn`, or `fail`. It exits 0 when no check fails. A line that is not `ok` ends with the fix: do what it says and run `betake doctor` again before you continue.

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

1. Run the install again with `--tailnet`, added to the options you used in section 2 or 3.

   ```sh
   betake install --tailnet
   ```

   This rewrites the broker's LaunchAgent without `BETAKE_SERVE_VIEW_ON_LOOPBACK` and restarts the broker, which then waits for the person to sign in. It needs `betake-tailnet` beside `betake`. The release archive ships it in `bin/`, so path A already has it. On path B, add it to the profile first:

   ```sh
   nix profile install github:grisetio/betake#betake-tailnet
   ```

2. **For the person:** run this once in a terminal they open themselves on this Mac, never inside an agent session. It asks them to sign in to Tailscale, and it refuses to run where `BETAKE_SESSION` is set or where no person is typing.

   ```sh
   betake setup
   ```

   It takes the data directory and the helper from `install.json`, so it needs no environment variable.

3. Verify the view.

   ```sh
   betake view status
   ```

   It reports the `tailnet` mode, the node's state, and when its key expires. Until the person has signed in, it reports the node as `not_set_up`.

To go back to the loopback view, run `betake install` again with the options you used in section 2 or 3, without `--tailnet`.

## 8. Update

1. Replace the programs.
   - Path A: repeat step 2 of path A.
   - Path B: run `nix profile upgrade betake`, and upgrade `betake-tailnet` as well if section 7 added it. Then repeat the two `nix build` commands of path B. They move the garbage-collection roots to the new builds.
2. Run `betake install` again with the same options as the first time, so the browser, the add-ons, and the LaunchAgents match the new programs. The profile stays.
   - Path A: a plain `betake install` keeps the Firefox it already unpacked. Name the release to replace it:

     ```sh
     betake install --release "$(gh release view --repo grisetio/betake --json tagName --jq .tagName)"
     ```

   - Path B: the same command as in path B picks up the new builds.
3. Run `betake skill --install` and `betake doctor`.

When a command prints a `security_update_pending` warning, a newer Firefox security release is waiting. Browsing keeps working. Update as above.

## 9. Uninstall

```sh
betake install --uninstall
```

This stops and removes the background services and `install.json`. It keeps the profile, with its sign-ins, so a later install picks them up again. Add `--purge` to delete the profile, the downloaded browser, and the add-ons as well.

Then remove the programs.

- Path A: delete the `betake` programs from `~/.local/bin`.
- Path B: remove the profile entries and the garbage-collection roots, so Nix can delete the builds.

  ```sh
  nix profile remove betake
  rm -f ~/.local/state/betake/nix-firefox ~/.local/state/betake/nix-addons
  rmdir ~/.local/state/betake
  ```

  If section 7 added `betake-tailnet`, run `nix profile remove betake-tailnet` too.
