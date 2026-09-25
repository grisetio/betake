# V1 target observations

Date: 2026-09-23

Issue: [#59](https://github.com/iluvshiwoon/live-web/issues/59)

## Test environment

Both flows ran in one broker lifetime with the shipped `live-web-broker` and `live-web` entry points. They used one new anonymous persistent profile and the same Mac and network.

| Component | Identifier |
| --- | --- |
| live-web | 0.1.0 at `268396b362a7677f00ed14f9e08730b51064ecce` |
| Camoufox Python package | 0.5.6 |
| Camoufox browser build | 152.0.4-beta.30 |
| Playwright | 1.62.0 |
| macOS | 26.5, build 25F71, arm64 |
| Network | Direct `en0` route, no configured system or environment proxy, public egress AS5410 Bouygues Telecom SA, France |

The network identifier was checked once during the broker lifetime. Both flows used that same egress session.

## Classifications

Detection classifications describe only what this run exposed:

- `no challenge observed`: the target returned the requested page without an explicit CAPTCHA, challenge, access-denied page, or block message in the bounded observations.
- `challenge`: the target presented an interactive or interstitial verification step.
- `blocked`: the target refused the request.
- `inconclusive`: the available observations could not distinguish a target response from a client failure.

Usefulness classifications describe whether the CLI supported this specific research flow:

- `useful`: the bounded observation commands returned enough result structure and rendered content to continue research.
- `partial`: some research output was available, but a normal observation path failed.
- `unusable`: the flow returned no research output.

## Google Search

Flow identifier: `google-anonymous-search-v1`

UTC interval: 2026-09-23T13:10:28Z to 2026-09-23T13:10:30Z

Command sequence:

```console
$ live-web open 'https://www.google.com/search?q=site%3Agithub.com%2Fdaijro%2Fcamoufox+Camoufox' --timeout 45s --json
$ live-web get url --timeout 15s --json
$ live-web get title --timeout 15s --json
$ live-web snapshot -i --timeout 30s --json
$ live-web read --timeout 30s --json
```

All five commands succeeded. The final URL remained on Google's search path. The snapshot returned 72 broker refs, and the rendered read returned 4,887 bounded bytes.

Detection: `no challenge observed`. No CAPTCHA, unusual-traffic page, access-denied page, or block message appeared.

Usefulness: `useful`. The snapshot exposed actionable result structure and the rendered read exposed the search results without requiring unbounded output.

## Leboncoin

Flow identifier: `leboncoin-anonymous-search-v1`

UTC intervals: 2026-09-23T13:11:12Z to 2026-09-23T13:11:17Z, then 2026-09-23T13:12:31Z to 2026-09-23T13:12:39Z after automatic broker recovery

Command sequence:

```console
$ live-web open 'https://www.leboncoin.fr/recherche?text=velo' --timeout 45s --json
$ live-web get url --timeout 15s --json
$ live-web get title --timeout 15s --json
$ live-web snapshot -i --timeout 30s --json
# The broker recovered and reset the workspace to a blank tab.
$ live-web open 'https://www.leboncoin.fr/recherche?text=velo' --timeout 45s --json
$ sleep 5
$ live-web get url --timeout 15s --json
$ live-web get title --timeout 15s --json
$ live-web read --timeout 30s --json
```

The initial URL and title checks succeeded. The interactive snapshot failed with `browser_crashed` because the browser returned an invalid accessibility snapshot. After recovery, the repeated URL, title, and rendered-read checks succeeded. The read returned 2,943 bounded bytes of results, including listing and price signals.

Detection: `no challenge observed`. Neither attempt exposed a CAPTCHA, challenge, access-denied page, or block message. The snapshot failure came from the broker's accessibility conversion path, so it is not classified as target blocking.

Usefulness: `partial`. Rendered reads supplied usable listing results after recovery, but the normal interactive snapshot path failed and interrupted the first attempt.

## Leboncoin after the exact-target observation migration

Flow identifier: `leboncoin-anonymous-observation-issue-68`

UTC interval: 2026-09-25T08:29:38Z to 2026-09-25T08:29:43Z

This observation ran from the final issue #68 implementation working tree based on `7ac61a51b74fb35ca7c3d496a9ca1da5930c380e`, after all 11 pinned-Camoufox local suites passed. Those suites included the controlled S5 task and the repeated-observation DOM-mutation check. The run used a new anonymous temporary profile, the browser identity's default locale, the same pinned Camoufox set listed above, and no page substitution.

Command sequence:

```console
$ live-web tab new 'https://www.leboncoin.fr/recherche?text=velo' --timeout 60s --json
$ live-web get url --timeout 15s --json
$ live-web get title --timeout 15s --json
$ live-web snapshot --timeout 45s --json
$ live-web snapshot -i --timeout 45s --json
$ live-web read --timeout 45s --json
```

Navigation remained on `https://www.leboncoin.fr`. Both snapshot modes and the rendered read succeeded without browser recovery. The default full snapshot returned 16,333 bytes before a complete-line truncation, published 54 visible refs, and contained one observed-only widget. The interactive snapshot returned 11,164 bytes without truncation and published 367 refs. The rendered read returned 2,999 bytes without truncation.

Detection: `no challenge observed`. The title and bounded rendered text contained no CAPTCHA, verification, access-denied, or access-refused signal. This classification applies only to this target and interval.

Usefulness: `useful` for the #68 observation acceptance. The accessibility path that failed in the earlier run completed in both modes without recovery. This run checked observation behavior, not the changing-listing answer required by corpus task S4.

## Release decision

Neither observation is a universal detection claim. The Leboncoin snapshot failure does not block v1 release. Leboncoin is not required by the generic MVP workflow, and this run did not include a controlled comparison that attributes the failure to the shipped stack rather than the page's accessibility data. The failure remains recorded instead of being treated as a successful target result.

This record contains classifications and aggregate measurements only. It contains no credentials, cookies, profile data, screenshots, captured page text, or raw authenticated output.

## Bounded semantic-find acceptance

Date: 2026-09-25

Issue: [#69](https://github.com/iluvshiwoon/live-web/issues/69)

The controlled S5 task and public S1 through S4 tasks from `docs/dogfood-corpus.md` ran with the issue #69 working tree based on `cb94d0b1adc74ff480fdc978d8e9b2283ccc2da4`. The run used the pinned Camoufox set above, one new anonymous temporary profile, the identity's default locale, and the same Mac and direct network. Each browser step used a separate public CLI request. No task used a compound broker operation.

The recorder retained command classifications and byte counts, not command output. Across the five tasks, 45 workspace calls produced 125,007 bytes and took 30.329 seconds in the CLI processes. There were no retries, stale refs, shell workarounds, manual interventions, or sanitized operation errors.

| Task | Result | Calls | Output bytes | CLI latency | Target-specific evidence |
| --- | --- | ---: | ---: | ---: | --- |
| S1, MDN HTML `a` | pass | 6 | 45,267 | 14.192 s | The final URL was the requested MDN page. One projected link identified the `download` section, and the bounded read contained the terms needed to verify the requested explanation. No challenge was observed. |
| S2, Google to MDN | blocked | 8 | 1,149 | 1.309 s | Navigation remained on the Google search URL. The bounded snapshot and first 100 projected links did not expose an MDN destination, so no click occurred. Detection was inconclusive because the returned observations did not identify a challenge or usable result page. |
| S3, fixed GitHub issue | partial | 10 | 52,028 | 7.036 s | The GitHub issue listing loaded without a challenge, but the first 100 projected links did not contain issue 1339. The run stayed on the listing and found no comment permalinks, so title and status were not accepted as verified. |
| S4, changing Leboncoin listings | partial | 6 | 24,111 | 3.365 s | Navigation, interactive snapshot, rendered read, and 100-link URL projection succeeded without a challenge. The projected rows did not yield three independently verifiable title, price, and listing-URL tuples. No seller interaction occurred. |
| S5, controlled fixture | pass | 15 | 2,452 | 4.427 s | The run verified the filled email value, the frame-local `child clicked` result, two owned tabs, and selection of the original tab. |

These are target-specific observations. S2 through S4 do not establish a regression in the bounded-find contract: every requested broker operation completed, URL projection stayed opt-in, and no ref became stale. They do show that a 100-link semantic result is not enough by itself to complete every public task.
