# Obscura target comparison

Date: 2026-10-02

Issues: [#73](https://github.com/iluvshiwoon/live-web/issues/73), [#78](https://github.com/iluvshiwoon/live-web/issues/78), [#79](https://github.com/iluvshiwoon/live-web/issues/79)

## Question

[Obscura](https://github.com/h4ckf0r0day/obscura) is an Apache-2.0 headless browser written in Rust. It embeds V8 with its own DOM and renderer, presents a Chrome identity, and offers CDP, MCP, and `fetch`/`scrape` CLI surfaces. Its README claims built-in anti-detection, about 30 MB memory, and about 85 ms page loads.

This run checked whether Obscura reaches the targets live-web needs better than the deployed Camoufox stack, under the long-term goal in [Accepted decisions](../decisions.md): browse without triggering protection mechanisms. It also re-tested sites that blocked or hindered an earlier live-web research session.

## Test environment

| Component | Identifier |
| --- | --- |
| live-web | deployed `cb3a150699b390e5784b7c0cdf93ae0c9c371544`, temporary workspace on the shared persistent profile |
| Camoufox Python package | 0.5.6 |
| Camoufox browser build | 152.0.4-beta.30 |
| Playwright | 1.62.0 |
| Obscura | 0.2.3 release `obscura-aarch64-macos-stealth.tar.gz`, SHA-256 `5d3127d9e8eedacb0e35cdb1d174ca837b80e79405074d0b16010fbe818f21d0`, run with `--stealth` and no storage directory |
| macOS | 26.5, build 25F71, arm64 |
| Network | One Mac and egress. Cloudflare's trace endpoint reported the same IPv6 address, HTTP/2, and TLS 1.3 for both tools. |

The live-web profile carried state from earlier sessions but no account login. Obscura started without stored state on every run.

## Method

Each target ran in two passes. Pass 1 opened it in live-web, waited 5 seconds, then fetched it with Obscura. Pass 2 reversed the order. Targets were 10 seconds apart.

- live-web: `open URL --timeout 60s`, then `read --full`. Pass 2 waited 5 seconds before `read`, matching Obscura's adaptive settle of at most 5 seconds.
- Obscura: one `fetch --stealth --timeout 60` per target, evaluating final URL, title, and body text in that request.
- EV Database received one request per tool, because its earlier block followed bulk fetching.
- Fingerprint diagnostic pages received one 15-second capture per tool. They explain target outcomes and are not target results.
- Configurators were compared through live-web `snapshot -i --full` and Obscura's MCP `browser_navigate` plus `browser_snapshot`.

Detection classes follow [V1 target observations](v1-target-observations.md): `no challenge observed`, `challenge`, `blocked`, and `inconclusive`. Usefulness records whether the requested content arrived.

## Target results

| Target | live-web | Obscura |
| --- | --- | --- |
| MDN `<a>` reference | no challenge observed, useful | no challenge observed, useful |
| GitHub agent-browser issues | no challenge observed, useful | no challenge observed, useful |
| Hacker News | no challenge observed, useful | no challenge observed, useful |
| Google Search | no challenge observed, useful | `challenge` in both passes: redirected to `/sorry/index` with the unusual-traffic CAPTCHA |
| Leboncoin `velo` search | no challenge observed, useful | no challenge observed, useful; fetch took about 31 s |
| IKEA US `desk` search | no challenge observed, useful | no challenge observed, useful |
| Google Flights | no challenge observed, useful | no challenge observed; redirected to Google's consent page, so not useful without interaction |
| Promoneuve Ford Explorer results | no challenge observed, useful in both passes | `blocked` in both passes: DataDome CAPTCHA page (`'rt':'c'`, host `geo.captcha-delivery.com`) |
| La Centrale Kia e-Niro listing | `challenge` in pass 1 ("Verifying the device..."), `blocked` in pass 2 ("Access is temporarily restricted") | `blocked` in both passes: DataDome CAPTCHA page |
| EV Database Tesla Model 3 Premium RWD | no challenge observed, useful | no challenge observed, useful |
| Tesla Model 3 configurator | no challenge observed; see configurator usefulness | `blocked`: Akamai "Access Denied" page |
| Ford Explorer configurator | no challenge observed; see configurator usefulness | no challenge observed, unusable: the snapshot held only the cookie banner and four interactive elements |

Order did not change any classification except La Centrale's escalation for live-web between passes.

## Fingerprint diagnostics

- bot.sannysoft.com: live-web presented a consistent Firefox 152 on macOS. Obscura presented Windows Chrome, reported "Canvas has no webgl context", 0x0 broken-image dimensions, and an outer window height of 680 below an inner height of 720.
- CreepJS: live-web reported 0% like-headless, 0% headless, and 0% stealth. Obscura reported 6% like-headless, 0% headless, and 20% stealth, with a font list mixing Windows, macOS, and Linux families.
- BrowserScan bot detection: live-web reported `Normal` for all 18 rendered checks. Obscura's result values never rendered, so that capture is `inconclusive`.

## Configurator usefulness for live-web

The configurators reached by live-web exposed two observation failures that block reliable selection:

- Tesla: 8 of 10 radios were `[no-ref]`, including every named radio. Only two unnamed radios received refs. The first snapshot also failed with a takeover detail while no takeover was active. Tracked in #73 and #79.
- Ford: every configurator radio had a ref and no name. Trim and battery names appeared only in headings and rendered text. Tracked in #78.

## Earlier research session

A live-web research session between 2026-09-27 and 2026-10-01 recorded these outcomes with the same deployment:

- La Centrale and Promoneuve showed the same "Verifying the device..." interstitial on the first request. The Promoneuve request reached the site through a Google redirect URL.
- EV Database returned "Request blocked, anomalies detected" after about 36 page fetches.
- Ford's configurator was completed, but clicks returned `wait_timeout` after taking effect, and one ref went stale.
- Tesla's cash-price breakdown was not reached; a person read the prices from the configurator.
- Three clicks on Stellantis's media library failed with `browser_crashed: action failed before visible input started`.

Promoneuve served live-web without a challenge in this run. A DataDome outcome for one target therefore varied between days or entry paths; this run does not isolate which.

## Interpretation

On these targets Obscura was never reachable where live-web was blocked. It was challenged or blocked on Google Search, Promoneuve, and Tesla, where live-web was not, and it failed to render Ford's configurator. The diagnostics show identity inconsistencies a protection vendor can test: a Chrome claim without WebGL, impossible window geometry, and a mixed-platform font list. Its per-session fingerprint randomization also conflicts with live-web's stable persistent identity.

Obscura is not a candidate engine for authenticated or protected browsing. Its fetch and scrape surface could serve unprotected public reads, but this run gives no target where that would beat live-web.

## Limits

This is one network on one day with two passes per target. The live-web profile carried earlier site state; an anonymous live-web profile reached Google Search without a challenge in [V1 target observations](v1-target-observations.md), but an earlier anonymous Camoufox profile reached Google's CAPTCHA in [the trial](trial.md). Timing compares a warm headed browser against a cold Obscura process per fetch and is not a performance benchmark. No account login was tested in either tool.

Page text, screenshots, credentials, and Obscura binaries were kept outside Git and deleted after the run.
