# Camoufox cheap trial

Date: 2026-09-01

## Scope

- `camoufox-cli` 0.7.3 through `uvx`
- Official Camoufox 152.0.4 beta.29, isolated under `.work/camoufox-browser/runtime`
- Separate persistent profiles; no Chrome access and no writes to Zen
- Known failures from the CDP audit: Google unusual-traffic CAPTCHA and Leboncoin bot blocking after repeated navigation

## Runtime

- Browser payload: 657 MB after extraction, including GeoIP data and uBlock Origin
- Cold headless open to example.com: 6.81 seconds
- Warm snapshot on example.com: 0.11 seconds, 32 bytes
- Warm page opens on tested sites: 0.13 to 0.86 seconds
- Warm headed launch to Leboncoin: 2.82 seconds

These timings include `uvx` CLI invocation. A declared installation should remove part of the process startup overhead.

## Leboncoin

An anonymous persistent Camoufox profile completed:

- Five consecutive search-page navigations
- Five search/detail navigations
- Concrete listing pages and prices
- No challenge or block page

Warm navigation took 0.40 to 0.69 seconds. Interactive snapshots ranged from 952 to 9,750 bytes.

`camoufox-cli text body` is unsuitable for direct model context on this site. Each result was 447 to 681 KB because Playwright `text_content` included embedded application data and script text. Redirecting to a file and narrowing with `rg` recovered concise listing names, URLs, and prices. A production broker needs a rendered `innerText` or readability command and output limits.

The accessibility snapshot omitted listing-card links on some searches. Full text contained their destination URLs. Snapshot and rendered extraction both remain necessary.

## Google

An anonymous Camoufox profile reached Google's unusual-traffic CAPTCHA on its first query. The same profile remained blocked. This result does not isolate browser detection from IP reputation or missing account cookies.

The Zen and Camoufox `moz_cookies` schemas matched exactly. A read-only SQLite backup copied 775 cookie rows into a separate Camoufox profile without printing values or writing to Zen.

With the Zen cookie snapshot:

- The first Google query returned normal results.
- Six consecutive searches, paced by one second, all returned normal result snapshots.
- Warm searches took 0.51 to 0.86 seconds after a 3.52-second profile launch.
- Result snapshots ranged from 2,659 to 3,982 bytes.

This demonstrates that one-way Zen cookie seeding is technically viable and materially changed the known Google failure. It does not prove universal stealth or show whether every authenticated site accepts the new stable Camoufox fingerprint.

## Humanization

`camoufox-cli` does not expose Camoufox's `humanize` option. Official Camoufox can generate human-like cursor trajectories in C++ with a default maximum movement time of 1.5 seconds. This adds wall time per mouse move but no model calls or context.

The tested failures did not justify CUA:

- Leboncoin passed without cursor humanization.
- Google passed after cookie seeding and modest pacing.
- CUA would add screenshot tokens and model turns for coordinate decisions.

Next evaluate engine-level `humanize` only on a target that still blocks after stable identity, cookies, and reasonable pacing.

## Verdict

Proceed to a deeper Camoufox prototype. The trial supports:

- official Camoufox as the engine candidate;
- a dedicated stable profile seeded one way from Zen cookies;
- a compact CLI plus local file filtering;
- a custom broker rather than camoufox-cli's single-threaded daemon;
- cheap runtime humanization before screenshot-driven CUA.

Do not claim universal bot-detection bypass. Test each required destination and retain Chrome-free fallback behavior for sites that identify SpiderMonkey or challenge the network identity.
