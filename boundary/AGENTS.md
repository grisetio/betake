# boundary

- Cases here judge any betake binary from outside, so no module here imports `betake`; `boundary/test_isolation.py` fails if one does.
- `boundary/cli/` holds the CLI cases. The runner starts the binary `BETAKE_BIN` names, or the project's Python `betake` when it is unset, with `BETAKE_SOCKET_PATH` at a scripted fake broker, and compares stdout, stderr, the exit code and every message the binary sent.
- `devenv shell -- ci/tier1 boundary` runs every case on the Python `betake`, then on the Rust `betake` it builds from `crates/betake-cli/`. `BETAKE_BIN=<binary> devenv shell -- ci/tier1 boundary` runs them on another binary only. A failure names the case and shows how the output differs.
- `boundary/cli/rust-pending.txt` names the cases the Rust binary does not pass yet, one per line in sorted order. `BETAKE_PENDING` names such a list to the runner: a listed case that passes fails and says which line to remove, and an unlisted case that fails fails as usual, so the list only shrinks as the Rust binary gains ground.
- Each help topic is a case, and the binary's hello must carry the hash of `boundary/cli/skill.md`. `tests/test_boundary_expectations.py` fails when a help case or that skill differs from what the Python registry generates, and names the command that rewrites it.
- `boundary/fake_adapter.py` stands in for an engine's adapter process: it answers requests and sends events as a JSON script says and records every message it received; `tests/test_fake_adapter.py` shows a script.
- `boundary/broker/` holds the broker cases. The runner starts the broker that `BETAKE_BROKER_BIN` names, as the live suite does, or the project's `betake-broker` when it is unset, in a temporary root with an environment built only from the case, and compares the frames it sends back, its journal and the files it leaves. `devenv shell -- ci/tier1 broker-boundary` runs them, and `boundary/broker/skill.md` is the page for adding one. `tests/test_broker_boundary_expectations.py` fails when the Python broker's launch environment, journal columns or browser gates move away from what the runner assumes.

## Add a CLI case

1. Make a directory under `boundary/cli/cases/` named for what it pins, holding `boundary/cli/cases/<case>/case.json` with `args` and `exit`. Copy a neighbour such as `boundary/cli/cases/success-tab-list/case.json`, and add only what the case needs:
   - `env`: the binary gets only `PATH`, `HOME`, `BETAKE_SOCKET_PATH` and these; null unsets one. Nothing is inherited, so no case reaches a real broker.
   - `stdin`, `name` (start the binary under another file name), `streams` (`devnull`, `closed`, or `broken`, a pipe whose reader is gone before the binary starts, for stdout or stderr), `terminal` (true puts stdin and stdout on a raw pseudo-terminal; stdout is what the binary wrote to it), `signal` (a signal number the runner sends the binary once the broker reaches a step that sets `hang`), `files` (fixtures in the working directory, `<files>` in arguments and output), `timeout` (seconds; exit "timed out" when the binary outlives it).
   - `socket`: `absent` or `refusing` instead of the fake broker.
   - `connections`: one list of steps per connection the binary opens. After reading one frame, a step writes its `send` items, objects as frames and strings as raw bytes (one character per byte), split by `chunks` when given. After the last step the broker closes its side, unless the step sets `hang`.
2. Run `devenv shell -- uv run python -m boundary.cli.record <case>`. It fills each step's `receive`, the exit code, and the `stdout` and `stderr` files from the binary. Review the diff: it is what every binary must reproduce byte for byte.
3. When the case needs something the Rust binary lacks, add its name to `boundary/cli/rust-pending.txt`. That is the only reason to add a line there.

In messages, `<request-id>` stands for the request id the binary sent and `<skill-hash>` for the skill's hash; `<socket>` stands for the broker's socket path in `env` and output. Output that differs by platform goes in a per-platform file named for the stream and the platform.
