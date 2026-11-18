# AGENTS.md

## Repository

Build the standalone `betake` broker and CLI, including the agent skill generated from the command registry. Keep Pi configuration, Home Manager wiring, subagent policy, and deployment in nix-hosts.

## Agent experience

The user of betake is an agent, and its experience (AX) is the first target of every change. The agent knows only what commands return, as text or image, and pays for every turn and every line of output.

- A command works on whatever the tab shows. An error that names another command still costs a failed call and a turn.
- A result tells the agent what it needs to choose its next command, in the result it already gets.
- Output carries what the agent will use and nothing else.
- When a command cannot work, one line says what to do next.

Measure a change by the turns and output an agent spends to finish its task.

## Map

| Area | Purpose | Local instructions |
| --- | --- | --- |
| `src/betake/` | Broker, CLI, command registry, browser drivers | |
| `src/betake/firefox_experiment/` | Privileged extension that drives the patched Firefox | [AGENTS.md](src/betake/firefox_experiment/AGENTS.md) |
| `ci/` | Check steps that `devenv test` and the Linux pull request check run | |
| `tests/` | Browser-free suites, live browser suite, support modules | [AGENTS.md](tests/AGENTS.md) |
| `benchmark/` | Benchmarks and their harnesses | [AGENTS.md](benchmark/AGENTS.md) |
| `engine/` | Firefox patch series and build, Playwright bundle rebuild | [AGENTS.md](engine/AGENTS.md) |
| `tailnet/` | Go helper that serves the handoff view on the tailnet | [AGENTS.md](tailnet/AGENTS.md) |
| `fixtures/` | Recorded inputs for tests | |
| `licenses/` | License texts for the code `UPSTREAM.md` records | |
| `docs/decisions/` | Dated product and safety decisions, one file per area; [the index](docs/decisions.md) gives each area in one line | |
| `docs/research/` | Dated evidence reports; [the index](docs/research/README.md) gives each one's finding and status | |

## Authority

- Runtime code and executable contract tests define shipped behavior.
- `docs/decisions/` holds accepted product and safety direction, but only what code and tests cannot: the reason for a choice, a rejected alternative, an accepted risk, an outside constraint, or a direction not yet built. Give each entry its date, and who decided when known. Pin shipped behavior with a test instead, and delete an entry, or the part of it, once code or a test carries it. `tests/test_instruction_claims.py` checks their code spans, links and dates.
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
- Observation, ref, find, bounds, or browser-driver changes require the live gate on each engine they reach before completion: `devenv shell -- uv run python -m tests.live_gate firefox-patched`. Keep public-target checks explicit and opt-in.
- After dependency changes, run `devenv shell -- uv lock` and commit the resulting lockfile only when the task requires it.
- Run `devenv test` after changing project or Devenv metadata.
- Keep scratch files under `.work/<task>/` and remove them when the task ends.
- Complete a change only when focused tests pass and no runtime artifacts are tracked.

## Issues

Use `gh` for issue operations. An open issue's body is its current task contract. Comments hold evidence and receipts; fold accepted requirement changes into the body. Remove the ready-for-agent label while the body and comments disagree. Closed issues are history, not current specifications.
