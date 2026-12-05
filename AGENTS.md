# AGENTS.md

## Repository

Build the standalone `betake` broker and CLI, including the agent skill generated from the command registry. Keep here what every installation reuses: the packaging, the Firefox build recipes, and the setup guide for a machine outside nix-hosts. Keep one host's wiring and agent policy in nix-hosts: Pi configuration, Home Manager wiring, subagent policy, and that host's deployment.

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
| `src/betake/` | Browser assets that the Rust crates embed: the handoff viewer, Readability, and the Firefox experiment | |
| `src/betake/firefox_experiment/` | Privileged extension that drives the patched Firefox | [AGENTS.md](src/betake/firefox_experiment/AGENTS.md) |
| `boundary/` | Boundary cases that judge any betake binary from outside, their runner and fake broker, and the scripted fake adapter that stands in for an engine | [AGENTS.md](boundary/AGENTS.md) |
| `ci/` | Check steps that `devenv test` and the Linux pull request check run, `ci/done`, which runs `betake-done` to tell an agent whether its change is done, and `ci/live`, which runs the live gate | |
| `engine/` | Firefox patch series and build, Playwright bundle rebuild | [AGENTS.md](engine/AGENTS.md) |
| `crates/` | Rust workspace of the CLI, the broker, the browser adapters, the live browser suite in `crates/betake-live`, the build-only engine tooling, and the components they share | |
| `flake.nix`, `nix/` | Nix packages of the Rust workspace, the Go helper, the patched Firefox and its add-ons, built with the nixpkgs that `devenv.lock` pins; `nix/firefox.nix` builds the release `engine/firefox/REVISION` pins, and `nix/addons.nix` the add-ons and filter lists `nix/assets.json` pins; `nix/tailnet.nix` builds the helper with the tags in `nix/tailnet-tags.nix`, which `devenv.nix` also sets; `nix/package.nix` lists the files a build reads, the crates and the data they embed, and `nix/check-linkage` fails the build of a binary that links a library outside `nix/dynamic-libraries.nix` or, on Linux, names a program interpreter other than its loader; `nix/home-manager.nix` is the Home Manager module the flake exports, which runs the broker and security watch as macOS launchd agents | |
| `tailnet/` | Go helper that serves the handoff view on the tailnet | [AGENTS.md](tailnet/AGENTS.md) |
| `schema/` | Adapter protocol schema, the driver seam as data that the Rust codecs are tested against | |
| `fixtures/` | Recorded inputs for tests, and the pages, add-ons and probes the live suite loads | |
| `licenses/` | License texts for the code `UPSTREAM.md` records | |
| `docs/setup.md` | Setup guide that an agent follows to install betake on a person's Mac, linked from `README.md` | |
| `docs/decisions/` | Dated product and safety decisions, one file per area; [the index](docs/decisions.md) gives each area in one line | |
| `docs/research/` | Dated evidence reports; [the index](docs/research/README.md) gives each one's finding and status | |

## Authority

- Runtime code and executable contract tests define shipped behavior.
- `docs/decisions/` holds accepted product and safety direction, but only what code and tests cannot: the reason for a choice, a rejected alternative, an accepted risk, an outside constraint, or a direction not yet built. Give each entry its date, and who decided when known. Pin shipped behavior with a test instead, and delete an entry, or the part of it, once code or a test carries it. `crates/betake-done/tests/claims.rs` checks their code spans, links and dates.
- Reports under `docs/research/` contain dated evidence and recommendations, not requirements.
- Keep prose for intent, constraints, rationale, and evidence unavailable from code. Do not duplicate command syntax, constants, or shipped behavior in documentation.
- Every code span and link in an `AGENTS.md` is a claim that `crates/betake-done/tests/claims.rs` checks. Name a path, command, variable, or identifier only in that form.

## Code

- Express behavior through names, types, assertions, registry data, and executable tests.
- Do not add narrative comments, implementation docstrings, TODOs, or FIXMEs.
- Keep only tool-consumed docstrings, required directives, license or provenance notices, and linked external defects or security constraints that code cannot express.
- Remove disallowed comments and docstrings from files you touch.
- Make small atomic commits. Do not mix browser-runtime work with packaging or integration changes.
- Record copied or adapted code in `UPSTREAM.md` with its license, pinned source, and local changes.
- Treat authenticated page data as sensitive. Never track profiles, cookies, tokens, screenshots, downloads, journals, captures, or other runtime data.

### Rust

- Errors are `thiserror` enums, and one exhaustive match maps each variant to its protocol error code.
- The CLI is synchronous. The broker runs on tokio's current_thread runtime.
- Tab kinds and capabilities are enums. A value with rules, such as an id, a ref or a limit, is a newtype whose constructor checks them.
- Unit tests stay in their crate. Behaviour is tested at the CLI and protocol boundary, in the cases under `boundary/`.
- Port with Python's semantics, not Rust's defaults:
  - Python's len counts characters; Rust's counts bytes.
  - JSON output keeps Python's key order and float format; `crates/betake-protocol/src/encode.rs` shows both.
  - Python's round rounds halves to even; Rust's rounds them away from zero.
  - Rust's regex has no lookaround or backreferences, its $ does not match before a final newline, and re.match anchors only the start.

## Workflow

Run commands from the repository root, in this order.

1. Take the task from its open issue, as Issues describes.
2. Work on a branch or worktree started from the remote main branch.
3. Keep scratch files under `.work/<task>/` and remove them when the task ends.
4. Make the change with focused browser-free tests, run by crate: `devenv shell -- cargo nextest run --locked -p betake-done`. Run every Rust test with `devenv shell -- cargo nextest run --locked`.
5. Run `devenv shell -- ci/done` until it passes. Each problem it reports names the command to run next. After changing project or Devenv metadata, also run `devenv test`.
6. Observation, ref, find, bounds, or browser-driver changes also need the live gate, `ci/live`, on each engine they reach. `ci/done` names its command for those changes but cannot run it or tell whether it ran. Keep public-target checks explicit and opt-in.
7. Open a pull request. It merges once its required `tier1` check passes.

## Issues

Use `gh` for issue operations. An open issue's body is its current task contract. Comments hold evidence and receipts; fold accepted requirement changes into the body. Remove the ready-for-agent label while the body and comments disagree. Closed issues are history, not current specifications.
