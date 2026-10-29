# agent-browser-runtime as a reference implementation

Date: 2026-10-29. Evidence, not requirements.

Issues: [#80](https://github.com/grisetio/live-web/issues/80), [#92](https://github.com/grisetio/live-web/issues/92), [#202](https://github.com/grisetio/live-web/issues/202), [#204](https://github.com/grisetio/live-web/issues/204)

## Question

[agent-browser-runtime](https://github.com/energypantry/agent-browser-runtime) (Apache-2.0) is the closest working reference in [the October competitor survey](https://github.com/grisetio/live-web/blob/f443773d262c758fb226b5c9b716cefdf79243d9/docs/research/competitor-survey-2026-10.md): a broker that leases agents a real Chrome tab group, a persistent profile, noVNC human access, humanized pacing, artifact capture and a CLI. Which of its choices should live-web adopt, reject, or test? Human handoff matters most, because [the automation-ceiling study](automation-ceiling-2026-10.md) found that #92 is needed for passkeys, emailed or SMS codes, first sign-ins, and puzzles on signed-in sites.

## Conditions

| Component | Identifier |
| --- | --- |
| agent-browser-runtime | commit `17c0d6335900150fa52170654fe7600465ef1d8c`, the commit [the engine matrix](engine-matrix-2026-10.md#agent-browser-runtime) ran |
| Container runtime | OrbStack on macOS arm64; images built locally from the repository |
| Browser reach | A loopback fixture container only. The browser's proxy pointed at a closed port; one load of example.com was refused, confirming it |
| live-web | `4c4dc1a`, read for comparison. The user's broker, socket and profile were not used |

The image builds fetched packages from Docker Hub, Debian, npm and the Go module proxy, some served through Cloudflare. That was package traffic, not a browser visiting a protected site. No account was signed in and no credentials were supplied. The images, containers and clone were removed afterwards, and OrbStack was stopped again.

## Target results

[The engine matrix](engine-matrix-2026-10.md) already ran agent-browser-runtime on the protected-target corpus, on 2026-10-02 and 2026-10-03, in two configurations (`abr-chromium` and `abr-fpc`) and in balanced rounds beside live-web on the same egress. Cloudflare and Google targets admitted both runtimes and live-web in every round. On DataDome, `abr-fpc` passed Promoneuve in 3 of 4 rounds where live-web was challenged in 3 of 3. The matrix concluded that DataDome did not separate engines on this egress: it admitted the first request after a long pause and challenged most that followed, whatever the engine. This study therefore did not repeat protected loads. #102 also needs the egress quiet until at least 2026-10-31 04:39 UTC.

A rerun adds information only if agent-browser-runtime changes its browser or input path. If it does, rerun the [balanced-rounds method](engine-matrix-2026-10.md#balanced-rounds) for `abr-chromium` and live-web alone, after #102's runs, keeping visits to a target 150 s apart and visits to a vendor 160 s apart, using the reachability targets T1–T11 of [the dogfood corpus](https://github.com/grisetio/live-web/blob/f443773d262c758fb226b5c9b716cefdf79243d9/docs/dogfood-corpus.md#reachability-targets).

## Architecture comparison

| Area | agent-browser-runtime | live-web |
| --- | --- | --- |
| Isolation between agents | Leases name a tab group, but nothing enforces them: any caller can act on any tab, and an expired lease is recorded but never acted on | Each session sees only its own tabs and refs; another session's tabs are unknown to it. Private tabs (#176) add separate cookie jars |
| Human access | An always-open noVNC view of the whole virtual display, with no password. It has no handoff state, notification or return signal, and agents keep acting while the human does | Takeover epochs exist; a human handoff surface does not yet (#92) |
| Input | Clicks and typing on the active tab arrive as real browser input. On a background tab a click hangs and typing reports success with no effect. Its "humanized" pointer paths and scrolling arrive as synthetic events | All element and pointer input goes through the browser's own input path with realistic paths and pauses. No regression test asserts how pages receive it |
| Pacing | One per-site limit: a cooldown on session probes | Per-site and per-account limits, growing cooldowns after blocks or unsolved challenges, all journaled |
| Identity | A `trusted-real-browser` preset that avoids page-level spoofing; its runtime configuration is visible to the pages it loads | Camoufox fixes the identity per profile at the engine level; nothing of live-web's is exposed to pages |
| Observation | HTML artifacts and CSS-selector actions; no accessibility snapshot or refs | Accessibility observation with stable refs, `look` images, action change reports |
| Browser placement | Linux Chromium in Docker on a virtual display | Headless Camoufox on the host, with the user's profile |

## Recommendations

### Reject

- **noVNC as the #92 transport.** It needs a visible browser on a virtual display, which conflicts with live-web staying headless on the host, and it exposes every tab and every session at once.
- **Unenforced leases.** live-web's per-session isolation is the stronger model, and the handoff should keep it: a handed-over tab must stay invisible to other sessions.
- **Synthetic "humanized" input.** Realism that pages receive as synthetic events defeats its purpose. live-web's input should keep arriving through the browser's own input path.

### Adopt the principle, not the build

- **No page-level spoofing**, the rule behind `trusted-real-browser`. live-web already follows it through Camoufox. agent-browser-runtime's implementation shows the failure to avoid: runtime configuration that pages can see. live-web should keep nothing of its own visible to pages.

### Design input for #92

Posted on [#92](https://github.com/grisetio/live-web/issues/92#issuecomment-6497361977):

- Hand over **one tab**, with its own takeover epoch, not the browser. Private tabs (#176) can be handed over the same way.
- Stream only that tab through a loopback page gated by a **per-handoff token**.
- Give the human an explicit **done** control. "The page classifies as ok again" cannot end a sign-in, passkey or code handoff, because a sign-in page already classifies as ok.
- Decide whether a challenge the human clears ends the cooldown that `challenge_needs_human` opened for that site.

### Test

- **Streaming one headless tab** to a local page with forwarded input, and where a headless passkey prompt appears on macOS: [#202](https://github.com/grisetio/live-web/issues/202).
- **A regression test for how pages receive live-web's input**, so the property agent-browser-runtime lacks cannot silently regress in live-web: [#204](https://github.com/grisetio/live-web/issues/204).

## Not copied

No code from agent-browser-runtime entered live-web, so `UPSTREAM.md` is unchanged.
