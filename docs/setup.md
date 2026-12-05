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

1. Download the latest release with the GitHub CLI. A file that `gh` or `curl` downloads carries no quarantine flag, so macOS runs it without a prompt.

   ```sh
   mkdir -p ~/.local/bin
   gh release download --repo grisetio/betake --pattern '*aarch64-darwin*' --dir ~/.local/bin --clobber
   ls ~/.local/bin
   ```

   If `ls` shows an archive instead of the binaries, unpack it in place with `tar -xf` and delete the archive. Then make the binaries executable:

   ```sh
   chmod +x ~/.local/bin/betake*
   ```

   If the person downloaded the release in a web browser instead, macOS flagged the files. Clear the flag:

   ```sh
   xattr -dr com.apple.quarantine ~/.local/bin/betake*
   ```

2. Put the directory on `PATH` for this shell and for later ones.

   ```sh
   export PATH="$HOME/.local/bin:$PATH"
   grep -q '.local/bin' ~/.zprofile 2>/dev/null || echo 'export PATH="$HOME/.local/bin:$PATH"' >> ~/.zprofile
   betake --version
   ```

3. Install the browser and the background services.

   ```sh
   betake install
   ```

   This downloads the patched Firefox, uBlock Origin, Consent-O-Matic, and the `curben-phishing` list that stands in for Google Safe Browsing. It then registers the LaunchAgents:

   - The broker runs with `ProcessType=Interactive`, so macOS gives it the resources of an app instead of those of a background job, and with `ExitTimeOut=45`, so launchd gives the broker 45 seconds to close the browser cleanly before it kills it.
   - The broker gets `BETAKE_SERVE_VIEW_ON_LOOPBACK=1`, so a handed-over tab opens in a browser on this Mac with no further setup.
   - A timer runs the security watch, which compares the installed Firefox with Mozilla's newest release.

Continue at [step 4](#4-install-the-agent-skill).

## 3. Path B: install with Nix

The flake in this repository builds four packages for `aarch64-darwin`: `betake` (the command and the broker), `betake-firefox` (the patched browser), `betake-addons` (uBlock Origin, Consent-O-Matic, and the phishing list), and `betake-tailnet` (the helper for handoff over Tailscale, used only in step 7).

1. Install the command and build the rest.

   ```sh
   flake=github:grisetio/betake
   nix profile install "$flake#betake"
   firefox="$(nix build --no-link --print-out-paths "$flake#betake-firefox")"
   addons="$(nix build --no-link --print-out-paths "$flake#betake-addons")"
   ls "$addons"
   betake --version
   ```

2. Point the install at those store paths, so it downloads nothing. The phishing list is the file in the add-ons output whose name contains `phishing`; `ls` showed it in the last step.

   ```sh
   betake install --firefox-dir "$firefox" --addons-dir "$addons" --phishing-list "$addons/PHISHING_LIST_FILE"
   ```

   The LaunchAgents are the same as in path A.

On a Mac managed by Home Manager, declare this in the person's configuration instead of running `betake install`: the four packages, the LaunchAgents with the settings listed in path A, and the broker's environment. [environment.rs](../crates/betake-installation/src/environment.rs) names every variable the broker reads. **For the person:** this changes their configuration repository, so propose the change and let them apply it.

## 4. Install the agent skill

The skill is the page an agent loads to learn betake's commands. betake generates it, so it always matches the installed version.

```sh
betake skill --install
```

This writes `SKILL.md` into the skill directory of each agent it finds under the home directory, such as Claude Code and Codex. For an agent that keeps its skills elsewhere, write the file where that agent reads it:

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
            "command": "printf 'export BETAKE_SESSION=claude-%s\\n' \"$(jq -r .session_id)\" >> \"$CLAUDE_ENV_FILE\""
          }
        ]
      }
    ]
  }
}
```

`jq` ships with macOS 15 and later. Subagents that a session starts inherit its value and share its tabs.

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

`betake doctor` checks the install from end to end. If it reports a problem, do what it says and run it again before you continue.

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

The loopback view opens only in a browser on this Mac, and any program running on this Mac can reach it. To open a handed-over tab from a phone or another computer, betake can serve the view on the person's Tailscale network instead.

**For the person:** run this once in an interactive terminal on this Mac, never inside an agent session, because it asks them to sign in to Tailscale:

```sh
betake setup
```

Afterwards, `betake view status` shows the tailnet node's state and when its key expires.

## 8. Update

1. Replace the binaries: repeat step 1 of path A, or run `nix profile upgrade betake` and rebuild the two store paths in path B.
2. Run `betake install` again with the same options as the first time, so the browser, the add-ons, and the LaunchAgents match the new binaries. The profile stays.
3. Run `betake skill --install` and `betake doctor`.

When a command prints a `security_update_pending` warning, a newer Firefox security release is waiting. Browsing keeps working. Update as above.

## 9. Uninstall

```sh
betake install --uninstall
```

This stops and removes the background services. It keeps the profile, with its sign-ins, so a later install picks them up again. To remove the command as well, delete the binaries from `~/.local/bin`, or run `nix profile remove betake`.
