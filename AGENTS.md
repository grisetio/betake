# AGENTS.md

## Repository

Build the standalone `betake` broker and CLI, including the agent skill generated from the command registry. Keep Pi configuration, Home Manager wiring, subagent policy, and deployment in nix-hosts.

## Map

| Area | Purpose | Local instructions |
| --- | --- | --- |
| `src/betake/` | Broker, CLI, command registry, browser drivers | |
| `src/betake/firefox_experiment/` | Privileged extension that drives the patched Firefox | [AGENTS.md](src/betake/firefox_experiment/AGENTS.md) |
| `tests/` | Browser-free suites, live browser suite, support modules | [AGENTS.md](tests/AGENTS.md) |
| `benchmark/` | Benchmarks and their harnesses | [AGENTS.md](benchmark/AGENTS.md) |
| `engine/` | Firefox patch series and build, Playwright bundle rebuild | [AGENTS.md](engine/AGENTS.md) |
| `tailnet/` | Go helper that serves the handoff view on the tailnet | [AGENTS.md](tailnet/AGENTS.md) |
| `fixtures/` | Recorded inputs for tests | |
| `licenses/` | License texts for the code `UPSTREAM.md` records | |
| `docs/research/` | Dated evidence reports | |

## Authority

- Runtime code and executable contract tests define shipped behavior.
- `docs/decisions.md` defines accepted product and safety direction. Update it when an accepted decision changes, not when implementation details change.
- Reports under `docs/research/` contain dated evidence and recommendations, not requirements.
- Keep prose for intent, constraints, rationale, and evidence unavailable from code. Do not duplicate command syntax, constants, or shipped behavior in documentation.
- Every code span and link in an `AGENTS.md` is a claim that `tests/test_instruction_claims.py` checks. Name a path, command, variable, or identifier only in that form.

## Code

- Express behavior through names, types, assertions, registry data, and executable tests.
- Do not add narrative comments, implementation docstrings, TODOs, or FIXMEs.
- Keep only tool-consumed docstrings, required directives, license or provenance notices, and linked external defects or security constraints that code cannot express.
- Remove disallowed comments and docstrings from files you touch.
- Make small atomic commits. Do not mix browser-runtime work with packaging or integration changes.
- Record copied or adapted code in `UPSTREAM.md` with its license, pinned source, and local changes.
- Treat authenticated page data as sensitive. Never track profiles, cookies, tokens, screenshots, downloads, journals, captures, or other runtime data.

## Verification

Run commands from the repository root.

- Run Python project commands with `devenv shell -- uv run <command>`.
- `devenv shell -- lint`, `devenv shell -- typecheck`, and `devenv shell -- ruff format --check src tests engine` check style and types.
- Run focused browser-free tests for policy and protocol behavior, by module: `devenv shell -- uv run python -m unittest tests.test_registry`.
- `devenv shell -- uv run python -m unittest discover -s tests` runs every browser-free suite.
- Observation, ref, find, bounds, or browser-driver changes require the live gate on each engine they reach before completion: `devenv shell -- uv run --extra camoufox python -m tests.live_gate camoufox firefox-patched`. Keep public-target checks explicit and opt-in.
- After dependency changes, run `devenv shell -- uv lock` and commit the resulting lockfile only when the task requires it.
- Run `devenv test` after changing project or Devenv metadata.
- Keep scratch files under `.work/<task>/` and remove them when the task ends.
- Complete a change only when focused tests pass and no runtime artifacts are tracked.

## Issues

Use `gh` for issue operations. An open issue's body is its current task contract. Comments hold evidence and receipts; fold accepted requirement changes into the body. Remove the ready-for-agent label while the body and comments disagree. Closed issues are history, not current specifications.
