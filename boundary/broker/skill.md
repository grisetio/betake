# Add a broker boundary case

A case judges any broker binary from outside: it starts the broker, speaks the client protocol to it, and compares the frames it sends back, the journal file it writes and the files it leaves, all byte for byte unless a placeholder says otherwise.

## What the runner does

1. Makes a temporary root holding `home/` and a stub browser app that nothing starts, then places the case's `place` entries.
2. Starts the binary `BETAKE_BROKER_BIN` names with `--controllable-clock` when `launch.clock` is true, umask 022, the root as working directory and only this environment: `PATH=/usr/bin:/bin`, `HOME=<root>/home`, `BETAKE_DATA_DIR=<root>/data`, `BETAKE_RUNTIME_DIR=<root>/runtime`, `BETAKE_SOCKET_PATH=<root>/run/broker.sock`, `BETAKE_FIREFOX_PATCHED_BROWSER_DIR=<root>/browser`, and with `launch.adapter` also `BETAKE_ADAPTER_COMMAND`, which makes the broker start `betake-fake-adapter` as its browser. Nothing is inherited, so no case reaches the user's broker, data or browser.
3. Waits until the broker exits or closes a connection the runner opened and ended at once, which the broker does only once its startup, socket mode included, is complete, and fails if the broker sends anything on it instead; then runs the steps in order, sends SIGTERM to the broker's pid if it still runs, and deletes the root. The broker must exit 0 then, and a broker that exits before then fails, whatever its status, unless an `exit` step waited for that exit.

Without a browser no operation holds a session's turn, so no case without `launch.adapter` makes two requests overlap. `boundary/broker/cases/session-order-and-separation/case.json` pins only the journal order of one session's requests and that sessions keep their request ids and rows apart; order under contention, sessions that do not wait for each other and the queue timeout wait for cases with the fake adapter.

## case.json

Copy a neighbour such as `boundary/broker/cases/request-status/case.json`. Keys:

- `steps`: the list below. Required.
- `launch`: `{"clock": true}` to start the broker with its controllable clock; set and move it with `clock` role connections, as `boundary/broker/cases/capture-expires-on-the-clock/case.json` does.
- `launch.adapter`: a list of scripts for the fake adapter, as under "Browser cases" below. Only a case with one may send an operation that needs the browser.
- `launch.arguments`: arguments after the binary and its clock flag, as `boundary/broker/cases/argument-refused/case.json` passes `--help`.
- `launch.vault`: `{"replies": [...]}` starts a mock latch vault at `<root>/vault/browser.sock` and points `BETAKE_VAULT_SOCKET` at it. A reply names its `op`, may name a `match` of request fields, gives the `reply` fields to send after `v` and `id`, and serves once unless it sets `repeat`. A request no reply matches gets no answer. `boundary/broker/cases/vault-fill-fills-blind-and-scrubs-what-the-page-echoes/case.json` uses one.
- `launch.environment`: `BETAKE_` variables to set in the broker's environment, `<root>` becoming the root, or null to unset one, as `boundary/broker/cases/missing-socket-path-refused/case.json` does.
- `place`: files to create before the launch, by path under `data/`, `runtime/`, `run/` or `home/`. A string is a 0600 file with that text; an object takes `text`, `kind` (`file`, `directory`, `dead-socket`, `live-socket`, the last held open by the runner) and `mode` such as `"0700"`.
- `timeout`: seconds each `receive`, `closed` and `exit` waits; 15 by default.

Each step has one action:

| Step | Does |
| --- | --- |
| `{"send": "a", "frame": {...}}` | Sends a frame on connection `a`, opening it on first use. `<root>` in strings becomes the root. |
| `{"send": "a", "socket": "run/cookies.sock", "line": {...}}` | Sends one compact JSON line instead of a frame. `socket` names the socket under the root that the first send opens, the broker socket when absent; every send on a connection carries `line` or every one `frame`. |
| `{"receive": "a", "frame": {...}}` | Reads the next frame on `a` and compares it; on a line connection it reads the next line, recorded as `line`. |
| `{"closed": "a"}` | Expects the broker to close `a`. |
| `{"hang_up": "a"}` | Closes `a` from the client side. Every connection ends with `closed` or `hang_up`. |
| `{"journal": "events", "rows": [...]}` | Reads the journal with a fixed query from `crates/betake-boundary/src/broker/journal.rs` and compares every row. A row lists its non-null columns. |
| `{"files": {...}}` | Compares the whole tree under `data/`, `runtime/`, `run/` and `home/`, path to `"kind mode"`, with ` placed` after an entry that is still the one `place` made, by device and inode. |
| `{"vault": [...]}` | Compares every request the mock vault received so far, with a 43-character base64url `nonce` written as `<nonce>`. |
| `{"adapter": [[...], ...]}` | Compares what each adapter process was asked, one list of messages per launch. It comes after an `exit` step, since an adapter has read everything only once the broker has stopped. |
| `{"signal": "TERM"}` | Sends that signal to the broker. |
| `{"exit": 0}` | Waits for the broker to exit with that status, or `"signal N"`. |
| `{"output": "..."}` | Compares everything the broker has written to stdout and stderr so far, the root written as `<root>`. |

## Record it

Write the steps without what they expect: `{"receive": "a"}`, `{"journal": "events"}`, `{"files": null}`, `{"adapter": null}`, `{"vault": null}`, `{"exit": null}`, `{"output": null}`. Then run `devenv shell -- cargo build --locked --bin betake-broker --bin betake-fake-adapter` and `devenv shell -- cargo run --quiet --locked --bin betake-boundary -- broker-record --binary target/debug/betake-broker <case>`. It runs the case twice on that broker, writes the expectations, and checks them against both runs. A `receive` that met the end of the connection becomes `closed`.

Review the diff. It is what every broker must reproduce. An expectation that looks wrong is a broker bug: report it, and keep the case pinning what the broker does.

## Browser cases

`boundary/broker/cases/first-command-starts-the-browser/case.json` is the one to copy. Each entry of `launch.adapter` is a script in the form `crates/betake-fake-adapter/tests/fake_adapter.rs` shows: the first serves the first adapter process the broker starts, the second the next, and the last every later one. A request the script does not answer fails as `unexpected`, which names it in the recording.

In an `adapter` step, `sync` requests are left out, since they come from the clock and not from the behaviour; request ids are renumbered from 1 over what remains, with 0 in a `cancel` that names none of them; and a request repeated in a row is written once with `times`.

Start these cases with the clock and move time only through it. The clock answers once the broker has nothing left to do and its adapter has answered everything, so after an `advance` the broker has finished what the time set off. It does not wait for a client: read a command's result before the next clock step, and when the broker goes on working after a result, as it does after its adapter dies, wait for the timer that work ends with by `clock.read` with `until_wait_us`, as `boundary/broker/cases/adapter-dies-mid-request/case.json` does.

A reply with `await_sync` holds its result until the adapter's next `sync`, which only a clock step sends, so the request stays pending while the client hangs up, as `boundary/broker/cases/hang-up-after-acceptance/case.json` does.

## Placeholders

Values that differ between runs are written as `<uuid:NAME>` (a UUIDv4), `<time:NAME>` (a UTC time with six fraction digits and `Z`) `<int:NAME>` (a non-negative integer; a whole JSON number is written as the string `"<int:NAME>"`) or `<hex:NAME>` (32 lowercase hex digits, such as the id in a stored file's name, also in the paths of a `files` step). The value must have that shape, a name that recurs anywhere in the case must have the same value each time, whether it stands for a JSON number or for text inside a string, and two `uuid` names, or two `hex` names, must have different values. The tree lists paths in order, so keep at most one random name in each directory. A `time` and an `int` that share a name are one instant, the `int` in microseconds since the epoch, so a timestamp in a reply and `timestamp_us` in the journal must agree.

The recorder writes every UUID as a placeholder, and without the clock also every time and every `_us`, `_ms` and `record_bytes` number, since those follow the system clock. It writes any other value that differed between its two runs as a placeholder, and stops with the path of a value it cannot pin, such as text that changed shape. A broker started with the clock writes the same times and durations every run, so its cases pin them literally.

## Run them

`devenv shell -- ci/tier1 broker-boundary` runs every case, in parallel. `BETAKE_BROKER_BIN=<binary> devenv shell -- ci/tier1 broker-boundary` runs them on another broker. A failure names the case and the step, shows how it differs, and ends with what the broker printed.
