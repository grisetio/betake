# AGENTS.md

## Scope

Build the standalone `live-web` broker and command-line client. Keep Pi configuration, Home Manager wiring, subagent policy, and machine deployment in `nix-hosts`.

## Sources of truth

- `docs/decisions.md` records accepted product and safety decisions.
- `docs/architecture.md` defines the repository boundary.
- `docs/research/` contains supporting evidence, not requirements.
- Once implementation exists, code and executable contract tests outrank descriptive prose. Update affected prose in the same change.

## Working rules

- Preserve open choices. Add a concrete package, protocol, or process layout only when the current task needs it.
- Keep browser control behind one broker-owned persistent context.
- Keep the CLI independent of Pi. Pi must use the same public client contract as any other caller.
- Keep command syntax, validation, action classification, CLI help, and generated command reference tied to one registry.
- Keep ownership, takeover epochs, mutation authorization, and mechanical gates in runtime code. Documentation explains these rules but does not enforce them.
- Treat authenticated page data as sensitive. Never place profiles, cookies, tokens, screenshots, downloads, or journals in Git.
- Report observed detection results by target. Never claim universal stealth or bot-detection bypass.
- Record copied or adapted upstream code with its license and an `UPSTREAM.md` containing the repository, pinned version or commit, and local changes.

## Workflow

- Run Python project commands with `devenv shell -- uv run <command>`; plain `python` does not use the synced project environment.
- Regenerate `uv.lock` with `devenv shell -- uv lock` after dependency changes. Run `devenv test` after changing project or Devenv metadata.
- Keep task scratch files under `.work/<task>/` and remove them when the task ends.
- Make small atomic commits. Do not combine browser-runtime work with unrelated integration or packaging changes.
- Test state and protocol logic without launching a browser where possible.
- Keep live-browser and target-site checks explicit and opt-in.

A change is complete when its focused tests pass, affected contracts and documentation agree, and no runtime data or generated browser artifacts are tracked.

## Agent skills

### Issue tracker

Issues live in GitHub Issues for `iluvshiwoon/live-web`. See `docs/agents/issue-tracker.md`.

### Triage labels

This repo uses the default triage label vocabulary. See `docs/agents/triage-labels.md`.

### Domain docs

This is a single-context repo. See `docs/agents/domain.md`.
