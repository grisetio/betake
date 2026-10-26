# AGENTS.md

## Repository

Build the standalone `live-web` broker and CLI, including the agent skill generated from the command registry. Keep Pi configuration, Home Manager wiring, subagent policy, and deployment in `nix-hosts`.

## Authority

- Runtime code and executable contract tests define shipped behavior.
- `docs/decisions.md` defines accepted product and safety direction. Update it when an accepted decision changes, not when implementation details change.
- Reports under `docs/research/` contain dated evidence and recommendations, not requirements.
- Keep prose for intent, constraints, rationale, and evidence unavailable from code. Do not duplicate command syntax, constants, or shipped behavior in documentation.

## Code

- Express behavior through names, types, assertions, registry data, and executable tests.
- Do not add narrative comments, implementation docstrings, TODOs, or FIXMEs.
- Keep only tool-consumed docstrings, required directives, license or provenance notices, and linked external defects or security constraints that code cannot express.
- Remove disallowed comments and docstrings from files you touch.
- Make small atomic commits. Do not mix browser-runtime work with packaging or integration changes.
- Record copied or adapted code in `UPSTREAM.md` with its license, pinned source, and local changes.
- Treat authenticated page data as sensitive. Never track profiles, cookies, tokens, screenshots, downloads, journals, captures, or other runtime data.

## Verification

- Run Python project commands with `devenv shell -- uv run <command>`.
- After dependency changes, run `devenv shell -- uv lock` and commit the resulting lockfile only when the task requires it.
- Run focused browser-free tests for policy and protocol behavior.
- Observation, ref, find, bounds, or Camoufox-adapter changes require the deterministic pinned-Camoufox suite before completion. Keep public-target checks explicit and opt-in.
- Run `devenv test` after changing project or Devenv metadata.
- Keep scratch files under `.work/<task>/` and remove them when the task ends.
- Complete a change only when focused tests pass and no runtime artifacts are tracked.

## Issues

Use `gh` for issue operations. An open issue's body is its current task contract. Comments hold evidence and receipts; fold accepted requirement changes into the body. Remove `ready-for-agent` while the body and comments disagree. Closed issues are history, not current specifications.
