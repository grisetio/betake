# AGENTS.md

## Repository

Build the standalone `live-web` broker and CLI. Keep Pi configuration, Home Manager wiring, subagent policy, and deployment in `nix-hosts`.

## Authority

- Runtime code and executable contract tests define shipped behavior.
- `docs/decisions.md` defines accepted product and safety decisions.
- `docs/architecture.md` defines repository boundaries.
- `docs/research/` contains evidence, not requirements.
- Update affected contract prose in the same change as behavior.

## Invariants

- One broker owns one headed persistent browser context.
- The CLI is independent of Pi and browser-engine internals.
- One registry owns command syntax, validation, classification, help, and generated reference output.
- Runtime code enforces ownership, takeover epochs, authorization, lifecycle gates, and ref validity.
- Treat authenticated page data as sensitive. Never track profiles, cookies, tokens, screenshots, downloads, journals, captures, or other runtime data.
- Report detection results by target. Never claim universal stealth or detection bypass.
- Record copied or adapted code in `UPSTREAM.md` with its license, pinned source, and local changes.

## Code

- Express behavior through names, types, assertions, registry data, and executable tests.
- Do not add narrative comments, implementation docstrings, TODOs, or FIXMEs.
- Keep only tool-consumed docstrings, required directives, license or provenance notices, and linked external defects or security constraints that code cannot express.
- Remove disallowed comments and docstrings from files you touch.
- Make small atomic commits. Do not mix browser-runtime work with packaging or integration changes.

## Verification

- Run Python project commands with `devenv shell -- uv run <command>`.
- After dependency changes, run `devenv shell -- uv lock` and commit the resulting lockfile only when the task requires it.
- Run focused browser-free tests for policy and protocol behavior.
- Observation, ref, find, bounds, or Camoufox-adapter changes require the deterministic pinned-Camoufox suite before completion. Keep public-target checks explicit and opt-in.
- Run `devenv test` after changing project or Devenv metadata.
- Keep scratch files under `.work/<task>/` and remove them when the task ends.
- Complete a change only when focused tests pass, contracts agree, and no runtime artifacts are tracked.

## Project references

- For issue operations, read `docs/agents/issue-tracker.md`.
- For domain vocabulary or decision records, read `docs/agents/domain.md`.
