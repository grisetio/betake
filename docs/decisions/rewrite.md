# Rewrite

How the Rust rewrite is carried out, toward the [architecture direction](direction.md#architecture-2026-11-15-2026-11-20-user). Its programme and gates are #552. The user started it on 2026-11-20 and delegated what follows in writing the same day ("don't escalate handle it accordingly"), so each entry was decided by the orchestrator under #552.

## The Rust Firefox adapter is gated under the Python broker, not after the Rust broker (2026-11-20, orchestrator under #552)

The Python broker can start any adapter command. The Rust adapter therefore runs under the Python CLI, broker and live suite, which are already proven. The broker port and the adapter port run side by side, each judged against a proven counterpart: the Rust adapter under the Python broker, and the Rust broker over whichever Firefox adapter is the default by then. Whichever reaches its gate first flips its default. The live suite runs once more when both halves are Rust. Until that run the two halves are never both new, so a failure has one suspect.

This replaces the last two steps of the order in [Architecture](direction.md#architecture-2026-11-15-2026-11-20-user), which put the adapter after the Rust broker.

Rejected: waiting for the Rust broker, because no part of the adapter needs it, and a quarter of the Python would wait for nothing.

## The browser lifecycle and its supervisor live in the broker core (2026-11-20, orchestrator under #552)

The lifecycle state, the supervisor that restarts the browser and the reader of the security hold are built with the broker core, because every command that needs the browser reads them. The install track keeps what happens around the server: the environment, the private directories, packaging and the switch.

Rejected: a supervisor outside the core, which the install track's name suggested, because the core would then ask another component for a state it reads on every command.

## One crate guards the profile, and the Firefox adapter calls it (2026-11-20, orchestrator under #552)

The install track provides the profile guard as a crate: the authority file, the probe of Firefox's own lock, the survey of browser processes, the close, and the reaping of leftovers. It provides launch preparation the same way. The Firefox adapter calls both.

The lock may be released only when the browser is proven gone ([Recovery needs proof](browser.md#recovery-needs-proof-2026-10-25-2026-10-28)). That proof cannot be forged only if the code that surveys the processes is the only code able to make it, so the survey lives beside the lock. The adapter, not the broker, calls launch preparation, because the process that launches should hold the proof that preparation passed.

Rejected: each track porting its own copy, which two designs each planned, because two copies of the rule for which process may be signalled would drift apart.

## No kernel process group for the browser (2026-11-20, orchestrator under #552)

The adapter starts Firefox in the service's own process group, as Python does. It signals single processes, and only after a survey proves by process id and start time that they are ours.

Rejected:

- A process group, which would let one call signal everything. A group id is the id of its first process and can be reused once every member is gone, so signalling a remembered group needs the same proof anyway. And on macOS launchd kills what is left of a job's process group when the job ends, which is the backstop when the broker dies without closing the browser. A browser in its own group would lose it.
- A process descriptor (pidfd) on Linux, which would close the short window between the survey and the signal. macOS has none, and one rule on both platforms is worth more than a stronger rule on one.

## The profile guard runs ps from a fixed path, not from PATH (2026-11-25, orchestrator under #704)

Python runs the first ps on the broker's PATH. The Rust guard runs only the ps that its build names in `BETAKE_PS_BIN`, or else one in the system's own directories. A ps placed first on a caller's PATH that lists nothing would let a close report a live browser gone and release its profile.

A build where neither exists, such as a NixOS build sandbox that runs the crate's tests, has to set `BETAKE_PS_BIN`. Without it the guard sees no process table: every close is stuck and no profile is released.

Rejected: checking the owner and mode of the ps it finds, because a single-user Nix store belongs to the user.

## Behaviour is ported, Python's shapes are not (2026-11-20, orchestrator under #552)

A port keeps what an agent, a reader of the journal or a file on disk can observe: every detail text, the order of keys in a result, the order of journal rows, and how long a request stays known. Where Python's arithmetic shows, Rust repeats it: journal durations pass through a float where Python's do, because a boundary runner that rounded the difference away would hide real drift.

A port does not copy shapes that exist only because of Python: locks and bookkeeping for races between driver callbacks and waiting commands, shielded tasks, a deadline held in ambient state, errors as exception classes, operation names compared as strings, and state the driver exposed because it lived in the broker's process. Copying them would carry the races they guard against into a language that can rule them out by type.

## The Rust binaries carry no hooks for tests (2026-11-20, orchestrator under #552)

Python's constructors take hooks that let a test reach inside, and such tests cannot follow a rewrite. In Rust the only seams are the fake adapter, the [clock role](testing.md), the [harness role](testing.md) of a broker in an isolated test root, and the files on disk.

A journal failure is therefore provoked from outside, by making the journal's directory unwritable or filling a small filesystem. Rejected: a fault flag in either binary. If the outside method proves unreliable on one platform, the fallback is a launch flag beside the clock's, which the installation refuses in the same test.

## Cancellation is a dropped future in the broker and a value in the adapter (2026-11-20, orchestrator under #552)

In the broker a handler that passes its deadline is dropped. That is safe because sending an adapter request is a synchronous enqueue: a guard can queue its release behind everything already sent, so no cleanup needs to wait.

In the Firefox adapter a cancelled request is never dropped. Its cleanup needs replies from the browser: releasing a held button, disarming an upload, stopping a stream, closing a half-opened tab. So a cancel raises a flag, the request's next call to the engine returns it as an ordinary error, and the cleanup runs in normal control flow.

## Private tabs: the broker sees a jar, not a second browser (2026-11-20, orchestrator under #552)

The second Firefox that holds private tabs, with its idle stop and its watchdog, stays inside the Firefox adapter. The broker knows a tab's kind and passes the jar when it creates the tab. Python wrapped two drivers behind one interface because its seam had no notion of a jar; the adapter protocol has one.

Rejected: a router in the broker over two adapter processes, because how an engine keeps a jar apart is that engine's business.

## One adapter process per engine for the broker's life (2026-11-20, orchestrator under #552)

The broker starts one adapter process per engine and starts another only when that one dies. Stopping and starting the browser are requests to it, which is how the adapter protocol already carries them.

Rejected: a new process for each browser start.

## Parity with the Firefox extension is on the parsed value (2026-11-20, orchestrator under #552)

The Rust adapter keeps the framing, the handshake and every name of the channel to the extension, and the extension's files do not change. The JSON text is not byte-equal to Python's. Python escapes every non-ASCII character and prints floats its own way, and the extension parses both spellings to the same value, so byte-equal text would buy nothing a page or an agent can observe. For the same reason the extension archive is compared member by member and stored uncompressed: Firefox reads it the same way, and no compression dependency is needed.

The decoder for the extension's frames has no nesting limit, unlike the client codec, because a frame it refused would cost the whole browser.

Two things are kept although they look like leftovers: removing the archive of the former extension id, because a profile on disk may still hold it, and the launch path for a signed build, because the live gate runs it.

## The journal is written on the runtime thread (2026-11-20, orchestrator under #552)

Each append syncs to disk on the broker's only thread, as in Python.

Rejected: moving appends to another thread, because it would change the order of rows and the moment the failure latch trips, and nothing measures a need.

## SQLite is compiled into the binary (2026-11-20, orchestrator under #552)

The Rust journal uses a SQLite compiled into the binary, so its version is the locked one on every machine and no system library is needed.

Accepted risk: it is not the version Python links. The file format and the write-ahead log are stable across versions, and each binary continues a journal the other wrote before a default flips.

## Request entries stay until their session is forgotten (2026-11-20, orchestrator under #552)

A finished request and its terminal are kept until the session is forgotten. It looks like a leak, but a retry and a status query observe it, so Rust keeps it. A bound, if one is wanted, changes both binaries together.

## The handoff view's server is ported as written (2026-11-20, orchestrator under #552)

The hand-written HTTP and WebSocket server behind the handoff view is ported as written, because its limits and close codes are behaviour.

Rejected: a WebSocket crate, because it would bring its own limits and more licences for something only live tests reach.

## The tailnet helper takes its pipe on standard input (2026-11-20, orchestrator under #552)

Python hands the Go helper an extra file descriptor. Rust's standard library can give a child only standard input, output and error without unsafe code, and the helper did not use its standard input. So the helper accepts its pipe there.

Rejected: unsafe code in the broker for one descriptor.

## Separate binaries (2026-11-20, orchestrator under #552)

The CLI, the broker, the security watch and the Firefox adapter are separate binaries.

Rejected: one binary under several names, because the CLI starts on every command and should stay small, only the security watch needs TLS, and each must switch on its own.

## One toolchain pin: the flake reads the Devenv lock (2026-11-20, orchestrator under #552)

This repository gains a flake that builds what ships. Until now nix-hosts carried the package expression, so the pull request check never built the shipped binaries.

The flake has no nixpkgs input of its own. It reads the locked one from `devenv.lock`, so the compiler that tests is the compiler that ships and the two cannot drift. If a flake cannot read that file in pure evaluation, the fallback is its own lock and a test that fails when the two revisions differ.

Rejected:

- A second pin, for the reason a toolchain file was rejected in [Architecture](direction.md#architecture-2026-11-15-2026-11-20-user).
- A vendored crate directory, because the checksums in `Cargo.lock` already fix each crate.
- crane, because it only makes deploy builds faster and brings a second input.

## Linux binaries link the C library and nothing else (2026-11-20, orchestrator under #552)

This relaxes "static" in #552 and in `deny.toml`. The other half stays: no system OpenSSL and no system SQLite.

- Under Nix the closure of a binary is exact either way. A static binary helps only on a machine without Nix, and none of the user's is one.
- Fully static means musl. nixpkgs builds the musl Rust toolchain from source when the binary cache lacks it, which is usual for Linux on arm64: hours on the server after every nixpkgs move.
- musl's allocator and memory copy are slower, and the broker measures images.
- macOS cannot link its system library statically at all, so "the system C library and nothing else" is the one rule that holds on both platforms.

A static build is kept as a second output so that the cost is measured, not argued. If its toolchain is cached and the image benchmark shows no loss, the default can change.

## Components switch one at a time, and the way back is one option (2026-11-20, orchestrator under #552)

The security watch, the CLI, the broker and the Firefox adapter each switch behind one option in nix-hosts. The way back at every stage is setting that option back.

- The security watch switches first, because it is the least risky and proves the mechanism before anything an agent touches depends on it.
- Each stage happens on the Linux server first, because the live gate already runs there and no person browses on it. The Mac follows after three days without a step back.

## While a component's Python exists, Rust writes the extension archive with Python's members and every other file as Python writes it (2026-11-20, orchestrator under #552)

This covers the journal schema, the machine identity, the security hold file, the profile authority record, the layout of the launch copy and the tailnet state. A change of format waits until the Python that reads it is deleted, because the way back is running the Python again on the same data directory.

The extension archive in the profile is the one exception, compared member by member and not by its bytes. What must match is the members: the same names in the same order, each with the same contents, in an archive that Python's zip reader opens. Its compression need not match: Python deflates the members, and the Rust adapter stores them uncompressed, for the reason given under [parity with the extension](#parity-with-the-firefox-extension-is-on-the-parsed-value-2026-11-20-orchestrator-under-552). Each adapter rewrites the archive when its bytes differ from what it would write, so a profile that alternates between the two has its archive rewritten at each switch, and the way back still holds.

The authority record is the sharp case. It stores its owner's start time as text. If the two implementations wrote it differently, each would judge the other's live record dead and take the profile. Python's text depends on the locale on macOS, so that is fixed in Python first, and Rust then matches it.

## Image measurement decodes PNG and WebP only (2026-11-25, orchestrator under #552)

The browser hands the broker PNG: the Firefox capture encodes every screenshot as PNG. The Rust image crate decodes PNG and WebP, the two formats whose pixels it reproduces exactly from Pillow 13.0.0, and refuses every other format as unidentified, as it already did for the formats Pillow opens beyond these.

Rejected:

- A pure-Rust JPEG decoder. On 4:4:4 and 4:2:0 JPEGs that Pillow encoded at quality 92, the jpeg-decoder crate differs from Pillow's libjpeg-turbo 3.2.0 by up to 3 levels and zune-jpeg by up to 9, even without chroma subsampling, and no measurement tolerance can promise an agent the same answer.
- libjpeg-turbo compiled into the binary, because its IJG licence is outside the allow list in `deny.toml` and its build needs CMake and NASM.
- A port of libjpeg-turbo's decoder, a large port for a format no capture produces.

Accepted risk: if an engine ever captures JPEG, measurement fails where Python's succeeded. The decode vectors pin the refusal, so that change cannot pass unnoticed.

## Image measurement breaks ink colour ties as NumPy does on aarch64 (2026-11-25, orchestrator under #639)

`ink_weight` seeds its colour clusters from NumPy's default argsort of the distances, which is not stable, so equal distances fall in whatever order the sort leaves them. The Rust port reproduces the scalar introsort that NumPy 2.5.3 runs on aarch64, and on x86-64 builds or CPUs that fall back to it. NumPy's x86-64 builds hand the same argsort to x86-simd-sort on CPUs that meet its X86_V3 or X86_V4 dispatch target, and there ties can fall in another order.

Accepted risk: every betake host and CI runner is aarch64, oracle on Linux and the Apple Silicon Mac, so the tied-colour vector in `tests/test_image_vectors.py` carries no platform guard. On an x86-64 host that dispatches to x86-simd-sort, its Python check can fail, and rewriting the vectors there would break the Rust check. Seeding the clusters independently of tie order would remove the risk (#788).
