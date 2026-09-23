# V1 MVP Pi scenario

Date: 2026-09-23

Ticket: [#49](https://github.com/iluvshiwoon/live-web/issues/49)

## Scope

One Pi parent launched two workers in the same parallel dispatch. The parent used only administrator commands. Each worker received a separate mode-`0600` workspace credential and used the installed `live-web` executable for every browser operation.

The run used one broker, one headed persistent Camoufox context, one profile, and one installation identity record. A controlled local fixture stored a nonsecret authentication-state cookie. The `alpha-worker` caller seeded that state and the `beta-worker` caller observed it as restored. This checks profile sharing without exposing a real account or relying on a third-party site.

Caller labels in this record are sanitized. Workspace IDs, tab IDs, refs, request IDs, credentials, profile contents, and captured page output are omitted.

## Versions

| Component | Version |
| --- | --- |
| Pi | 0.85.1 |
| Pi model | `openai-codex/gpt-5.6-sol`, high reasoning |
| `live-web` | 0.1.0 at `ddbdd6f409b958b082dcd9fe4f18a681ec3284b8` |
| Python | 3.12.14 |
| Camoufox package | 0.5.6 |
| Camoufox browser | 152.0.4-beta.30 |
| Playwright | 1.62.0 |
| Host | macOS 26.5, arm64 |

The workers invoked the installed development entry point at `.devenv/state/venv/bin/live-web`. They did not import broker or driver code.

## Flows

`alpha-worker` opened an authenticated fixture page, ran a research flow against a separate page, used broker refs, opened a popup, and read the popup through its inherited workspace ownership.

`beta-worker` opened the same authenticated fixture after `alpha-worker`, ran a separate framed-page research flow, and used its own tab and refs. Both workers overlapped during the research phase.

Both callers issued visible input concurrently. The fixture recorded this order:

```text
alpha:start
alpha:end
beta:start
beta:end
```

No input from one action appeared between the start and end of the other action.

Each caller's tab listing omitted the other caller's tabs. Attempts to target the other caller's tab returned `not_found`. `beta-worker` also received `not_found` when it targeted the inherited alpha popup. A focused cross-workspace ref probe rejected both directions. One returned `not_found`; the other returned `stale_ref` because that numeric token had existed earlier in the caller's own ref history. Neither foreign ref caused an action.

## User takeover

`alpha-worker` started a text wait, then queued an interactive snapshot in the same workspace. It marked the observation pending only after both CLI processes were running.

The headed fixture then presented three controls. The user selected them in this order:

1. `Begin takeover`
2. `Manual interaction`
3. `Release takeover`

No script posted those browser signals. The coordinator translated the begin and release signals into public administrator CLI commands. The signal log contained exactly `begin`, `manual`, `release`, and takeover ended in the released state.

The manual interaction completed the first wait. The queued snapshot remained parked until release, then succeeded. While takeover was active, `beta-worker` submitted an action based on its earlier snapshot. Release rejected that unexecuted action with `browser_state_changed`. `beta-worker` then confirmed the URL, took a fresh interactive snapshot, acted through the fresh ref, and observed the expected result.

## Outcome

| Check | Result |
| --- | --- |
| Two concurrent Pi workers used separate workspaces | Pass |
| One installation identity and authenticated fixture profile were shared | Pass |
| Tabs and refs remained workspace-scoped | Pass |
| Popup inherited the opener's workspace | Pass |
| Visible input did not interleave | Pass |
| User began takeover while an observation was pending | Pass |
| Pending observation resumed after release | Pass |
| Stale unexecuted action returned `browser_state_changed` | Pass |
| Fresh snapshot permitted the later action | Pass |

This run checks broker coordination against a controlled authenticated fixture. It does not claim third-party login compatibility or universal resistance to bot detection.
