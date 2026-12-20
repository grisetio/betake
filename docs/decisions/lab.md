# Lab

How lab tabs are contained and driven, toward [Lab engines](direction.md#lab-engines-2026-11-15-2026-11-20-user) and [The lab network is default-deny](direction.md#the-lab-network-is-default-deny-2026-11-15-user). The proxy and both sandboxes (`crates/betake-sandbox` and `crates/betake-lab-init`) are built, and the broker starts them for lab open (`crates/betake-broker/src/lab.rs`). Most commands, Lighthouse, design sessions and WebKit are not yet built for lab tabs. Each entry not marked user was decided by the orchestrator under #552, on the user's delegation of 2026-11-20, from the design for #544.

## A lab target is an origin the user declared theirs (2026-11-20, orchestrator under #552)

Loopback on any port is the default set. The broker's environment can replace it with a list of origins, read once at start. Loopback is the user's machine, and reaching it shows the user's address to nobody. A listed public origin is the user's statement that the site is theirs. Every unlisted public host is refused, so [lab engines on public sites](direction.md#not-decided-2026-11-15-user) stays undecided. The list replaces the default instead of adding to it, so that a careful user can narrow loopback to one port.

Rejected:

- Loopback only, because the user's staging site is theirs too.
- All private addresses, because a router's admin page is not the user's site.
- A command, a request field or a file that changes the set at run time, because a page could talk an agent into using it.

## The target rule is enforced twice (2026-11-20, orchestrator under #552)

A gate in the broker refuses a commanded navigation to a non-target before any adapter hears of it. It exists for the agent: the refusal costs no page load and names what works. A forward proxy outside the sandbox decides every connection the engine opens. It exists for what the gate cannot see: redirects, subresources, workers, WebSockets and the browser's own traffic.

The proxy never ends TLS, so the engine checks the target's certificate itself, as a visitor's browser does. A development server with a private certificate authority therefore fails until trusting extra authorities is built, and that trust must also come from configuration.

What the operating system stops directly, such as UDP, leaves no record. "The result lists the blocked hosts" therefore means the hosts the proxy refused.

Rejected:

- Request interception in the adapter, because it trusts the engine and misses WebRTC, DNS and the browser's own traffic.
- A proxy that ends TLS, because the page would see another certificate.
- A list of hosts to block, because it is never complete.

## The proxy is its own process, with one upstream per connection (2026-11-20, orchestrator under #552)

The proxy parses bytes from an engine that may be compromised, and the broker holds the signed-in browser. A fault in the proxy must not be a fault in the broker.

Each connection from the engine gets one decision and one upstream for its whole life. Bytes that follow can only reach the host already admitted, which is what makes a small proxy airtight. The cost is one connection per plain HTTP request; HTTPS targets keep HTTP/2 inside their tunnel.

Rejected:

- A task inside the broker, for the reason above.
- A full HTTP proxy that reuses connections, because it puts more code in the one door, for speed only plain HTTP would notice.

## What the lab proxy can see (2026-11-25, 2026-11-26)

The proxy forwards one plain request per connection rather than checking each request on a kept-alive one, because browsers reuse a proxy connection across origins and one connection keeps one upstream. A name the user listed may resolve to a loopback, private or link-local address, because the user's own sites live there and the user's DNS answers for them.

The proxy never ends TLS, so it checks the name a ClientHello sends but cannot see the Host header inside the tunnel. A tunnel to a name must send that name, because a hello without one lets a shared endpoint choose its default virtual host. A tunnel to an address may send none, because TLS names only DNS hosts. A page can still name the admitted host in its hello and another virtual host on the same endpoint in its encrypted Host header. This risk is accepted, because closing it means terminating TLS with a certificate the lab engine trusts.

## The sandbox wraps the adapter and the engine, and the broker builds it (2026-11-20, orchestrator under #552)

An adapter cannot start outside the sandbox. Inside it the adapter needs no network and no files of the user, so an engine that takes over its adapter gains nothing.

Rejected: each adapter starting its own sandbox, because each could forget.

## Linux: namespaces and a socket-family filter (2026-11-20, orchestrator under #552)

The engine runs under bubblewrap in fresh namespaces, with a root that holds the engine's files and, read-only, what [The sandbox reads the Nix store and the adapter's directory](#the-sandbox-reads-the-nix-store-and-the-adapters-directory-2026-11-27-orchestrator-under-552) names, and nothing of the user's. Its network namespace has only its own loopback, so nothing depends on a rule that names what to block. A seccomp filter allows only a few socket families, because some families, such as the one that reaches a cloud server's hypervisor, are not confined by a network namespace.

Without unprivileged user namespaces there is no airtight route, and the lab is then unavailable rather than weaker.

Accepted risk: every mount is the object the check opened, not whatever its path names later, but what a directory holds can still change after the check. A directory under the shared temporary directory is therefore trusted to be the lab's own. The check refuses that directory itself and the socket directories the display server keeps in it, not another program's directory beside the lab's.

The shared temporary directory is /tmp, or the one TMPDIR names. All of /var is refused, its temporary directory included, because the rest of it holds daemons' state and sockets, and a list of its safe parts would never be complete.

Rejected:

- Landlock as the wall, because on the network it covers TCP and UDP ports only.
- Checking that every parent of a mount is private instead of pinning it, because the engine runs as the user, so ownership cannot tell its writes from the broker's.
- Clearing close-on-exec on the pinned descriptors, because every program the broker starts meanwhile, another lab included, would inherit them.
- A container runtime, because it needs a daemon and privileges for what one unprivileged tool does.

## macOS: Seatbelt through the system's sandbox command, failing closed (2026-11-20, orchestrator under #552)

The engine runs under a profile that denies by default and allows one port on the Mac's own addresses, because Seatbelt cannot name loopback alone, as the next entry records. Apple deprecated the command in 2017 and has shipped it since, and no supported replacement can say "one loopback port". If the command disappears, the lab is unavailable with one line. An engine never runs unsandboxed.

Rejected:

- Calling the sandbox interface from Rust, because it is a foreign call that needs unsafe code and carries the same deprecation.
- A Network Extension content filter. It is the right mechanism in the long term, but it is a signed system extension that needs Apple's entitlement, the user's approval in System Settings, and Swift.
- A packet-filter rule for a dedicated account, because it needs root and a second login session for windows, and still leaks names through the system resolver.
- A Linux virtual machine without a network card. It is airtight, but the Mac would then show Linux rendering, which defeats running Chrome on the Mac.

## macOS: the proxy port is open on every address of the Mac, and the user accepts it (2026-11-26, user)

An outside constraint, observed on macOS 26.5 (build 25F71) on Apple silicon. A Seatbelt network filter takes only "*" or "localhost" as its host. A numeric address such as 127.0.0.1, with or without "/32", fails to parse with "host must be * or localhost in network address". "localhost" matches every address the Mac holds, not loopback only. With outbound TCP allowed only to localhost on the proxy port, a connection to the Mac's LAN address on that port gets ECONNREFUSED from TCP instead of EPERM from the sandbox, and a listener bound to that address and port accepts it. Adding a filter on the local address changes nothing.

What the profile still denies was probed: no packet the engine sends leaves the Mac. Remote hosts, LAN peers, every other port on every address, UDP and name lookups all fail, the connections with EPERM. The one opening is a program on the Mac itself that listens on a non-loopback address of the Mac, on the proxy's exact port.

The user accepted this weaker guarantee on 2026-11-26, after a review by three reviewers, so the macOS sandbox starts without a further acceptance. The test that expects such a listener to be reached stays as a canary: if a macOS release denies it, the test fails, and this entry can narrow.

The proxy must take its port from the kernel by binding port 0 on 127.0.0.1, never a chosen port. On macOS 26.5 the kernel's pick skips every port that a TCP socket holds on any address, including 0.0.0.0 and dual-stack [::], with or without SO_REUSEADDR. An explicit bind to a chosen port succeeds next to a wildcard listener when SO_REUSEADDR is set, and Rust's standard library sets it. The port is therefore free on every address when the proxy takes it, and only a listener that binds it afterwards can be reached. The proxy cannot hold the port on every address, because another program of the same user can still bind the LAN address on that port with SO_REUSEADDR.

Rejected: refusing to start the macOS sandbox until the user accepts, because the user has accepted.

Not tried: a proxy on a Unix socket, which Seatbelt can name by path. It changes what #659 hands the engine, and whether Chrome on the Mac can use such a proxy is unverified.

## macOS: Chrome's reviewed Seatbelt service list and accepted risks (2026-11-27, user)

Evidence from macOS 26.5 on Apple silicon with the pinned Chrome for Testing 158.0.8127.88 ([chrome-lab-sandbox-2026-11.md](../research/chrome-lab-sandbox-2026-11.md)). To start and render pages inside Seatbelt without its own inner sandbox, Chrome requires three Mach openings beyond the empty-service profile, plus Unix-domain socket bind (`network-bind`) restricted to the lab scratch directory; outbound Unix-domain connects stay denied:

- "com.apple.coreservices.launchservicesd": Chrome aborts at startup without it. This reverses the earlier blanket rule that Launch Services is never added. On macOS 26.5, this daemon handles ASN registration, while URL binding and application launching go through "com.apple.lsd.*" and "lsopen", which stay denied. Probing "/usr/bin/open" against an outside loopback canary inside Seatbelt returned -10661 (kLSExecutableIncorrectFormat) with zero canary hits; remaining risk is exposing the daemon's Mach IPC surface and depending on future macOS releases keeping URL-open and app-launch dispatch behind "com.apple.lsd.*" and "lsopen".
- "com.apple.windowserver.active": Chrome requires it even in new headless mode, earlier than [design sessions](direction.md#design-sessions-2026-11-15-user). Because macOS attributes TCC grants to the responsible parent application, a compromised lab engine could inherit Screen Recording or Accessibility access if the responsible app holds those grants.
- "com.google.chrome.for.testing.MachPortRendezvousServer." lookup and registration prefix: Chrome uses it to pass Mojo endpoints between its browser and helper processes. The prefix covers every same-user Chrome for Testing instance rather than only the sandboxed process's own PID. A compromised sandboxed lab Chrome can look up or pre-claim another same-user Chrome for Testing instance's rendezvous name; denial of service is the expected effect on that instance, and that unsandboxed server's Mach message parsing is reachable.

The user accepted these three widenings and their residual risks on 2026-11-27. Other system services that reach the network or start external programs (such as DNS, Trustd, CFNetwork and NetworkExtension daemons) stay denied.

## Accepted risks of the macOS sandbox (2026-11-20, orchestrator under #552; 2026-11-27, user)

- Chrome runs with its own sandbox off, because a process under a restrictive Seatbelt profile cannot apply a second one (probed on 2026-11-20). Every Chrome process then shares our profile. It is tighter on files and network than Chrome's own, but it no longer separates the renderer from the browser process. A compromised renderer gains what the profile allows: the engine's files, the scratch directory and the targets. "Stock" in [Lab engines](direction.md#lab-engines-2026-11-15-2026-11-20-user) holds for the binary, not for its process isolation on the Mac.
- The sandbox is as tight as a reviewed list of system services. Sockets are closed by rule. Work that services outside the process tree do for the engine is limited to that list, which is reviewed and tested, not proven, and a system update can change what a service does. Services that reach the network or launch another program are never added, with the user-accepted Chrome exceptions recorded in [macOS: Chrome's reviewed Seatbelt service list and accepted risks](#macos-chromes-reviewed-seatbelt-service-list-and-accepted-risks-2026-11-27-user).
- Real windows for [design sessions](direction.md#design-sessions-2026-11-15-user) may need additional window-server or display services beyond "com.apple.windowserver.active"; any further widening must be recorded here.

## The sandbox reads the Nix store and the adapter's directory (2026-11-27, orchestrator under #552)

The adapter, the engine and the libraries they load live in the Nix store, and the broker does not know their closure, so the whole store is readable. On Linux the system directories are readable too, for the shell that starts Chrome and for hosts that are not NixOS. The adapter's own directory is readable because the broker finds it beside itself. Nothing in them is writable, and the store holds no secrets by Nix's design.

Accepted risk: a compromised engine can read every path in the store, including other users' build outputs.

Rejected: binding only the engine's closure, because a host configuration computes it at build time and would have to hand the broker a list it cannot check.

## The blocked list names everything the proxy refused, the engine's own traffic included (2026-11-27, orchestrator under #552)

The proxy cannot tell a page's request from the browser's update checks. A result therefore lists every host the proxy refused while the command ran. An agent may see Google's hosts there without the page asking for them.

Rejected: filtering known browser hosts, because the list would never be complete, and a page could hide behind it.

## A quiet lab engine stops (2026-11-27, orchestrator under #552)

The engine, its adapter and the proxy stop after a quiet period without a lab command, and the next lab open starts them again. An idle Chrome holds memory, and a running engine is an open door for as long as it runs. Stopping closes the lab tabs, and a command aimed at one says so in one line, naming lab open.

Rejected: keeping the engine until the broker stops, because a lab tab opened once would hold its processes for the rest of the broker's life.

## Accepted risks on both platforms (2026-11-20, orchestrator under #552)

- A kernel flaw can break either sandbox, and user namespaces add kernel attack surface of their own.
- The proxy is the one door. A flaw in how it admits a host is a hole, which is why it is small and tested directly.
- An admitted host is trusted completely. A page on a listed public origin sees the user's address, by the user's choice, and a TLS tunnel to an admitted host carries any bytes after a ClientHello that names it, so it reaches any virtual host that endpoint serves, as [What the lab proxy can see](#what-the-lab-proxy-can-see-2026-11-25-2026-11-26) records.
- Loopback on any port is admitted by default, so a lab page can reach every service on the user's loopback, and a local service that fetches addresses on request would relay for it. Narrowing the targets to named ports closes this.

## WebKit is offered on Linux only (2026-11-20, orchestrator under #552)

An outside constraint. On macOS, launchd starts WebKit's network, content and GPU processes, not the browser, so they do not inherit the launcher's profile. Denying those services stops WebKit from starting, and allowing them puts its network process outside the sandbox. "Whole process tree" in [The lab network is default-deny](direction.md#the-lab-network-is-default-deny-2026-11-15-user) cannot hold for it there. WebKit is absent on the Mac until a containment passes the same block tests as Chrome's.

On Linux it is the WPE port. It shows WebKit's layout and script engine, not Safari's text, form controls or media.

Rejected: WebKit on the Mac behind a proxy setting alone, because a proxy setting is a request to the engine, not a wall, and it does not cover WebRTC.

## The full Chrome binary in new headless mode, pinned in this repository (2026-11-20, orchestrator under #552)

The pin follows Stable. Chrome for Testing publishes a build for Linux on arm64, so both machines run the same stock version. What still differs is the platform: fonts, and software drawing on Linux.

Accepted risk: the archives carry no signature. The hash pins the bytes after the first fetch, and the publisher is not verified.

Rejected:

- The headless shell, because it is the older headless implementation and not what visitors run.
- A pin only in downstream host configuration, because the adapter could not then check the running browser against it.

## Each engine's capabilities are a table in the registry (2026-11-20, orchestrator under #552)

Help and the skill tell the agent what an engine can do before it calls, and the adapter's own declaration must equal the table.

Rejected: asking the broker when help is printed, because it costs a round trip, and help would fail when the broker is down.

## Lab adapters read pages with the code the Firefox extension injects (2026-11-20, orchestrator under #552)

A snapshot, a ref and a find then read the same on every engine, and a later comparison compares pages, not dialects.

Rejected: the accessibility tree of the Chrome DevTools Protocol, because it gives other roles and names, so the agent would read two dialects.

## Lighthouse runs as Node inside the sandbox, with its own Chrome (2026-11-20, orchestrator under #552)

Lighthouse's scores are defined by that program, so it is run, not rewritten. It starts its own short-lived Chrome from the same pinned build over a pipe, so no debugging port is opened.

Rejected:

- Google's hosted audit, because it sends the target to Google and cannot reach loopback.
- A rewrite, because its scores would not be Lighthouse's.
