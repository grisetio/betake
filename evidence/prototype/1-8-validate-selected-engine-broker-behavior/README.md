# Validate selected-engine broker behavior (prototype)

This prototype answers [Validate selected-engine broker behavior](https://github.com/iluvshiwoon/live-web/issues/8), part of [Chart the v1 engine and CLI](https://github.com/iluvshiwoon/live-web/issues/1). It is not product code. This directory contains five files. All runtime data lives outside the artifact tree.

Question answered by this run: can one broker-owned asynchronous official Camoufox persistent context on Apple Silicon macOS provide the runtime behaviors that the downstream broker, identity, and snapshot decisions depend on, and where does the selected stack impose constraints?

## Final run

The final interactive run `20260907T014602Z-45244` exited 0 with all eight automated checks passing. The user confirmed all printed focus and manual-window observations after the run. See `results.json` and `observations.md`.

## Run commands

Run the human evaluation in an interactive terminal:

```sh
cd /Users/kershuenlee/live-web/.work/wayfinder/1/8-validate-selected-engine-broker-behavior
./run.sh
```

The wrapper pauses before and after each launch. Press Enter only after completing the printed observation.

Run the automated checks without pauses:

```sh
LIVE_WEB_PROTOTYPE_NONINTERACTIVE=1 ./run.sh
```

`run.sh` pins the exact runtime and never installs anything persistently:

```sh
uv run --no-project --python 3.12 \
  --with camoufox==0.5.5 --with playwright==1.60.0 \
  python broker_prototype.py \
  --runtime <run-dir> --results ./results.json --run-id <run_id>
```

Each invocation creates a new run directory under
`../8-validate-selected-engine-broker-behavior-runtime/<run_id>/` (sibling of this artifact dir, disposable). The run directory holds the headed browser profile, the persisted fingerprint identity (`identity/config.json`), the lifecycle journal (`journal.jsonl`), full rendered-read outputs (`full-read/`), the fakehome browser cache, and `prototype.log`. `results.json` in this directory is the sanitized result of the most recent completed run.

## Prerequisites

- Apple Silicon macOS. The run was verified on macOS 26.5, arm64.
- `uv` (0.11.x). Python 3.12 is fetched by uv; nothing is installed persistently.
- Network is used only for uv package resolution on first run. The Camoufox browser build (152.0.4-beta.29, 313 MB) is reused from the [Test the engine finalists on the v1 workflow](https://github.com/iluvshiwoon/live-web/issues/4) runtime cache when present. If that cache is gone, the first launch downloads about 300 MB into this run's fakehome and extracts about 1 GB. No other network access happens.
- The wrapper refuses nothing and has no one-run guard: rerunning is safe and creates a fresh run directory. Old run directories are left in place; delete them manually when done (they are disposable scratch).

## Safety boundaries

- The test drives only local deterministic fixture pages served by the prototype itself on `127.0.0.1` (ephemeral port). No external sites are contacted.
- The headed Camoufox window opens three times per run (initial start, clean restart, crash recovery) and each opening is expected to take keyboard/mouse focus one time (camoufox#739). That focus change is a ticket deliverable, not a defect.
- The prototype kills only the Camoufox processes it launched itself, identified by the run's profile path in the command line (one SIGKILL, forced crash). run.sh also sweeps for leftovers matching the run directory path.
- Nothing sensitive is read: no user profiles, no cookies outside the fixture origin's own test sentinel, no external accounts. Screenshots are never taken; page text stays in the runtime directory.
- The persisted identity config and profile live only in the run directory, never in Git and never in this artifact directory.

## What a human must observe

Automation cannot inspect window focus or judge manual browser usability. In an interactive terminal, the wrapper prints six Enter gates and keeps each window open until you continue.

1. Before each launch, keep the terminal focused and press Enter. Confirm that the new window takes keyboard and mouse focus once and does not keep stealing focus.
2. After the clean restart, use the browser before pressing Enter. Confirm that the reopened Firefox window accepts ordinary manual interaction suitable for login.

Pressing Enter only advances the run. It does not record either observation as passing.

## Interpretation of each check

All statuses are recorded in `results.json` under `checks`; `pass` means the behavior was observed as specified, `fail` means the typed behavior did not hold, `unsupported` would mean it could not be tested at all.

- **C1.** Browser commands submitted before an explicit start return `not_running` and launch nothing. `broker.start()` is the only path that launches the headed browser. The evidence records the process ID and duration.
- **C6a.** The first identity capture succeeded, then the fixture set a localStorage and cookie authentication sentinel for the restart checks.
- **C2.** Workspace commands execute in acceptance order. Two 1.8-second fixture requests overlapped for 1.8 seconds, and both navigations completed in 2.16 seconds. Concurrent browser-visible typing used one non-interleaving global lane, and each workspace received only its own value.
- **C3.** A popup opened from ws-a was attributed to ws-a through Playwright's `page.opener()` result.
- **C4.** Takeover parked a click and a read. Releases advanced the interaction epoch from 0 to 1 and then from 1 to 2. Actions accepted or prepared under an older epoch returned `browser_state_changed` without executing. A fresh action after release ran normally.
- **C5.** Camoufox's `locator.aria_snapshot()` worked on the fixture page. A page-side scan found no ref-like attributes added to the DOM. Rendered reading returned 2,000 characters with truncation metadata and wrote the complete 36,424-byte result under the disposable runtime directory.
- **C6b.** A clean restart reused the persisted fingerprint configuration. Stable page-visible identity fields matched, and the sentinel and cookie survived.
- **C7.** Killing the prototype-owned browser changed broker state to `crashed`, and the next command returned `browser_crashed`. Recovery created a fresh context and workspace from the same profile, identity configuration, sentinel, cookie, and journal. Live tabs were lost, as allowed by [Chart the v1 engine and CLI](https://github.com/iluvshiwoon/live-web/issues/1).

## Constraints the run exposed (measured)

See `constraints` in `results.json` and `observations.md`. Headlines: no first-party agent CLI exists (everything model-facing sits on pinned Playwright/Juggler); stable identity requires persisting the generated camoufox config dict beside the profile; canvas hash varies across launches (Firefox-native randomization, camoufox#442) and is diagnostic only; headed launch steals focus once (camoufox#739); a persistent context cannot be served over `launchServer`; page creation must be serialized (camoufox#553).
