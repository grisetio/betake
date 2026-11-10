# Broker channel for the Firefox driver

Date: 2026-11-01. Evidence, not requirements.

Issue: [#292](https://github.com/grisetio/live-web/issues/292). Builds on E6 [#267](https://github.com/grisetio/live-web/issues/267), E12 [#263](https://github.com/grisetio/live-web/issues/263) and E14 [#273](https://github.com/grisetio/live-web/issues/273).

## Question

The broker drives the browser over an inherited pipe or an owner-only Unix socket, never a loopback port. Which of the two can a privileged WebExtension Experiment use in both a stock signed Firefox and the patched build? What does the browser's process tree expose once it runs?

## Choice

An owner-only Unix socket that Firefox connects to and the broker accepts once.

- An inherited pipe needs chrome JavaScript to adopt a descriptor it did not open. Gecko gives chrome code no interface for that. `Subprocess.sys.mjs` makes pipes only for children it spawns itself.
- `nsISocketTransportService.createUnixDomainTransport` exists in both builds. It gives the Experiment's parent script a byte stream to a path without any network listener inside the browser.
- The E6 prototype's loopback WebSocket is the shape `docs/decisions.md` rules out. Its message vocabulary carried over; its transport did not.

The broker owns every property of the socket that matters for its exclusivity. The socket sits in a fresh 0700 directory, the file is 0600, and the backlog is one. The broker accepts a single connection and stops listening at once. It checks that the peer's process ID is the browser it launched, then runs the handshake, then removes the socket file and its directory. The Experiment reads the path from the environment at startup and clears the variable.

## Conditions

| Component | Identifier |
| --- | --- |
| Firefox | Mozilla-signed ESR `153.6.0`, build `20261022211647`, `SHA256SUMS` verified against Mozilla's release key |
| Patched Firefox | `159.0` add-on-devel build from #293. Unavailable on the day: its build tree was gone |
| Launch | `-headless -no-remote -profile`, enterprise policy disabling app update, prefs in `user.js`, a scratch home |
| Host | macOS 26.5, Apple M4 Pro |

## Results

| Observation | Result |
| --- | --- |
| Listening TCP or UDP sockets in the browser's process tree | None |
| Unconnected UDP sockets | Present until `network.http.http3.enable` is off. HTTP/3 binds `UDP *:port` for QUIC |
| Outbound TCP from the main process | Remote Settings, content signing, telemetry and push connect at startup unless their prefs are cleared. Outbound only. The live tests clear them so a run touches only local fixtures |
| Unix sockets in the tree | All unnamed. Socketpairs join the main process to each content process. One main-process socket peers with the broker's accepted socket. One more main-process socket peered outside both the tree and the broker |
| Name lsof shows for the broker's end | The listener's former path, after the file was unlinked. Name lookup alone cannot prove the path is gone; the tests check the file system |
| Connection during the handshake | Refused: the listener is already closed |
| Connection after the handshake | The path no longer exists |
| A connection made before Firefox's | The broker refuses the peer by process ID and the launch fails as `channel_refused` |
| Experiments disabled | Firefox loads the add-on, ignores `experiment_apis`, and never connects. The background script reports the missing API on stdout, so the launch fails at once as `experiments_disabled` instead of timing out |
| Updater left enabled | The startup report shows it and the launch fails as `updater_enabled` |
| Marionette, Remote Agent, `Cu.isInAutomation` | Inactive and false on every run |
| Juggler and Marionette worker URLs from a loopback page | Behave like unregistered URLs, as on a stock Firefox |

## Process states on macOS

`ps -o stat=` printed an empty state for every Firefox process when combined with other columns. The process table now reads states in a separate `ps` call and merges them by process ID, so a missing state counts as live. This is the misparse tracked in #254.
