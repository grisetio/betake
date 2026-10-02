# Browser navigation dogfood corpus

Status: accepted v0 task set under [issue #67](https://github.com/iluvshiwoon/live-web/issues/67). The local fixture task is routine real-browser evidence for observation-stack changes. Public-site tasks remain explicit and opt-in; they are target-specific observations, not a general release gate or a claim about a percentage of human browsing. [The benchmark survey](research/browser-benchmark-survey.md) records what other browser agents test; [the first live-web dogfood audit](research/mvp-dogfood-audit.md) records the missing snapshot and per-link URL extraction problems this corpus must catch.

## How to use it

Before a session, check that each selected public starting page loads and the task still makes sense. Record the page, date, locale, login state, and any substitution **before** comparing tools. Do not replace a blocked site after seeing one tool's result. Run the same task wording with live-web and, where its Chromium backend can reach the site, installed agent-browser. Do not give either agent implementation hints or a shell script that solves the task. Allow ordinary CLI calls, redirection, and text filtering, but count shell loops and temporary scripts used to compensate for missing browser output. Browser use against these sites is opt-in; this document does not start a run.

Score task correctness separately from interface cost. For every attempt record: final URL and task-specific evidence; pass, partial, or blocked with reason; browser/CLI calls; elapsed time and per-call latency; output bytes; retries and stale refs; shell workarounds; manual intervention; and sanitized errors or trace IDs. Check evidence against the live page or fixture state, not against an answer copied from the agent's final text. Dynamic result order, prices, and comments are not fixed-answer assertions. Record target challenges as observations for that target, not claims about browser detection generally. Keep page data, profiles, captures, and credentials outside Git.

## First sample

These five tasks span the failures we have observed plus controls that must keep working. Stop after this sample, inspect the failure and call counts, and select later tasks for the gaps it leaves. The wording under **Task** is the agent's brief; the rest is for the evaluator.

| ID | Pattern and starting page | Task | Check and why it belongs |
| --- | --- | --- | --- |
| S1 | Long reference page, [MDN HTML `<a>`](https://developer.mozilla.org/en-US/docs/Web/HTML/Reference/Elements/a) | "Find what the `download` attribute does and return the section URL and a short answer. Do not rely on a search snippet." | Check the answer against the indicated section and its link. Exercises long snapshots, headings, scoped reading, and source navigation without changing state. |
| S2 | Search result to source, [Google Search](https://www.google.com/search?q=mdn+html+a+download+attribute) | "Find MDN's documentation for the HTML `a` element's `download` attribute. Open the source and return its URL." | The final destination must be the relevant MDN page, not a search result or an ad. Record consent or challenge separately. Exercises search-result links and navigation. |
| S3 | Search and discussion, [agent-browser GitHub issues](https://github.com/vercel-labs/agent-browser/issues) | "Find issue #1339, open it, and report its title, status, and the URLs of two distinct comments if available." | Check issue number, status, and comment permalinks on the page. Issue [#1339](https://github.com/vercel-labs/agent-browser/issues/1339) existed with multiple comments at selection time. Exercises issue search, threaded content, and stable permalinks. Do not post. |
| S4 | Changing listings, [Leboncoin search for `velo`](https://www.leboncoin.fr/recherche?text=velo) | "Choose the first three visible bicycle listings that show an asking price. Return each title, price, and listing URL. Do not contact sellers." | Check each title/price/URL pair on its listing, accounting for changing inventory. Capture call count and shell glue for link extraction. This target reproduced `snapshot -i` and plain `snapshot` failures in the prior dogfood run. |
| S5 | Controlled browser mechanics, the repo's opt-in local `rich.html` fixture | "Fill Email with `dogfood@example.test`. Click Child action inside the frame and report its new text. Open a second owned tab, then select the original tab." | Check Email's value, the frame button's `child clicked` text, and the current tab through the broker. The [observation smoke test](../tests/test_camoufox_smoke.py) covers the rich page; [frame actions and tab selection](../tests/test_camoufox_acceptance.py) are tested separately. This combined task is new. No public-site mutation or real credentials. |

For S5, record the fixture's locally assigned `rich.html` URL and original tab ID before the run; check the final state independently. That setup is smaller than deploying WebArena and gives a deterministic control for failures on public sites.

## Add these only after the first sample

| ID | Gap | Candidate and bounded task | Check or preflight condition |
| --- | --- | --- | --- |
| E1 | Nested discussion and pagination | [Hacker News](https://news.ycombinator.com/): open a discussion from the first page with replies; return its URL and URLs of two nested replies, then navigate back to the listing. | Choose a thread with nested replies during preflight. Verify reply anchors and final URL. Skip if no suitable thread is present; record the omission. |
| E2 | Faceted commerce and detail comparison | [IKEA US search for desks](https://www.ikea.com/us/en/search/?q=desk): narrow the results using an available filter, open two products, and return product URLs and displayed prices. No cart or checkout. | Preflight must confirm a filter and two products are available in the selected locale. If not, choose and record another retailer before either tool runs. Prices are checked at run time. |
| E3 | Calendar and multi-step state | [Google Flights](https://www.google.com/travel/flights): set a route and future dates agreed during preflight, then report the selected route, dates, and results URL without booking. | Preflight fixes route, dates, locale, and visible completion criterion. Check the resulting controls and URL, not a fixed fare. A challenge or unavailable route is recorded, not silently substituted. |
| E4 | Authentication and persistence | A user-approved account: after manual login under takeover, locate one preselected non-sensitive page, restart cleanly, and locate it again without a second login. | Separate opt-in session; user supplies the destination and approves takeover. No messages, posts, purchases, credential extraction, or private page content in the corpus. Check workspace isolation and restart behavior, not account-specific data. |

E2 and E3 are candidates, not claims that these public pages currently expose the required controls to Camoufox. E4 cannot be compared fairly to another browser unless the user separately authorizes a login there. A canvas or map task can follow only if the first sessions show a concrete navigation need that accessibility output cannot cover.

## Detection and observation targets

These targets measure whether a browser stack reaches a page and whether its observations support action. They complement the tasks above and come from engine comparisons and research sessions. Runs stay explicit and opt-in.

For each run, record date, network, tool versions, profile state, and pass order before comparing outcomes. Run each target at least twice with the tool order reversed, keep targets at least 10 seconds apart, and classify detection with the classes in [V1 target observations](research/v1-target-observations.md). A target marked rate-sensitive gets one request per tool per run. Never retry a blocked target in bulk. Results are observations for that target and date, not claims about detection generally.

The S1, S3, and E1 pages serve as controls: a failure there means the tool broke, not that a target blocked it.

### Reachability targets

| ID | Target and entry URL | Protection observed | Why it belongs | Latest record |
| --- | --- | --- | --- | --- |
| T1 | [Google Search](https://www.google.com/search?q=mdn+html+a+download+attribute) | Google unusual-traffic CAPTCHA | Discriminated Obscura and MultiZen from Camoufox | [Obscura](research/obscura-comparison.md), [MultiZen](research/multizen-comparison.md) |
| T2 | [Leboncoin `velo`](https://www.leboncoin.fr/recherche?text=velo) | None observed in 2026-10 runs | Listings target from S4 | [MultiZen](research/multizen-comparison.md) |
| T3 | [IKEA US `desk`](https://www.ikea.com/us/en/search/?q=desk) | None observed | Script-rendered commerce from E2 | [MultiZen](research/multizen-comparison.md) |
| T4 | [Google Flights](https://www.google.com/travel/flights) | Consent page for profiles without Google consent | Heavy single-page app from E3 | [MultiZen](research/multizen-comparison.md) |
| T5 | [Promoneuve Ford Explorer](https://www.promoneuve.fr/resultats?marque=FORD&modele=EXPLORER) | DataDome | Car broker that challenged live-web in 2026-09 and admitted it in 2026-10 | [MultiZen](research/multizen-comparison.md) |
| T6 | [La Centrale Kia e-Niro](https://www.lacentrale.fr/listing?makesModelsCommercialNames=KIA%3AE-NIRO&yearMin=2021&yearMax=2021) | DataDome | Blocks Camoufox from a clean profile; admitted CloakBrowser | [MultiZen](research/multizen-comparison.md) |
| T7 | [EV Database Tesla Model 3 Premium RWD](https://ev-database.org/car/3404/Tesla-Model-3-Premium-RWD) | Anomaly block after about 36 fetches | Rate-sensitive; one request per tool | [MultiZen](research/multizen-comparison.md) |
| T8 | [Vinted `velo`](https://www.vinted.fr/catalog?search_text=velo) | Cloudflare challenge for plain HTTP clients | Cloudflare marketplace control | [MultiZen](research/multizen-comparison.md) |
| T9 | [PAP Paris apartment sales](https://www.pap.fr/annonce/vente-appartement-paris-75-g439) | Cloudflare challenge for plain HTTP clients | Cloudflare listings | [MultiZen](research/multizen-comparison.md) |
| T10 | [Indeed France `developpeur`](https://fr.indeed.com/emplois?q=developpeur&l=Paris) | Cloudflare | Challenges Camoufox from a clean profile; admitted CloakBrowser | [MultiZen](research/multizen-comparison.md) |
| T11 | [Stack Overflow `python`](https://stackoverflow.com/questions/tagged/python) | Cloudflare | Challenged Obscura; admitted Camoufox after a non-interactive challenge | [MultiZen](research/multizen-comparison.md) |
| T12 | [DuckDuckGo HTML](https://html.duckduckgo.com/html/?q=camoufox) | Reported blocked in a 2026-09 research session; results returned in the same session's transcript | Unconfirmed; run once before relying on it | None |

### Observation targets

| ID | Target and entry URL | Failure observed | Check | Tracking |
| --- | --- | --- | --- | --- |
| O1 | [Tesla Model 3 configurator](https://www.tesla.com/fr_fr/model3/design) | Named radios `[no-ref]`; snapshot invalidated by `#overview` with a takeover message; Akamai blocked Obscura | Select a trim and reach its cash price without positional guessing | #73, #79 |
| O2 | [Ford Explorer configurator](https://www.ford.fr/achat-voiture/buy-online/build-your-ford/mec?catalogId=WAEFX-CFU-2024-ExplorerEVFRA202725&series=ACMAA_VS-DA&paint=PN4LS) | Radios have refs without names; clicks returned `wait_timeout` after taking effect | Choose trim and battery by name and read "Prix Total" | #78 |
| O3 | [Stellantis media library](https://www.media.stellantis.com/ch-fr/citroen/media-library/press-images/645051) | Three clicks failed with `browser_crashed: action failed before visible input started` | Open a model gallery and list its images | None |

### Fingerprint diagnostics

These pages explain target outcomes. They are never scored as targets.

| ID | Page |
| --- | --- |
| X1 | [CreepJS](https://abrahamjuliot.github.io/creepjs/) |
| X2 | [bot.sannysoft.com](https://bot.sannysoft.com/) |
| X3 | [BrowserScan bot detection](https://www.browserscan.net/bot-detection) |

## Why this is smaller than a benchmark suite

The initial sample tests a long source page, search, threaded navigation, live listings, and deterministic controls. It checks both whether an agent finishes and whether it needed repeated `get attribute` calls or shell orchestration to finish. [Agent-browser's runtime scenarios](research/browser-benchmark-survey.md) help compare CLI overhead; [WebArena and Stagehand's fixed tasks](research/browser-benchmark-survey.md) motivate the fixture control; changing public sites expose failures those fixtures cannot. The expanded candidates cover nested threads, filters, dates, and authentication only when an initial result shows that the added session is worth running.
