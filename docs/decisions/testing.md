# Testing

## A live case that fails under load is quarantined, not retried (2026-11-18, user)

Retrying a failed live case, or skipping it while the machine is busy, turns the gate green without saying what failed, and hides an intermittent product defect as readily as a slow machine. A case that fails under load is instead quarantined against an open issue on the platforms it fails on, so its result stays in every gate's output and the quarantine ends when the issue closes. The gate reads issue state through gh only where gh can answer, so a run without gh or its credentials still finishes and names the issues it could not check.

## A change is done when ci/done passes, the live gate has passed where the change reaches browser code, and the required tier1 check is green (2026-11-19, user)

An agent learns whether its change is done from checks, not from a list of steps in prose that drifts from what the checks run. `ci/done` checks only what a worktree decides without the network or GitHub state; the required `tier1` check, which branch protection enforces, covers what needs the network or the pinned build. Neither runs the live gate. `ci/done` names the live gate where a change reaches browser code but does not run it, since the gate needs a built browser per engine, and it says it cannot tell whether the gate ran rather than reporting the change done.

## The broker's clock is controlled through a test-only connection role, not a protocol version (2026-11-20, user's delegation on #613)

Boundary cases must run time-dependent broker behaviour without sleeping on either broker binary, so the clock is driven from outside the process over the client socket, which both binaries implement, rather than through a Python hook. The role needs no protocol version: no installed client asks for it, a broker launched without `--controllable-clock` refuses it at the handshake, and an older broker refuses it as an unknown role, so no client and broker pair that works today can disagree about it. A command-line flag turns it on rather than an environment variable, because a variable exported in a shell reaches every broker started from it, while the managed install's launch arguments are fixed in its configuration.

Rejected:

- A minor protocol version for the role, because a version promises the role to every client that negotiates it, while the role exists only in a test launch.
- Sleeping in tests with short real timeouts, because timing failures such as #478 and #528 come from real waits under load.

## The live suite judges the broker binary through launch settings the shipped broker reads (2026-11-20, #614)

A live case reaches the broker as an agent or operator does, so the same cases can judge any binary `BETAKE_BROKER_BIN` names. What a case used to set on the broker object in the test process, such as Firefox prefs, the machine identity, refusing nonlocal connections, starting the browser at once, and where search engines point, is now launch environment the shipped broker reads, and a second binary has to honour it too. A launcher that only the Python broker understands was rejected: it would let the Python broker pass in ways no other binary could be held to. The accepted risk is that whoever sets the broker's environment can change its prefs or send its searches to another host. That person already chooses the binary and its data directory.

Signed Firefox only in an isolated test root (2026-11-25, Sol review of #614): the engine-neutral cases judge the binary on the signed build too, but the shipped broker refuses that build unless its launch also names a private test root inside the temporary directory that holds all of the broker's state. Signed-in browsing stays on patched Firefox ([browser decision](browser.md#patched-firefox-for-the-users-accounts-not-chromium-or-chrome-2026-10-31)), and the user's profile never lies under a temporary test root. Accepting the signed build from the engine variable alone was rejected, because one stray variable would then run the user's accounts on a build without the patches.

## A shared live broker ends each case's sessions and probes its browser through a harness role (2026-11-25, Sol review of #614)

The live suite shares one spawned broker across the cases of a class, so a case must leave no tabs behind and a wedged browser must not reach the next case. No command an agent has ends a session: closing a session's last tab leaves a blank one, and the broker forgets an idle session only after a day. A broker launched in an isolated test root therefore admits a harness connection role that ends the handshake's session as that reaper would, and probes the browser. The isolated test root gates it, not a flag beside `--controllable-clock`, so the launch arguments every binary shares stay as they are; the root already marks a launch as a test's. A binary that refuses the role still runs the live suite, at the cost of a fresh broker for every case.

Rejected:

- Closing a finished session's tabs through the CLI, because one blank tab per session would stay loaded for the rest of the class.
- Restarting the broker after every case, because each case would then pay a browser start.

## The benchmarks judge betake through its binaries and time a command by the broker's journal (2026-11-21, #621)

A benchmark that imports the broker judges only the Python broker. Each harness now starts the broker and CLI that `BETAKE_BROKER_BIN` and `BETAKE_BIN` name, so one benchmark judges any pair of binaries. A command's time is the queue and execution time the broker's journal records for it, not the wall time of the CLI process: process start differs between a Python and a compiled CLI by more than several commands take, and would hide the engine and broker the benchmark compares. The time leaves out the client's handshake, which the in-process measurement included. The simulated person takes the view link from the agent's output, as a person gets it from the agent, where it used to read a notice that a patched broker wrote. Launching the Python broker through a module of the benchmark's own was rejected for the reason the live suite gives above. The stream metric in `benchmark/engine/stream.py` opens the view link the agent gets and watches and clicks the page through it, because the handoff view is the only way frames and input cross the broker's boundary; its receiving cost therefore counts the broker's CPU with the scripted viewer's.
