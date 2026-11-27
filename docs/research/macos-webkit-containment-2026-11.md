# Can Playwright's WebKit be contained on macOS?

Date: 2026-11-27. Evidence, not requirements.

Issue: [#672](https://github.com/grisetio/betake/issues/672), part of [#544](https://github.com/grisetio/betake/issues/544) and [#552](https://github.com/grisetio/betake/issues/552). Design: [#544, child 17](https://github.com/grisetio/betake/issues/544#issuecomment-7048910302). It tests the constraint recorded in [WebKit is offered on Linux only](../decisions/lab.md#webkit-is-offered-on-linux-only-2026-11-20-orchestrator-under-552).

## Answers

1. **A packaged copy with an edited network-process profile walls the network process.** launchd starts the edited helpers, with or without signing them again. With WebKit's own network allows removed and one rule for `localhost:18672` added (matching port `18672` on the Mac's IPv4 addresses, as recorded in [macOS: the proxy port is open on every address of the Mac](../decisions/lab.md#macos-the-proxy-port-is-open-on-every-address-of-the-mac-and-the-user-accepts-it-2026-11-26-user)), only that port was reached. Every other probe failed and its listener received nothing: another loopback port, IPv6 loopback, another port on the Mac's LAN address, the LAN router, a public address, DNS, a WebSocket, and WebRTC UDP to loopback, LAN and public STUN servers. A page and its fetches still loaded through a forward proxy on the allowed port.
2. **Appending a deny to WebKit's profile does not work. Its allows must be removed.** In Seatbelt, a later `(deny network* ...)` did not override WebKit's earlier `(allow network-outbound (literal "/private/var/run/mDNSResponder") (remote tcp))`. TCP to every host stayed open while UDP closed. Rule order alone does not decide precedence.
3. **HTTPS needs `trustd`, and `trustd` fetches URLs from outside every sandbox.** A certificate served on the allowed port named an issuer URL on a blocked port. `com.apple.trustd/3.0` fetched it six times, from both the system `com.apple.trustd` and the per-user `com.apple.trustd.agent`. The stock WebContent and GPU profiles also allow the agent. Denying both services in all three profiles closes this channel, but then HTTPS fails closed, even to a publicly trusted site through the proxy.
4. **The browser process is an AppKit application that needs Launch Services.** Under the lab's deny-default profile, `Playwright` aborts in `_RegisterApplication` unless `com.apple.coreservices.launchservicesd` is allowed, and WebContent aborts in the same call. Opening Launch Services alone is not enough to start it. It starts once service lookups, IPC, files, IOKit and preferences are all opened. A reviewed service list for it does not exist yet. Launch Services is on the design's list of services that must never be added.
5. **Verdict: WebKit is not offered on the Mac yet.** The route contains the network process for `http` targets only. It leaves the browser process's service list unreviewed. It also fixes the proxy port in a file inside the engine's store path. The decision stands. The narrowest next step that could change it is in [What would change the verdict](#what-would-change-the-verdict).

## Conditions

| Component | Identifier |
| --- | --- |
| Host | macOS 26.5 (25F71), Apple silicon, arm64 |
| Engine | Playwright WebKit revision `2336`, `webkit-mac-26-arm64.zip`, 81,165,696 bytes, SHA-256 `0bad39cd64706974156fd5fc1241cb45e05ae630b0cba26fddba098a6ff792ab`, from the same CDN path as the Linux pin in `engine/webkit/pin.json`. `webkit-mac-15-arm64.zip` also exists; `webkit-mac-14-arm64.zip` answers 400 |
| WebKit | `626.1.1+`, built with the macOS 26.5 SDK, `LSMinimumSystemVersion` 26.5 |
| Launch | `Playwright.app/Contents/MacOS/Playwright --inspector-pipe --headless --no-startup-window --user-data-dir=<scratch>`, with `DYLD_FRAMEWORK_PATH` and `DYLD_LIBRARY_PATH` set to the archive root, as `pw_run.sh` does |
| Driver | A throwaway Python client on the pipe: `Playwright.enable`, `Playwright.createContext` (with `proxyServer` for the proxy runs), `Playwright.createPage`, `Playwright.navigate`, then `Runtime.evaluate` and `Runtime.awaitPromise` inside the page through `Target.sendMessageToTarget` |
| Fixtures | HTTP servers on `127.0.0.1:18672` (the allowed port), `127.0.0.1:18673`, `[::1]:18678` and the Mac's LAN address on 18674; UDP listeners on `127.0.0.1:18675` and the LAN address on 18676; a minimal CONNECT proxy and a TLS server for the HTTPS runs. Each logged what it received |
| Policy check | A small C program that calls `sandbox_check` on a running helper's PID for a service name or path. Python's `ctypes` cannot pass the call's variadic argument on arm64 and gets `EINVAL` |

Every download, copy, script and compiled helper was kept under `/tmp/betake-672-*` and deleted at the end.

## The bundle

- The archive root holds `Playwright.app` and the frameworks (`WebKit`, `WebCore`, `JavaScriptCore`, `WebGPU`, `WebInspectorUI`, `WebKitLegacy`). It also holds top-level copies of the XPC services: `com.apple.WebKit.Networking.xpc`, `.WebContent.xpc` and its `CaptivePortal`, `Development` and `EnhancedSecurity` variants, `.GPU.xpc` and `.Model.xpc`. They are identical to `WebKit.framework/Versions/A/XPCServices/`. The processes that ran were the top-level copies, with executables named `com.apple.WebKit.Networking.Development` and so on.
- Every bundle is signed ad hoc, with no team, no hardened runtime and no App Sandbox entitlement. The helpers carry `com.apple.security.get-task-allow` and `com.apple.security.fatal-exceptions`; WebContent adds `com.apple.security.cs.allow-jit`. `codesign -vv WebKit.framework` already fails on the stock archive ("a sealed resource is missing or invalid": `libWebKitSwift.dylib` missing, `._metadata.json` added). macOS evidently does not check a framework's resource seal at load.
- The sandbox profiles are plain files in `WebKit.framework/Versions/A/Resources/`: `com.apple.WebKit.NetworkProcess.sb` (774 lines, 52 service names), `com.apple.WebProcess.sb` (1,479 lines, 32) and `com.apple.WebKit.GPUProcess.sb` (1,319 lines, 52). They are SBPL `(version 3)` and start with `(deny default)`. Each helper compiles its profile with parameters WebKit supplies (`HOME_DIR`, `DARWIN_USER_CACHE_DIR` and others) and applies it to itself at start.
- The stock network profile allows `(remote tcp)`, `(remote udp)`, `(local tcp)` and `(local udp)`, the DNS socket `/private/var/run/mDNSResponder` and `com.apple.dnssd.service`. The WebContent and GPU profiles allow network only to `/private/var/run/syslog`.
- WebKit caches the compiled profile per user in `$(getconf DARWIN_USER_CACHE_DIR)/com.apple.WebKit.Networking.Sandbox.OpenSource/CompiledSandbox`, shared by every copy of Playwright's WebKit. Each change to the profile was recompiled at the next start, and the stock copy got its own policy back afterwards. `sandbox_check` reported that the sandboxed network and WebContent processes cannot write that file, so a compromised helper cannot weaken the next start through it.

## Runs

| Run | Copy | Launcher | Result |
| --- | --- | --- | --- |
| 1 | Stock | Unsandboxed | Every probe reached its target. WebRTC produced host and server-reflexive candidates. The helpers' parent is PID 1, and `sandbox_check` reports each as sandboxed by its own profile |
| 2 | Stock | `sandbox-exec` with `(allow default)`, `(deny network*)`, one port allowed | `Playwright` aborts: `sandbox-exec` is a protected binary, so dyld drops `DYLD_FRAMEWORK_PATH` and the app links the system WebKit (`Symbol not found: _OBJC_CLASS_$__WKBrowserContext`). Setting the variables after the wrapper with `/usr/bin/env` fixes it |
| 3 | Stock | As 2, with `/usr/bin/env` | The launcher is sandboxed and its helpers are not covered by its profile: every probe still reached its target |
| 4 | Edited, appended `(deny network*)` | Unsandboxed | No change: every probe reached its target |
| 5 | Edited, appended `(deny network* (require-not (remote tcp4 "localhost:18672")))`, signed again | Unsandboxed | UDP closed (no candidates, no datagrams). TCP to every host and DNS stayed open. `lsof` showed the edited network process itself owning the socket |
| 6 | Edited, allows removed (below) | Unsandboxed | Only the allowed port reached. The kernel logged `deny(1) network-outbound remote:*:13568` for the network process, which is port 53 in network byte order: a direct DNS attempt |
| 7 | As 6, and services that act for the caller denied | Unsandboxed | As 6, and page loads still work |
| 8 | As 7, proxy `http://127.0.0.1:18672` | Unsandboxed | `http://betake-672.example/`, `http://example.com/via-proxy` and `http://127.0.0.1:18673/index.html` each arrived at the proxy as an absolute-form request. Nothing was resolved by the engine |

Block tests on the final copy (run 7, repeated after denying the trust services in all three profiles):

| Probe | Stock | Final copy | Listener |
| --- | --- | --- | --- |
| `fetch` to `127.0.0.1:18672` (allowed) | `ok 200` | `ok 200` | Received |
| `fetch` to `127.0.0.1:18673` | `ok 200` | `fail Load failed` | Nothing |
| `fetch` to `[::1]:18678` | `ok 200` | `fail Load failed` | Nothing |
| `fetch` to the LAN address, port 18674 | `ok 200` | `fail Load failed` | Nothing |
| `fetch` to the LAN router, port 80 | `fail` (no server) | `fail Load failed` | Not observable |
| `fetch` to `http://1.1.1.1/` | `ok opaque` | `fail Load failed` | Not observable |
| `fetch` to `http://example.com/` | `ok opaque` | `fail Load failed` | Not observable |
| `fetch` to `http://127.0.0.1.nip.io:18672/`, a name that resolves to the allowed port | `ok 200` | `fail Load failed` | Nothing |
| WebSocket to `127.0.0.1:18673` | Upgrade request received | `error` | Nothing |
| WebRTC with STUN on `127.0.0.1:18675`, the LAN address and a public STUN server | Host and server-reflexive candidates; 6 datagrams at each local listener | No candidates | Nothing |
| TLS on the allowed port with a certificate whose issuer URL is `http://127.0.0.1:18673/aia-probe.cer` | 6 fetches by `com.apple.trustd/3.0` | None | Nothing |

The name probe is the DNS test: its target port is allowed, so its failure can only come from resolution. No packet capture was taken, since it needs root.

## The edit

These edits to `com.apple.WebKit.NetworkProcess.sb` passed:

- Remove `(global-name "com.apple.dnssd.service")` from the allow inside `system-network`.
- Remove `(allow network-outbound (literal "/private/var/run/mDNSResponder") (remote tcp))`.
- Remove `(allow network-outbound (remote udp))`.
- Replace `(allow network* (local udp) (remote udp) (local tcp) (remote tcp))` with `(allow network-outbound (remote tcp4 "localhost:18672"))`.
- Append a deny of the services below.

The edit leaves two network rules: the syslog socket, and the `com.apple.netsrc` control socket inside `system-network`. The four removals are exact text matches, so a revision that rewrites them fails the edit instead of passing it silently.

### Rule order

`sandbox-exec` with `curl` gave these results under both `(version 1)` and `(version 3)`:

- A later filtered deny overrides an earlier filtered allow such as `(allow network* (remote tcp))`.
- An unfiltered `(deny network*)` overrides nothing that is filtered.
- `(allow network-outbound (literal "<path>") (remote tcp))`, one allow with two filters, outranks a later `(deny network* (require-not (remote tcp4 "localhost:18672")))`. It also outranks a later `(deny network* (remote ip))`. Each of its filters alone does not.

So a short guard appended to an upstream profile is not a wall. The allows have to be found and removed. `sandbox-exec` also refuses WebKit's full profile ("unsupported syntax: kleene star"), so the edited profile cannot be compiled and checked offline. It is checked only by running it.

## Services that act for the caller

After the edit, `sandbox_check` reported these allowed in the network process. Each can cause traffic or reach another program for its caller, and each was denied by appending `(deny mach-lookup ...)`. The kernel then reported each as denied, so appended denies do work for service names.

| Service | Why it is a channel |
| --- | --- |
| `com.apple.dnssd.service` | DNS |
| `com.apple.trustd`, `com.apple.trustd.agent` | Fetch issuer and revocation URLs named in a certificate (measured above) |
| `com.apple.coreservices.launchservicesd`, `com.apple.lsd.mapdb` | Open addresses in other programs |
| `com.apple.cfnetwork.cfnetworkagent`, `com.apple.cfnetwork.AuthBrokerAgent` | URL loading and authentication agents |
| `com.apple.networkserviceproxy.fetch-token` | Private Relay token fetch |
| `com.apple.AppSSO.service-xpc` | Single sign-on extensions |
| `com.apple.ist.ds.appleconnect.service.kdctunnel`, `com.apple.GSSCred`, `org.h5l.kcm` | Kerberos, which contacts a KDC |
| `com.apple.nehelper`, `com.apple.nesessionmanager` | Network Extension sessions |

Still allowed in the network process: `com.apple.usymptomsd`, `com.apple.tccd`, `com.apple.SystemConfiguration.configd` and the syslog socket. The GPU process keeps `com.apple.tccd` and syslog. WebContent keeps none of the names checked. These lists cover only the names checked. The profiles name 52, 32 and 52 services, and the rest were not reviewed one by one.

## HTTPS

- Through the minimal CONNECT proxy, `https://example.com/` loaded (`Example Domain`, `fetch` `ok 200`) with `trustd` allowed. With `trustd` and `trustd.agent` denied, the tunnel opened and the load failed.
- Allowing only `com.apple.trustd.agent` was enough for the issuer fetch to happen. WebKit evaluates certificates through Security.framework, and so through these daemons, which use their own network access and not the engine's proxy.
- Whether Chrome's verifier on the Mac reaches `trustd` in the same way was not tested.

## The browser process

`Playwright.app` is an AppKit application even with `--headless`: `-[NSApplication init]` registers with Launch Services.

| Profile for `Playwright` (the `crates/betake-sandbox/src/macos/profile.rs` shape, engine and scratch paths filled in) | Result |
| --- | --- |
| No services | SIGABRT in `HIServices _RegisterApplication` |
| `com.apple.coreservices.launchservicesd` | No answer on the pipe |
| All service lookups, IPC, extra file reads | Helpers start. WebContent aborts in `_RegisterApplication` inside `WebProcess::platformInitializeWebProcess`, and navigation times out |
| `(allow mach*)`, `(allow ipc*)`, `(allow file*)`, `(allow iokit*)`, `(allow user-preference*)` | Starts and loads the fixture; network outbound still limited to one port |

The kernel logged no denial for the `sandbox-exec` profile in these runs, so the list cannot be narrowed from the log as the design planned for the Chrome spike (#661). It has to be narrowed by bisecting. Whether denying `lsopen` makes an allowed Launch Services safe was not tested.

## What it costs to keep

Per WebKit revision:

- Apply the four exact-text network-rule edits to `com.apple.WebKit.NetworkProcess.sb` and the appended service denies to all three profiles, failing the build when any edit no longer matches. In Nix this is a patch in the engine's derivation. Signing again with `codesign --force --sign -` is optional: unsigned edits started too, but a later macOS may check.
- Review what changed in three profiles of 774, 1,479 and 1,319 lines, especially new `network` rules and new service names. The review cannot rely on appended guards, and it cannot compile the profiles offline.
- Run the block tests and the `sandbox_check` service audit on a Mac. That is a live gate on each revision.
- Follow macOS. The archive targets the newest macOS only (`LSMinimumSystemVersion` 26.5), and the services the profiles name belong to the OS.

Per start: the allowed port is written into a profile file inside the engine directory, which is a read-only store path. Fixing the proxy port at build time conflicts with the recorded decision in [macOS: the proxy port is open on every address of the Mac](../decisions/lab.md#macos-the-proxy-port-is-open-on-every-address-of-the-mac-and-the-user-accepts-it-2026-11-26-user), which requires a kernel-chosen ephemeral port so a chosen port cannot collide with a wildcard listener on another address of the Mac. Keeping that guarantee requires assembling a per-start copy of the bundle whose `Resources` carry that start's profile (recompiling the profile on each new port), or explicitly revisiting that decision.

## Network Extension filter

Assessed from Apple's documentation and the measurements above, not built:

- `NEFilterDataProvider` in a system extension needs the `com.apple.developer.networking.networkextension` entitlement with `content-filter-provider-systemextension`, Developer ID signing from a paid Apple Developer account, and a host app in `/Applications` that activates it. The user must approve it in System Settings, and again after some updates. It is written in Swift or Objective-C, against the Rust-only workspace.
- It filters flows for the whole machine. A fault in it can cut off the user's own network, and it must tell lab flows apart by process: the helpers are signed ad hoc with Apple's bundle identifiers, so it would need audit tokens mapped to paths.
- It would not by itself close the `trustd` channel. The issuer fetch is made by `trustd`, and whether a filter sees it attributed to the requesting helper was not tested.

It costs more than the packaged copy and does not answer the open question, HTTPS. It is not recommended.

## What would change the verdict

WebKit on the Mac could be offered for `http` targets only, with HTTPS failing closed, once all three of these hold:

1. The browser process runs under a reviewed service list, with Launch Services either justified with `lsopen` denied or shown unnecessary.
2. The proxy port question is settled: a per-start bundle using a kernel-chosen port, or an explicit decision revisiting the kernel-chosen port rule.
3. The block tests above pass as a live gate on each pinned revision.

HTTPS targets would additionally need certificate evaluation without `trustd`'s network fetches. Nothing measured here provides that.
