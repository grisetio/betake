# Add a broker boundary case

A case judges any broker binary from outside: it starts the broker, speaks the client protocol to it, and compares the frames it sends back, the journal file it writes and the files it leaves, all byte for byte unless a placeholder says otherwise.

## What the runner does

1. Makes a temporary root holding `home/` and a stub browser app that no browser-free command starts, then places the case's `place` entries.
2. Starts the binary `BETAKE_BROKER_BIN` names, or the project's `betake-broker`, with `--controllable-clock` when `launch.clock` is true, umask 022, the root as working directory and only this environment: `PATH=/usr/bin:/bin`, `HOME=<root>/home`, `BETAKE_DATA_DIR=<root>/data`, `BETAKE_RUNTIME_DIR=<root>/runtime`, `BETAKE_SOCKET_PATH=<root>/run/broker.sock`, `BETAKE_FIREFOX_PATCHED_BROWSER_DIR=<root>/browser`. Nothing is inherited, so no case reaches the user's broker or data.
3. Waits until the broker exits or closes a connection the runner opened and ended at once, which the Python broker does only once its startup, socket mode included, is complete, and fails if the broker sends anything on it instead; then runs the steps in order, sends SIGTERM to the broker's pid if it still runs, and deletes the root. The broker must exit 0 then, and a broker that exits before then fails, whatever its status, unless an `exit` step waited for that exit.

Without a browser no operation holds a session's turn, so no case here makes two requests overlap. `boundary/broker/cases/session-order-and-separation/case.json` pins only the journal order of one session's requests and that sessions keep their request ids and rows apart; order under contention, sessions that do not wait for each other and the queue timeout wait for the cases with the fake adapter (branch `broker-cases-b1`).

## case.json

Copy a neighbour such as `boundary/broker/cases/request-status/case.json`. Keys:

- `steps`: the list below. Required.
- `launch`: `{"clock": true}` to start the broker with its controllable clock; set and move it with `clock` role connections, as `boundary/broker/cases/capture-expires-on-the-clock/case.json` does.
- `place`: files to create before the launch, by path under `data/`, `runtime/`, `run/` or `home/`. A string is a 0600 file with that text; an object takes `text`, `kind` (`file`, `directory`, `dead-socket`, `live-socket`, the last held open by the runner) and `mode` such as `"0700"`.
- `timeout`: seconds each `receive`, `closed` and `exit` waits; 15 by default.

Each step has one action:

| Step | Does |
| --- | --- |
| `{"send": "a", "frame": {...}}` | Sends a frame on connection `a`, opening it on first use. `<root>` in strings becomes the root. |
| `{"receive": "a", "frame": {...}}` | Reads the next frame on `a` and compares it. |
| `{"closed": "a"}` | Expects the broker to close `a`. |
| `{"hang_up": "a"}` | Closes `a` from the client side. Every connection ends with `closed` or `hang_up`. |
| `{"journal": "events", "rows": [...]}` | Reads the journal with a fixed query from `boundary/broker/journal.py` and compares every row. A row lists its non-null columns. |
| `{"files": {...}}` | Compares the whole tree under `data/`, `runtime/`, `run/` and `home/`, path to `"kind mode"`, with ` placed` after an entry that is still the one `place` made, by device and inode. |
| `{"signal": "TERM"}` | Sends that signal to the broker. |
| `{"exit": 0}` | Waits for the broker to exit with that status, or `"signal N"`. |

## Record it

Write the steps without what they expect: `{"receive": "a"}`, `{"journal": "events"}`, `{"files": null}`, `{"exit": null}`. Then run `devenv shell -- uv run python -m boundary.broker.record <case>`. It runs the case twice on the Python broker, writes the expectations, and checks them against both runs. A `receive` that met the end of the connection becomes `closed`.

Review the diff. It is what every broker must reproduce. An expectation that looks wrong is a Python bug: report it, and keep the case pinning what Python does.

## Placeholders

Values that differ between runs are written as `<uuid:NAME>` (a UUIDv4), `<time:NAME>` (a UTC time with six fraction digits and `Z`) or `<int:NAME>` (a non-negative integer; a whole JSON number is written as the string `"<int:NAME>"`). The value must have that shape, a name that recurs anywhere in the case must have the same value each time, whether it stands for a JSON number or for text inside a string, and two `uuid` names must have different values. A `time` and an `int` that share a name are one instant, the `int` in microseconds since the epoch, so a timestamp in a reply and `timestamp_us` in the journal must agree.

The recorder writes every UUID as a placeholder, and without the clock also every time and every `_us`, `_ms` and `record_bytes` number, since those follow the system clock. It writes any other value that differed between its two runs as a placeholder, and stops with the path of a value it cannot pin, such as text that changed shape. A broker started with the clock writes the same times and durations every run, so its cases pin them literally.

## Run them

`devenv shell -- ci/tier1 broker-boundary` runs every case, in parallel. `BETAKE_BROKER_BIN=<binary> devenv shell -- ci/tier1 broker-boundary` runs them on another broker. A failure names the case and the step, shows how it differs, and ends with what the broker printed.
