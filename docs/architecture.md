# Architecture boundary

## Purpose

`live-web` gives local agents compact browser commands while one headed Camoufox process keeps authenticated state available for human takeover.

This document separates responsibilities. It intentionally leaves implementation details open until a task needs them.

## Responsibilities in this repository

The implementation has seven conceptual parts.

1. The browser owner launches and recovers the persistent Camoufox context. It owns pages, profiles, popup attribution, and browser events, including the lifecycle signal for an externally closed page.
2. Browser observation adapters capture ordered neutral nodes and frame parts, addressability, opaque exact targets, and closed failure categories. For bounded semantic finds, the engine supplies an internal collection cap. An adapter may stop after that many addressable candidates while retaining every candidate observed through the stop, including targetless candidates. Camoufox and in-memory adapters implement this contract. They do not render public text, filter targetless find rows, mint refs, apply public presentation bounds, or emit protocol errors.
3. One observation engine renders snapshots, filters interactive and targetless find output, applies snapshot and public find bounds, reserves and publishes refs, resolves exact targets, and invalidates refs. Diagnostic capture uses this engine without creating another ref table.
4. The broker applies workspace ownership, takeover epochs, lifecycle gates, command ordering, visible-input serialization, input execution, and browser recovery. It reconciles external page closure with tab state and ref invalidation.
5. The local transport accepts authenticated clients through a private Unix socket.
6. The `live-web` CLI maps compact commands to broker requests and returns bounded plain-text or JSON output. One command registry drives argument validation, observation or action classification, CLI help, and the generated command reference consumed by Pi.
7. The operational journal stores typed, sanitized broker events and answers scope-checked history queries. It is diagnostic history, not an authority for restoring broker or browser state. A separate private capture directory holds short-lived failed-operation artifacts; the journal records only capture metadata and opaque IDs.

The repository also owns tests for these contracts and attribution for adapted upstream code.

## Responsibilities in `nix-hosts`

`nix-hosts` installs a pinned build and supplies machine paths. Its Pi code owns the `/live-web` user interface, skill policy, worker capability grants, and parent or worker credentials.

Pi integration may administer the broker through its public protocol. It must not become a second browser authority or duplicate broker state.

## Runtime boundary

Runtime files do not belong in either Git repository or in immutable Nix store paths.

- `LIVE_WEB_RUNTIME_DIR` holds the profile authority record. The deployment supplies the socket path separately through `LIVE_WEB_SOCKET_PATH`.
- `LIVE_WEB_DATA_DIR` holds the persistent browser profile, stable identity, authority verifiers, and the private operational journal directory.
- `LIVE_WEB_CAMOUFOX_BROWSER_DIR` names the browser directory or Camoufox-managed browser cache.
- `LIVE_WEB_CAMOUFOX_ADDON_PATH` optionally names a deployment-provided extracted addon directory. When set, launch uses that addon and excludes Camoufox's downloadable default.
- `LIVE_WEB_CREDENTIAL_PATH` names the administrator credential file created by setup.

Deployments choose the concrete paths. Immutable browser and addon files may live in a package store; profiles, credentials, sockets, journals, and captures must remain writable and private. `live-web admin setup` creates or verifies their contents. `nix-hosts` declares the environment and supervises `live-web-broker` through the executable boundary. That supervisor entry point and `live-web admin broker serve` call the same installation service operation.

## Settled constraints

- One broker owns one headed persistent Camoufox context.
- Independent Playwright clients do not attach to that context.
- Workspaces own tab sets, not browser processes.
- The broker enforces ownership and stale-action rejection.
- One observation engine is the sole public ref authority. Adapters retain exact browser targets without DOM markers or semantic rebinding.
- The model uses the CLI and an on-demand skill rather than a browser tool schema.
- Protocol messages use one framed strict UTF-8 JSON object with explicit version negotiation and typed errors. The contract lives in [Protocol v1](protocol.md).
- The browser engine may reduce some automation signals but cannot promise invisibility.
- V1 includes a durable SQLite operational journal with typed sanitized events, scoped queries, fixed retention, and fail-closed storage validation. Runtime journal data never belongs in Git or release artifacts.

## Choices still open

Do not encode these in the repository layout before the relevant task settles them:

- process supervision mechanism
- browser artifact upgrade flow after the pinned MVP build
- manual-input detection beyond explicit takeover
- the final split between adapted upstream modules and local implementations
- event delivery
- advanced scheduling and target pacing
- cookie import and destructive identity reset
- an independent confirmation authority

## Integration contract

The first stable boundary between repositories should contain only:

- the `live-web` client and administration executable
- the `live-web-broker` supervisor entry point, equivalent to `live-web admin broker serve`
- the broker socket contract and typed errors
- generated command-reference output
- user-only administration operations needed by the Pi extension

Version that boundary before `nix-hosts` pins the package. Develop against a local source override, then replace it with a commit or release pin.

## MVP rule

V1 contains only the complete agent workflow defined in [Accepted decisions](decisions.md). A capability without a current consumer or reproduced failure stays in the post-v1 tracker under GitHub issue #52. Existing reserved protocol fields and fixtures do not require their planned features to ship in the MVP.
