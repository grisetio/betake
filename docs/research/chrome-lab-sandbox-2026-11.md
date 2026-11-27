# Chrome for Testing inside the lab sandbox

Date: 2026-11-27. Evidence, not requirements.

Issue: [#661](https://github.com/grisetio/betake/issues/661) (part of `#544` and `#552`).

Status of platforms in this report: macOS (Apple silicon) is complete and verified. Linux (oracle, aarch64) is pending while oracle finishes `tier1`.

## Questions

1. What is the minimal macOS Seatbelt profile (Mach services, Mach registrations, filesystem paths, and socket rules) that lets pinned Chrome for Testing load a loopback page through `betake-lab-proxy` and capture a non-blank screenshot?
2. Why can none of the added macOS system services carry network traffic for its caller?
3. Does Chrome require `--no-sandbox` inside our macOS Seatbelt profile, and how does it fail without it?
4. What exact launch flags does Chrome need, and what does `betake-lab-proxy` see during 60 idle seconds on `about:blank`?
5. On Linux aarch64 inside bubblewrap and the seccomp filter, does Chrome keep its own sandbox? (Pending oracle.)

## Answers (macOS)

1. Beyond the existing base Seatbelt profile in `crates/betake-sandbox`, Chrome needs:
   - two system `mach-lookup` services: `com.apple.coreservices.launchservicesd` and `com.apple.windowserver.active`;
   - one Chrome-private Mach prefix for both `mach-register` and `mach-lookup`: `com.google.chrome.for.testing.MachPortRendezvousServer.`;
   - one scratch-scoped Unix socket bind rule: `(allow network-bind (local unix-socket (subpath "<scratch>")))`, with `TMPDIR` set inside `scratch`.
   No additional host filesystem paths, IOKit user clients, POSIX shared memory rules, `process-info*`, or font services are needed.
2. Neither `com.apple.coreservices.launchservicesd` nor `com.apple.windowserver.active` provides a network client API, and both leave every level-1 containment probe (`betake-sandbox-probe`) denied. With `com.apple.lsd.*`, `lsopen`, `com.apple.coreservices.appleevents`, and `com.apple.tccd.system` all denied, LaunchServices URL/app opening fails with `kLSExecutableIncorrectFormat` (`-10661`) or `kLSNoExecutableErr` (`-10827`), DNS resolution fails, and CoreGraphics screen capture and event injection preflight checks return `False`.
3. Yes. macOS Seatbelt does not allow a sandboxed process to apply a nested Seatbelt profile (`sandbox_apply` fails with `Operation not permitted`). Without `--no-sandbox`, Chrome fails under both an all-allow Seatbelt profile (helper sandbox initialization fails with `Operation not permitted`, killing the network and GPU helpers) and the lab profile (`SIGTRAP`, signal 5, before `Browser.getVersion`).
4. With `--headless=new`, `--proxy-server=http://127.0.0.1:<port>`, `--proxy-bypass-list=<-loopback>`, `--host-resolver-rules=MAP * ~NOTFOUND, EXCLUDE 127.0.0.1`, `--no-sandbox`, `about:blank`, and six disabled features (`MediaRouter,DialMediaRouteProvider,NetworkTimeServiceQuerying,PreconnectToSearch,SearchEnginePreconnect2,AimEnabled`), `betake-lab-proxy` and Chrome NetLog recorded **0 requests** across 60 idle seconds on `about:blank`.
5. Linux (oracle, aarch64) results are pending; see [Linux (oracle, aarch64): pending](#linux-oracle-aarch64-pending).

## Conditions

| Component | Identifier |
| --- | --- |
| Host | macOS 26.5 (build `25F71`), Apple silicon (`arm64`) |
| Chrome for Testing | `158.0.8127.88` (`engine/chrome/pin.json`), revision `@0cefb18236a23db1ebb6b2bc040fbbaf8cbe759e` |
| Sandbox launcher | `/usr/bin/sandbox-exec` via `crates/betake-sandbox` |
| Forward proxy | `betake-lab-proxy` (`crates/betake-lab-proxy`) |
| Fixture | Loopback HTTP page with `#1e3a8a` background, `#ef4444` box, `#22c55e` border, and system-font text |

## macOS: minimal Seatbelt profile

### Discovery and leave-one-out ablation

Starting from the base profile in `crates/betake-sandbox/src/macos/profile.rs`, we first enabled broad non-network Seatbelt operations (`mach-lookup`, `mach-register`, `mach-task-name`, `iokit-open`, `ipc-posix-shm*`, `process-info*`, `sysctl-write`, `/Library/Preferences`, `/private/etc`, `/dev`, `DARWIN_USER_TEMP_DIR`, and Unix sockets), verified Chrome rendered the fixture with exact expected RGB pixels, and ran leave-one-out ablation on each broad rule.

Only three capabilities proved necessary: `mach-lookup`, `mach-register`, and a writable directory plus Unix socket bind for Chrome's `ProcessSingleton`.

We then collected every `mach-lookup` and `mach-register` denial from the macOS unified log (`/usr/bin/log stream`) while excluding network and relay services, narrowed `mach-register` to Chrome's own rendezvous prefix, and ran leave-one-out minimization across the 10 remaining `mach-lookup` services until removing any single entry caused Chrome to abort.

### Added Mach services and security review

| Rule | Purpose | Failure when omitted | Why it cannot carry network traffic |
| --- | --- | --- | --- |
| `(allow mach-lookup (global-name "com.apple.coreservices.launchservicesd"))` | CoreApplicationServices (CAS) daemon. AppKit and HIServices call `_RegisterApplication()` during startup to obtain an Application Serial Number (ASN) for `Google Chrome for Testing.app`, even under `--headless=new`. | Chrome aborts immediately with `SIGABRT` (`-6`) and logs `_RegisterApplication(), unable to get application ASN from launchservicesd, and this application requires an ASN, so aborting.` | On macOS 26.5, `launchservicesd` manages ASN registration and checks callers with `_sandbox_check_by_audit_token`; it has no network client API. URL binding and app launching live in `com.apple.lsd.*` (`com.apple.lsd.mapdb`, `com.apple.lsd.open`, `com.apple.lsd.openurl`, `com.apple.lsd.modifydb`), `com.apple.coreservices.quarantine-resolver`, and Seatbelt `lsopen`, all of which stay denied. Probed inside the profile: `/usr/bin/open -g http://127.0.0.1:9/` and direct `LSOpenCFURLRef` fail with `kLSExecutableIncorrectFormat` (`-10661`), `/usr/bin/open -g -b com.apple.Safari ...` fails in `LSCopyApplicationURLsForBundleIdentifier()`, and `/usr/bin/open -g -a ...` fails with `kLSNoExecutableErr` (`-10827`). |
| `(allow mach-lookup (global-name "com.apple.windowserver.active"))` | SkyLight / WindowServer local display compositor. Chrome's Cocoa and CoreGraphics startup initializes a main connection (`CGSMainConnectionID`). | Chrome aborts immediately with `SIGABRT` (`-6`) during startup. | WindowServer is a local display compositor with no network client API. With `com.apple.tccd.system` denied, `CGPreflightScreenCaptureAccess()`, `CGPreflightPostEventAccess()`, and `CGPreflightListenEventAccess()` all return `False` inside the sandbox. Note: this means even `--headless=new` requires `com.apple.windowserver.active`, earlier than the design-sessions widening anticipated in [lab.md](../decisions/lab.md). |
| `(allow mach-register (global-name-prefix "com.google.chrome.for.testing.MachPortRendezvousServer."))` and matching `mach-lookup` prefix | Chrome's own browser-to-helper Mach port rendezvous (`base/apple/mach_port_rendezvous_mac.cc`), suffixed with the browser PID. | Browser aborts with `SIGTRAP` (`-5`) and logs `FATAL:base/apple/mach_port_rendezvous_mac.cc:159] Check failed: kr == KERN_SUCCESS. bootstrap_check_in com.google.chrome.for.testing.MachPortRendezvousServer.<pid>: Permission denied (1100)`. | Scoped strictly to Chrome's own per-PID rendezvous namespace; reaches no system daemon. |

Every known network, resolver, certificate, clipboard, and cross-application relay service remains denied and refused by `MachService::reviewed`: `com.apple.mDNSResponder`, `com.apple.dnssd.*`, `com.apple.nsurlsessiond`, `com.apple.networkd*`, `com.apple.SystemConfiguration.*`, `com.apple.trustd*`, `com.apple.ocspd`, `com.apple.lsd.*`, `com.apple.coreservices.appleevents`, `com.apple.pasteboard.*`, and `com.apple.tccd.*`.

Running the full level-1 probe suite (`crates/betake-sandbox-probe/tests/macos.rs`) with `LabSandbox::with_chrome_services()` enabled confirms that only the configured loopback proxy port and the scratch directory are reachable. Non-proxy loopback TCP, IPv6 proxy port, reserved IP (`192.0.2.1`), UDP, ICMP, TCP listen, outside Unix sockets, C-library `getaddrinfo`, `/usr/bin/dscacheutil`, home-directory listing and reads, outside reads and writes, and outside exec all fail or return `EPERM`.

### Filesystem paths and scratch Unix socket

No host filesystem paths were added beyond the existing base profile (`/System/Library`, `/usr/lib`, `/usr/share`, `/Library/Fonts`, `/private/var/db/timezone`, `engine_directory`, `readable`, `scratch`, `/dev/null`, `/dev/urandom`).

Two runtime details mattered:

1. **Why `/var/folders/.../T` is not needed:** When `mach-lookup` was wide open during early tests, `confstr(_CS_DARWIN_USER_TEMP_DIR)` contacted `com.apple.bsd.dirhelper` and directed Chrome's `ProcessSingleton` to `/private/var/folders/.../T`, causing `Failed to create socket directory`. Once `com.apple.bsd.dirhelper` remained denied in the minimal profile, `NSTemporaryDirectory()` fell back to `TMPDIR`. Setting `TMPDIR` inside `scratch` keeps all temporary files and the `ProcessSingleton` socket inside `scratch`. When `TMPDIR` is unset inside the minimal profile, `ProcessSingleton` falls back to `/private/tmp` and fails with `Failed to create socket directory`.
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

With `--no-sandbox`, Chrome starts cleanly under the minimal profile and serves CDP over the pipe.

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
--disable-crashpad-for-testing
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
--use-mock-keychain                  (macOS)
--disable-frame-rate-limit           (macOS)
--no-sandbox                         (macOS; Linux TBD on oracle)
about:blank
```

Notable empirical findings on flags:

- **`EXCLUDE 127.0.0.1` in `--host-resolver-rules`:** Passing bare `MAP * ~NOTFOUND` (without `EXCLUDE 127.0.0.1`) caused Chrome to fail connecting to `--proxy-server=http://127.0.0.1:<port>` with `net::ERR_PROXY_CONNECTION_FAILED`. Excluding only `127.0.0.1` (and not `localhost` or `::1`) lets Chrome connect to the local proxy while `--proxy-bypass-list=<-loopback>` routes all loopback page traffic (including `127.0.0.1`, `localhost`, and `[::1]`) through `betake-lab-proxy`.
- **Trailing `about:blank`:** Omitting `about:blank` causes `--headless=new` to load `chrome://newtab`, which immediately fires three HTTPS requests to `www.google.com:443` (`/async/ddljson?async=ntp:2,anim:1`, `/complete/s?client=chrome-omni...`, and `/async/newtab_ogb?hl=en-US&async=abp:1,fixed:0`).
- **Environment:** `HOME` and `TMPDIR` must point into `scratch`, and the working directory should be `scratch` so `/bin/sh` and Chrome never trigger `getcwd` denials on host paths.

## 60-second idle observation on `about:blank` through `betake-lab-proxy`

### Before feature tuning

With the baseline privacy and quiet flags (`--disable-background-networking`, `--disable-component-update`, `--disable-sync`, `--disable-domain-reliability`, `--disable-breakpad`, `--disable-crashpad-for-testing`, `--no-pings`, `--disable-extensions`, `--disable-component-extensions-with-background-pages`, `--disable-default-apps`, `--disable-features=MediaRouter,DialMediaRouteProvider`) and `about:blank`, `betake-lab-proxy` refused 6 connections during a 6-second idle probe. Capturing Chrome NetLog (`--log-net-log` with `--net-log-capture-mode=IncludeSensitive`) identified three distinct sources:

| Host and port | NetLog request / method | Chromium feature | Flag that stopped it |
| --- | --- | --- | --- |
| `clients2.google.com:80` | `GET http://clients2.google.com/time/1/current?cup2key=...` | Network Time Tracker (`kNetworkTimeServiceQuerying`) | `NetworkTimeServiceQuerying` in `--disable-features` |
| `www.google.com:443` | Bare `CONNECT www.google.com:443` tunnels (no URL request, retried at +6 s) | Search Engine Preconnector (`PreconnectToSearch`, `SearchEnginePreconnect2`) | `PreconnectToSearch,SearchEnginePreconnect2` in `--disable-features` |
| `www.google.com:443` | `GET https://www.google.com/async/folae?async=_fmt:pb&udm=50&client_locale=en-US&client_country=ZZ` (2 attempts) | Omnibox AI Mode Eligibility (`AimEligibilityService`, `kAimEnabled`) | `AimEnabled` in `--disable-features` |

Disabling `AimServerEligibilityEnabled` alone still left 2 `www.google.com:443` requests; disabling `AimEnabled` eliminated all of them.

### After tuning (60 idle seconds)

With `--disable-features=MediaRouter,DialMediaRouteProvider,NetworkTimeServiceQuerying,PreconnectToSearch,SearchEnginePreconnect2,AimEnabled` and `about:blank`, running Chrome inside the minimal macOS Seatbelt profile against `betake-lab-proxy` (configured with only a dummy target `http://127.0.0.1:9` so any connection to any other host or port is refused and logged) for 60 idle seconds produced:

- **Proxy refusals:** `0`
- **NetLog URL requests and proxy tunnels:** `0`
- **Browser alive after 60 s:** verified via `Browser.getVersion` (`Chrome/158.0.8127.88`) before `Browser.close`.

### End-to-end verification in Rust

`crates/betake-chrome-adapter/tests/sandbox_macos.rs` runs the real `betake-chrome-adapter` binary inside `betake_sandbox::macos::LabSandbox::with_chrome_services()` against a real `betake-lab-proxy` allowing only the test's loopback fixture origin. It verifies:

- zero proxy refusals during quiet startup;
- loading the loopback fixture through `betake-lab-proxy` and decoding the captured PNG screenshot via `betake-image` (`decode_rgb`), checking dimensions, multiple distinct colours, exact `#1e3a8a` background pixels, and `#ef4444` and `#22c55e` foreground pixels;
- loading a second fixture page with `<img src="http://blocked.example/pixel.png">` and observing `blocked.example:80` recorded in `betake-lab-proxy` refusals;
- clean adapter exit with no lingering Chrome processes.

## Linux (oracle, aarch64): pending

This section is intentionally left to be completed on oracle (aarch64) once `tier1` is idle. Items to measure and record here:

1. Run pinned Chrome for Testing (`158.0.8127.88`, `linux-arm64`) inside `betake-sandbox::linux::LabSandbox` (bubblewrap + seccomp + `betake-lab-init` relay on `127.0.0.1:3128`) against `betake-lab-proxy`.
2. Determine empirically whether Chrome keeps its own sandbox inside bubblewrap (`EngineSandbox::Enabled`) or requires `--no-sandbox` (`EngineSandbox::Disabled`), recording the exact failure if any.
3. Verify any Linux-specific mounts (`/dev/shm`, fonts, `/nix/store` closure) and seccomp allowances needed to load the loopback fixture and capture a non-blank screenshot.
4. Run 60 idle seconds on `about:blank` through `betake-lab-proxy` on Linux and record any hosts observed.
5. Land any Linux adjustments and a Linux sandboxed Chrome test beside `crates/betake-chrome-adapter/tests/sandbox_macos.rs`.
