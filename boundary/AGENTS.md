# boundary

- Cases here judge any betake binary from outside, so no module here imports `betake`; `boundary/test_isolation.py` fails if one does.
- `boundary/cli/` holds the CLI cases. The runner starts the binary `BETAKE_BIN` names, or the project's Python `betake` when it is unset, with `BETAKE_SOCKET_PATH` at a scripted fake broker, and compares stdout, stderr, the exit code and every message the binary sent.
- `devenv shell -- ci/tier1 boundary` runs every case, and `BETAKE_BIN=<binary> devenv shell -- ci/tier1 boundary` runs them on another binary. A failure names the case and shows how the output differs.
- Each help topic is a case, and the binary's hello must carry the hash of `boundary/cli/skill.md`. `tests/test_boundary_expectations.py` fails when a help case or that skill differs from what the Python registry generates, and names the command that rewrites it.

## Add a CLI case

1. Make a directory under `boundary/cli/cases/` named for what it pins, holding `boundary/cli/cases/<case>/case.json` with `args` and `exit`. Copy a neighbour such as `boundary/cli/cases/success-tab-list/case.json`, and add only what the case needs:
   - `env`: the binary gets only `PATH`, `HOME`, `BETAKE_SOCKET_PATH` and these; null unsets one. Nothing is inherited, so no case reaches a real broker.
   - `stdin`, `name` (start the binary under another file name), `streams` (`devnull` or `closed` for stdout or stderr), `files` (fixtures in the working directory, `<files>` in arguments and output), `timeout` (seconds; exit "timed out" when the binary outlives it), `from` (a date before which the case is skipped and not recorded, for behaviour that starts on a day; write its expectation by hand), `issue` (the number of the issue that reports a Python bug the case pins; a failure names it).
   - `socket`: `absent` or `refusing` instead of the fake broker.
   - `connections`: one list of steps per connection the binary opens. After reading one frame, a step writes its `send` items, objects as frames and strings as raw bytes (one character per byte), split by `chunks` when given. After the last step the broker closes its side, unless the step sets `hang`.
2. Run `devenv shell -- uv run python -m boundary.cli.record <case>`. It fills each step's `receive`, the exit code, and the `stdout` and `stderr` files from the binary. Review the diff: it is what every binary must reproduce byte for byte.

In messages, `<request-id>` stands for the request id the binary sent and `<skill-hash>` for the skill's hash; `<socket>` stands for the broker's socket path in `env` and output. Output that differs by platform goes in per-platform files, as in `boundary/cli/cases/socket-refusing/`.
