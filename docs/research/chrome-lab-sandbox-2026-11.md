# Chrome for Testing inside the lab sandbox

Date: 2026-11-27. Evidence, not requirements.

Issue: [#661](https://github.com/grisetio/betake/issues/661) (part of `#544` and `#552`).

Status of platforms in this report: both macOS (Apple silicon) and Linux (Oracle Linux `aarch64`) are complete and verified.

## Questions

1. What is the minimal macOS Seatbelt profile (Mach services, Mach registrations, filesystem paths, and socket rules) that lets pinned Chrome for Testing load a loopback page through `betake-lab-proxy` and capture a non-blank screenshot?
2. What containment properties and remaining risks come with each added macOS Mach rule?
3. Does Chrome require `--no-sandbox` inside our macOS Seatbelt profile, and how does it fail without it?
4. What exact launch flags does Chrome need on macOS and Linux, and what does `betake-lab-proxy` see during 60 idle seconds on `about:blank`?
5. On Linux `aarch64` inside bubblewrap and the seccomp filter, does Chrome keep its own sandbox, and are any changes to `betake-sandbox::linux` needed?

## Answers

1. **macOS minimal Seatbelt additions:** Beyond the base Seatbelt profile in `crates/betake-sandbox`, Chrome needs:
   - two system `mach-lookup` services: `com.apple.coreservices.launchservicesd` and `com.apple.windowserver.active`;
   - one Chrome-private Mach prefix for both `mach-register` and `mach-lookup`: `com.google.chrome.for.testing.MachPortRendezvousServer.`;
   - one scratch-scoped Unix socket bind rule: `(allow network-bind (local unix-socket (subpath "<scratch>")))`, with `TMPDIR` set inside `scratch`.
   No new fixed system paths were added to the profile template, though the live sandbox adds read-only Seatbelt `file-read*` subpath rules for the adapter binary's parent directory and `/nix/store` (when present) alongside `engine_directory`. No IOKit user clients, POSIX shared memory rules, `process-info*`, or font services are needed.
2. **macOS Mach service containment and remaining risks:** All level-1 containment probes in `crates/betake-sandbox-probe/tests/macos.rs` stay denied under `LabSandbox::with_chrome_services()`, and an automated LaunchServices URL-open probe (`/usr/bin/open -g http://127.0.0.1:<other-port>/`) fails with `NSOSStatusErrorDomain Code=-10661` (`kLSExecutableIncorrectFormat`) with `0` connections reaching the other-port listener. Residual risks remain for each rule (TCC inheritance from the responsible app on `windowserver.active`, IPC surface on `launchservicesd` if Apple changes its separation from `com.apple.lsd.*`, and same-user interference plus reachable Mach message parsing on Chrome's rendezvous prefix); the user accepted these three widenings and their residual risks on 2026-11-27 in [lab.md](../decisions/lab.md).
3. **macOS `--no-sandbox`:** Yes. macOS Seatbelt does not allow a sandboxed process to apply a nested Seatbelt profile (`sandbox_apply` fails with `Operation not permitted`). Without `--no-sandbox`, Chrome fails under both an all-allow Seatbelt profile (helper sandbox initialization fails with `Operation not permitted`, killing the network and GPU helpers) and the lab profile (`SIGTRAP`, signal 5, before `Browser.getVersion`).
4. **Launch flags and 60-second idle check:** With `--headless=new`, `--proxy-server=http://127.0.0.1:<port>`, `--proxy-bypass-list=<-loopback>`, `--host-resolver-rules=MAP * ~NOTFOUND, EXCLUDE 127.0.0.1`, `about:blank`, and six disabled features (`MediaRouter,DialMediaRouteProvider,NetworkTimeServiceQuerying,PreconnectToSearch,SearchEnginePreconnect2,AimEnabled`), `betake-lab-proxy` recorded **0 requests** across 60 idle seconds on `about:blank` on both macOS and Linux. On Linux, `--disable-crashpad-for-testing` must be omitted (it belongs in macOS-only flags) because it crashes Chrome's network service with `Crashing due to FD ownership violation:`.
5. **Linux `aarch64` containment:** Chrome `158.0.8127.88` runs inside `betake-sandbox::linux` (bubblewrap + seccomp + `betake-lab-init` + `betake-lab-proxy`) with **zero changes** to `betake-sandbox::linux` or its seccomp filter. Once `--disable-crashpad-for-testing` is omitted on Linux, Chrome works **both with its own sandbox enabled (`EngineSandbox::Enabled`) and with `--no-sandbox` (`EngineSandbox::Disabled`)**.

## Conditions

| Component | Identifier |
| --- | --- |
| macOS host | macOS 26.5 (build `25F71`), Apple silicon (`arm64`) |
| Linux host | Oracle Linux `aarch64` (`betake-sandbox::linux` bubblewrap + seccomp) |
| Chrome for Testing | `158.0.8127.88` (`engine/chrome/pin.json`), revision `@0cefb18236a23db1ebb6b2bc040fbbaf8cbe759e` |
| Sandbox launchers | `/usr/bin/sandbox-exec` (`crates/betake-sandbox/src/macos.rs`) and bubblewrap + seccomp + `betake-lab-init` (`crates/betake-sandbox/src/linux.rs`) |
| Forward proxy | `betake-lab-proxy` (`crates/betake-lab-proxy`) |
| Fixture | Loopback HTTP page with `#1e3a8a` background, `#ef4444` box, `#22c55e` border, and system-font text |

## macOS: minimal Seatbelt profile

### Discovery and leave-one-out ablation

Starting from the base profile in `crates/betake-sandbox/src/macos/profile.rs`, we first enabled broad non-network Seatbelt operations (`mach-lookup`, `mach-register`, `mach-task-name`, `iokit-open`, `ipc-posix-shm*`, `process-info*`, `sysctl-write`, `/Library/Preferences`, `/private/etc`, `/dev`, `DARWIN_USER_TEMP_DIR`, and Unix sockets), verified Chrome rendered the fixture with exact expected RGB pixels, and ran leave-one-out ablation on each broad rule.

Only three capabilities proved necessary: `mach-lookup`, `mach-register`, and a writable directory plus Unix socket bind for Chrome's `ProcessSingleton`.

We then collected every `mach-lookup` and `mach-register` denial from the macOS unified log (`/usr/bin/log stream`) while excluding network and relay services, narrowed `mach-register` to Chrome's own rendezvous prefix, and ran leave-one-out minimization across the 11 remaining `mach-lookup` services until removing any single entry caused Chrome to abort.

### Added Mach services, empirical probes, and remaining risks

| Rule | Purpose | Failure when omitted | Empirical containment and remaining risks |
| --- | --- | --- | --- |
| `(allow mach-lookup (global-name "com.apple.coreservices.launchservicesd"))` | CoreApplicationServices (CAS) daemon. AppKit and HIServices call `_RegisterApplication()` during startup to obtain an Application Serial Number (ASN) for `Google Chrome for Testing.app`, even under `--headless=new`. | Chrome aborts immediately with `SIGABRT` (`-6`) and logs `_RegisterApplication(), unable to get application ASN from launchservicesd, and this application requires an ASN, so aborting.` | On macOS 26.5, `launchservicesd` manages ASN registration and checks callers with `_sandbox_check_by_audit_token`, while URL binding and app launching live in `com.apple.lsd.*` (`com.apple.lsd.mapdb`, `com.apple.lsd.open`, `com.apple.lsd.openurl`, `com.apple.lsd.modifydb`), `com.apple.coreservices.quarantine-resolver`, and Seatbelt `lsopen`, all of which stay denied. Verified both manually (`LSOpenCFURLRef`, `/usr/bin/open -g -b com.apple.Safari ...`, `/usr/bin/open -g -a ...`) and in the automated probe test `with_chrome_services_launchservices_cannot_open_a_loopback_url_to_another_port` (`crates/betake-sandbox-probe/tests/macos.rs`), where `/usr/bin/open -g http://127.0.0.1:<other-port>/` fails with exit status `1`, `NSOSStatusErrorDomain Code=-10661` (`kLSExecutableIncorrectFormat: No compatible executable was found`), and `0` connections reaching the other-port listener. Remaining risk: this still exposes the `launchservicesd` Mach IPC surface and relies on macOS keeping URL-open and app-launch dispatch behind `com.apple.lsd.*` and `lsopen`. |
| `(allow mach-lookup (global-name "com.apple.windowserver.active"))` | SkyLight / WindowServer local display compositor. Chrome's Cocoa and CoreGraphics startup initializes a main connection (`CGSMainConnectionID`). | Chrome aborts immediately with `SIGABRT` (`-6`) during startup. | WindowServer is a local display compositor with no network client API, and with `com.apple.tccd.system` denied, `CGPreflightScreenCaptureAccess()`, `CGPreflightPostEventAccess()`, and `CGPreflightListenEventAccess()` returned `False` inside the sandbox during our probe. Remaining risk: macOS TCC attributes Screen Recording and Accessibility grants to the responsible process (such as the user's terminal or parent GUI app), so a sandboxed child with `windowserver.active` access could inherit those grants if the responsible app holds them. Note also that even `--headless=new` requires `com.apple.windowserver.active`, earlier than the design-sessions widening anticipated in [lab.md](../decisions/lab.md). |
| `(allow mach-register (global-name-prefix "com.google.chrome.for.testing.MachPortRendezvousServer."))` and matching `mach-lookup` prefix | Chrome's own browser-to-helper Mach port rendezvous (`base/apple/mach_port_rendezvous_mac.cc`), suffixed with the browser PID. | Browser aborts with `SIGTRAP` (`-5`) and logs `FATAL:base/apple/mach_port_rendezvous_mac.cc:159] Check failed: kr == KERN_SUCCESS. bootstrap_check_in com.google.chrome.for.testing.MachPortRendezvousServer.<pid>: Permission denied (1100)`. | The prefix covers every same-user `Google Chrome for Testing` instance and reaches no system daemon. Remaining risk: a compromised sandboxed process can register or look up arbitrary suffixes under that prefix; denial of service is the expected effect on another same-user `Google Chrome for Testing` instance, and that unsandboxed server's Mach message parsing is reachable. |

Every known network, resolver, certificate, clipboard, and cross-application relay service remains denied and refused by `MachService::reviewed`: `com.apple.mDNSResponder`, `com.apple.dnssd.*`, `com.apple.nsurlsessiond`, `com.apple.networkd*`, `com.apple.SystemConfiguration.*`, `com.apple.trustd*`, `com.apple.ocspd`, `com.apple.lsd.*`, `com.apple.coreservices.appleevents`, `com.apple.pasteboard.*`, and `com.apple.tccd.*`.

Running the full level-1 probe suite (`crates/betake-sandbox-probe/tests/macos.rs`) with `LabSandbox::with_chrome_services()` enabled confirms that only the configured loopback proxy port and the scratch directory are reachable. Non-proxy loopback TCP, IPv6 proxy port, reserved IP (`192.0.2.1`), UDP, ICMP, TCP listen, outside Unix sockets, C-library `getaddrinfo`, `/usr/bin/dscacheutil`, LaunchServices URL opening via `/usr/bin/open -g`, home-directory listing and reads, outside reads and writes, and outside exec all fail or return `EPERM`.

### Filesystem paths and scratch Unix socket

No new fixed system paths were added to `crates/betake-sandbox/src/macos/profile.rs` beyond the base profile's read-only list (`/System/Library`, `/usr/lib`, `/usr/share`, `/Library/Fonts`, `/private/var/db/timezone`, `/dev/null`, `/dev/urandom`). At runtime, the live sandbox in `crates/betake-chrome-adapter/tests/sandbox_macos.rs` (and `crates/betake-broker/src/lab/sandbox.rs`) also adds read-only Seatbelt `file-read*` subpath rules for `engine_directory` (the Chrome for Testing directory) and `readable` paths: the adapter binary's parent directory and `/nix/store` (when `/nix/store` is present on the host, so Nix-built binaries and libraries load). Writable access remains confined to `scratch`.

Two runtime details mattered:

1. **Why `/var/folders/.../T` is not needed:** When `mach-lookup` was wide open during early tests, `confstr(_CS_DARWIN_USER_TEMP_DIR)` contacted `com.apple.bsd.dirhelper` and directed Chrome's `ProcessSingleton` to `/private/var/folders/.../T`, causing `Failed to create socket directory`. Once `com.apple.bsd.dirhelper` remained denied in the minimal profile, `NSTemporaryDirectory()` fell back to `TMPDIR`. Setting `TMPDIR` (and `MAC_CHROMIUM_TMPDIR` via `crates/betake-cdp/src/process.rs`) inside `scratch` keeps all temporary files and the `ProcessSingleton` socket inside `scratch`. When `TMPDIR` is unset inside the minimal profile, `ProcessSingleton` falls back to `/private/tmp` and fails with `Failed to create socket directory`.
2. **Scratch-scoped Unix socket bind:** `ProcessSingleton` binds a local Unix domain socket inside `TMPDIR` (`scratch`). Adding `(allow network-bind (local unix-socket (subpath "<scratch>")))` allows that bind while keeping `network-outbound` on Unix sockets and all Unix sockets outside `scratch` denied.

### Operations proved unnecessary by ablation

Removing each of the following individually still produced a full rendered fixture screenshot with crisp system-font text and exact background and foreground RGB values:

- `iokit-open` (Chrome's GPU helper exits on EGL init failure and Chrome cleanly falls back to software compositing);
- `ipc-posix-shm*`;
- `process-info*`;
- `mach-task-name`;
- `sysctl-write`;
- `com.apple.fonts` (Core Text reads `/System/Library` and `/Library/Fonts` directly);
- `/Library/Preferences`, `/private/etc`, `/dev` beyond `/dev/null` and `/dev/urandom`, and `/var/folders`;
- `network-outbound` on Unix sockets;
- `com.apple.CoreServices.coreservicesd`, `com.apple.analyticsd`, `com.apple.diagnosticd`, `com.apple.distributed_notifications@Uv3`, `com.apple.logd`, `com.apple.system.notification_center`, `com.apple.system.opendirectoryd.libinfo`, `com.apple.tccd.system`, and `com.apple.CARenderServer`.

## macOS: confirmation that Chrome requires `--no-sandbox`

Three observations confirm Chrome cannot keep its own macOS sandbox inside our Seatbelt profile:

1. Nesting `/usr/bin/sandbox-exec` under a restrictive Seatbelt profile fails immediately with exit code `71`:
   `sandbox-exec: sandbox_apply: Operation not permitted`
2. Running Chrome without `--no-sandbox` even under an all-allow Seatbelt profile `(version 1)(allow default)` fails during helper sandbox initialization:
   - Helpers print `sandbox initialization failed: Operation not permitted` and `aperitif: Failed to initialize sandbox`.
   - The browser logs `ERROR:content/browser/network_service_instance_impl.cc:656] Network service crashed or was terminated, restarting service.`
   - The GPU helper crashes 6 times (`ERROR:content/browser/gpu/gpu_process_host.cc:1042] GPU process exited unexpectedly: exit_code=6`), ending with `FATAL:content/browser/gpu/gpu_data_manager_impl_private.cc:385] GPU process isn't usable. Goodbye.`
3. Running Chrome without `--no-sandbox` inside our minimal lab Seatbelt profile terminates with `SIGTRAP` (signal `5`, shell exit status `133`) before answering `Browser.getVersion` on the CDP pipe.

With `--no-sandbox`, Chrome starts cleanly under the minimal profile and serves CDP over the pipe. In production, the broker launches `betake-chrome-adapter` inside the sandbox and passes the proxy endpoint through `BETAKE_LAB_PROXY`; `crates/betake-cdp/src/process.rs` adds `--no-sandbox` on macOS only when `BETAKE_LAB_PROXY` is set and keeps Chrome's inner sandbox enabled on Linux.

## Launch flags

The lab launch flags are implemented in `crates/betake-sandbox/src/chrome.rs` (`launch_flags` and `macos_lab_flags`):

```text
--headless=new
--remote-debugging-pipe
--no-first-run
--no-default-browser-check
--disable-background-networking
--disable-component-update
--disable-sync
--disable-domain-reliability
--disable-breakpad
--no-pings
--disable-quic
--force-webrtc-ip-handling-policy=disable_non_proxied_udp
--disable-extensions
--disable-component-extensions-with-background-pages
--disable-default-apps
--disable-popup-blocking
--no-service-autorun
--password-store=basic
--mute-audio
--user-data-dir=<scratch>/data
--proxy-server=http://127.0.0.1:<port>
--proxy-bypass-list=<-loopback>
--host-resolver-rules=MAP * ~NOTFOUND, EXCLUDE 127.0.0.1
--disable-features=MediaRouter,DialMediaRouteProvider,NetworkTimeServiceQuerying,PreconnectToSearch,SearchEnginePreconnect2,AimEnabled
--disable-crashpad-for-testing       (macOS only; crashes network service on Linux)
--use-mock-keychain                  (macOS)
--disable-frame-rate-limit           (macOS)
--no-sandbox                         (macOS required; Linux works with or without it)
about:blank
```

Notable empirical findings on flags:

- **`--disable-crashpad-for-testing` is macOS-only:** On Oracle Linux `aarch64` with Chrome for Testing `158.0.8127.88` inside `betake-sandbox::linux`, 19-flag isolation proved `--disable-crashpad-for-testing` is the sole flag that causes Chrome's network service to crash repeatedly with `Crashing due to FD ownership violation:`. Moving it to `MACOS_FLAGS` in `crates/betake-sandbox/src/chrome.rs` (and gating it under `#[cfg(target_os = "macos")]` in `crates/betake-cdp/src/process.rs`) fixes Linux launches cleanly.
- **`EXCLUDE 127.0.0.1` in `--host-resolver-rules`:** Passing bare `MAP * ~NOTFOUND` (without `EXCLUDE 127.0.0.1`) caused Chrome to fail connecting to `--proxy-server=http://127.0.0.1:<port>` with `net::ERR_PROXY_CONNECTION_FAILED`. Excluding only `127.0.0.1` (and not `localhost` or `::1`) lets Chrome connect to the local proxy while `--proxy-bypass-list=<-loopback>` routes all loopback page traffic (including `127.0.0.1`, `localhost`, and `[::1]`) through `betake-lab-proxy`.
- **Trailing `about:blank`:** Omitting `about:blank` causes `--headless=new` to load `chrome://newtab`, which immediately fires three HTTPS requests to `www.google.com:443` (`/async/ddljson?async=ntp:2,anim:1`, `/complete/s?client=chrome-omni...`, and `/async/newtab_ogb?hl=en-US&async=abp:1,fixed:0`).
- **Environment:** `HOME` and `TMPDIR` must point into `scratch`, and the working directory should be `scratch` so `/bin/sh` and Chrome never trigger `getcwd` denials on host paths.

## 60-second idle observation on `about:blank` through `betake-lab-proxy`

### Before feature tuning (macOS)

With the baseline privacy and quiet flags (`--disable-background-networking`, `--disable-component-update`, `--disable-sync`, `--disable-domain-reliability`, `--disable-breakpad`, `--disable-crashpad-for-testing`, `--no-pings`, `--disable-extensions`, `--disable-component-extensions-with-background-pages`, `--disable-default-apps`, `--disable-features=MediaRouter,DialMediaRouteProvider`) and `about:blank`, `betake-lab-proxy` refused 6 connections during a 6-second idle probe. Capturing Chrome NetLog (`--log-net-log` with `--net-log-capture-mode=IncludeSensitive`) identified three distinct sources:

| Host and port | NetLog request / method | Chromium feature | Flag that stopped it |
| --- | --- | --- | --- |
| `clients2.google.com:80` | `GET http://clients2.google.com/time/1/current?cup2key=...` | Network Time Tracker (`kNetworkTimeServiceQuerying`) | `NetworkTimeServiceQuerying` in `--disable-features` |
| `www.google.com:443` | Bare `CONNECT www.google.com:443` tunnels (no URL request, retried at +6 s) | Search Engine Preconnector (`PreconnectToSearch`, `SearchEnginePreconnect2`) | `PreconnectToSearch,SearchEnginePreconnect2` in `--disable-features` |
| `www.google.com:443` | `GET https://www.google.com/async/folae?async=_fmt:pb&udm=50&client_locale=en-US&client_country=ZZ` (2 attempts) | Omnibox AI Mode Eligibility (`AimEligibilityService`, `kAimEnabled`) | `AimEnabled` in `--disable-features` |

Disabling `AimServerEligibilityEnabled` alone still left 2 `www.google.com:443` requests; disabling `AimEnabled` eliminated all of them.

### After tuning (60 idle seconds, macOS and Linux)

With `--disable-features=MediaRouter,DialMediaRouteProvider,NetworkTimeServiceQuerying,PreconnectToSearch,SearchEnginePreconnect2,AimEnabled` and `about:blank`, running Chrome inside the minimal sandbox against `betake-lab-proxy` for 60 idle seconds produced:

- **macOS (Seatbelt + `betake-lab-proxy`):** `0` proxy refusals, `0` NetLog URL requests or proxy tunnels, and browser alive after 60 s (`Browser.getVersion` returned `Chrome/158.0.8127.88` before `Browser.close`).
- **Linux `aarch64` (bubblewrap + seccomp + `betake-lab-init` + `betake-lab-proxy`):** `0` proxy requests during the 60-second idle wait on `about:blank`.

### End-to-end verification in Rust (macOS)

`crates/betake-chrome-adapter/tests/sandbox_macos.rs` runs the real `betake-chrome-adapter` binary inside `betake_sandbox::macos::LabSandbox::with_chrome_services()` against a real `betake-lab-proxy` allowing only the test's loopback fixture origin. It verifies:

- zero proxy refusals during quiet startup;
- loading the loopback fixture through `betake-lab-proxy` and decoding the captured PNG screenshot via `betake-image` (`decode_rgb`), checking dimensions, multiple distinct colours, exact `#1e3a8a` background pixels, and `#ef4444` and `#22c55e` foreground pixels;
- loading a second fixture page with `<img src="http://blocked.example/pixel.png">` and observing `blocked.example:80` recorded in `betake-lab-proxy` refusals;
- clean adapter exit with no lingering Chrome processes.

## Linux (Oracle Linux `aarch64`): verified findings

Verified on Oracle Linux `aarch64` with pinned Chrome for Testing `158.0.8127.88` inside `betake-sandbox::linux` (bubblewrap + seccomp + `betake-lab-init` relay on `127.0.0.1:3128` -> `/run/proxy.sock` -> `betake-lab-proxy`):

1. **Zero sandbox or seccomp changes needed:** `crates/betake-sandbox/src/linux.rs` and its seccomp filter required no changes at all.
2. **Root cause of initial network service crash:** With `--disable-crashpad-for-testing` present, Chrome's network service crashed repeatedly with `Crashing due to FD ownership violation:`. A 19-flag isolation run proved `--disable-crashpad-for-testing` was the sole trigger. Omitting it on Linux eliminated the crash completely.
3. **Chrome keeps its own sandbox on Linux:** With `--disable-crashpad-for-testing` omitted, Chrome `158.0.8127.88` worked **both with Chrome's own sandbox enabled (`EngineSandbox::Enabled`) and with `--no-sandbox` (`EngineSandbox::Disabled`)**. Keeping Chrome's own sandbox enabled (`EngineSandbox::Enabled`) is therefore the default on Linux.
4. **End-to-end page load, blocking, screenshot, and idle quietness:**
   - Loaded a loopback fixture through `betake-lab-init` (`127.0.0.1:3128`) -> `/run/proxy.sock` -> `betake-lab-proxy`.
   - Blocked `blocked.example:80` at `betake-lab-proxy`.
   - Captured a `780x437` (`8,146` byte) PNG screenshot.
   - Sent `0` proxy requests during a 60-second idle wait on `about:blank`.
