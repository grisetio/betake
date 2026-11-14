# Opt-in usage rollups: prior art for sending, publishing and protecting them

Date: 2026-11-12. Evidence, not requirements.

Issue: [#464](https://github.com/grisetio/betake/issues/464). Builds on [#463](https://github.com/grisetio/betake/issues/463), whose exportable daily rollups are the only candidates for sending. Changes nothing in `docs/decisions.md`; the decision is taken in #464.

Every source was read on 2026-11-12 over plain HTTPS, without signing in. Quotes are verbatim. Pinned commits are given where a repository was read. Claims marked **[unverified]** could not be checked at a primary source. Claims marked **[inference]** are this report's reasoning, not a source's statement.

## Summary

- **No minimum count protects a sender while betake has one installation.** The repository is private and its author deploys it to their own machines. Any batch that arrives can only have come from them, whatever its counts. On the evidence below the answer to #464 is "not yet". The condition for reopening is given under [Crowd size](#crowd-size).
- **Go is the closest model, and it publishes every report it receives.** Go telemetry is opt-in with three modes: `local`, `on` and `off`. Counters leave the machine only if a publicly reviewed upload config lists them, and the server rejects reports naming anything else. Each received report is published in full every day, with exact counts. Go has no minimum counts and no sender identifier. Its privacy rests on what a report can contain, not on aggregation.
- **"Send only what could be published" makes per-bucket minimums irrelevant to the sender.** A minimum count applies when a receiver publishes aggregates. If the payload itself is publishable, the sender is protected only if the payload is uninformative and shared by many senders. Minimum counts protect senders only when the receiver cannot see individual payloads, as in DAP or STAR. The thresholds deployed there are 50: Brave's STAR, Mozilla's suggested size for its attribution trial, and the example in the Protected Audience explainer.
- **Threshold schemes fail at betake's scale, and their own specifications say so.** DAP and STAR both warn that a receiver can add fake reports to isolate one honest report (a Sybil attack). STAR also "cannot provide security for small message spaces", and enum-valued rollups are a small message space.
- **Oblivious HTTP hides the address from the receiver, but no relay is open to a small project.** Fastly's relay is set up through sales and billed per GB and per 10,000 requests. Cloudflare's is in closed beta. Mozilla's relay maps one-to-one to Mozilla's own gateways. With one sender, hiding the address hides nothing.
- **Opt-out tools are the pattern to avoid, and both of the ones examined changed under pressure.** Homebrew dropped its per-install UUID and Google Analytics in 2023, yet still publishes 30-day counts down to 1. Next.js calls its telemetry "completely anonymous" while sending a persistent random `anonymousId` and a salted hash of the project's git remote.
- **No project read tells users that sent data cannot be deleted.** The ones without identifiers say nothing about deletion at all.

## Evidence

### Go telemetry

Sources:
- [go.dev/doc/telemetry](https://go.dev/doc/telemetry)
- [telemetry.go.dev/privacy](https://telemetry.go.dev/privacy), "Last updated: January 24, 2024"
- Russ Cox, [The Design of Transparent Telemetry](https://research.swtch.com/telemetry-design) (2023-02-08) and [Opting In to Transparent Telemetry](https://research.swtch.com/telemetry-opt-in) (2023-02-24)
- [golang/telemetry](https://github.com/golang/telemetry) at `cdaf7e97dd7b573969ef84c8c901a29491c0728e` (2026-11-11)
- The public data at [telemetry.go.dev/data/](https://telemetry.go.dev/data/)

The 2023 posts describe the design before it shipped. Where they differ from the code, the code is cited.

**Consent and modes.**
- "By default, telemetry data is kept only on the local computer, but users may opt in to uploading an approved subset of telemetry data to telemetry.go.dev."
- The modes are `local` (the default; collected and stored locally, "never uploaded"), `on` ("data is collected, and may be uploaded depending on sampling") and `off` ("neither collected nor uploaded"). Each is set with one command, `go telemetry on|off|local`.
- The design was changed from opt-out to opt-in after public feedback. Cox: "By far the most common suggestion was to make the system opt-in (default off) instead of opt-out (default on). I have revised the design to do that."
- Cox names two costs of opt-in. The first is the "campaign cost" of asking users repeatedly. The second is that "with fewer systems reporting, the telemetry cost imposed on any particular user is higher".
- The gopls language server prompts users to opt in, "to help keep the sample of participating users fresh".
- The uploader refuses to upload a report whose period starts on or before the date the mode was set. `internal/upload/reports.go`: "If the mode is recorded with an asof date, don't upload if the report includes any data on or before the asof date." Nothing collected before opting in is ever sent.

**What a counter may be.**
- A basic counter is a name and a count, for example `gopls/client:vscode 8`. Histograms use the same form with named buckets, for example `gopls/completion/latency:<50ms`.
- A stack counter adds function names and line offsets from Go toolchain programs only. It holds no "information about user inputs, such as the names or contents of a user's source code".
- From Cox's design post: "uploaded reports only contain strings that are already known to the collection server". Stacks are kept only "from specific unmodified, released versions of tools", so that a modified copy cannot leak its own function names.

**The upload config, and how a counter gets into it.**
- The upload config is a JSON file in the `golang.org/x/telemetry/config` module. Clients download it with `go mod download`.
- It lists the allowed GOOS, GOARCH, Go versions, programs, program versions and counters, plus a `SampleRate`. The live config at the pinned commit has `"SampleRate": 1`.
- "Changes to the upload configuration or set of charts on telemetry.go.dev must go through the telemetry proposal process." That process is a CL changing the chart config, a public proposal issue, and approval or decline "by a member of the Go team". After approval, "an automatic process regenerates the upload config".
- To be approved, a chart must not "carry sensitive user information". It must also be "useful" ("serve a specific purpose, with actionable outcomes") and "feasible" ("the resulting measurements must be statistically significant").
- The design post rules out wildcards in the config, so a counter named after user data can never be requested by pattern.
- The server enforces the list. `godev/cmd/telemetrygodev/main.go` `validate` rejects a report naming an unknown program build, version, counter or stack, returning HTTP 400. The client deletes a report that receives a 4xx.

**Sampling.**
- The documentation says: "Once enough users opt in to uploading telemetry data, the upload process will randomly skip uploading for a fraction of reports."
- In the code, each report draws a random `X`. The report is not uploadable if `X > SampleRate`, and a counter is kept only if `X <= Rate` for that counter.
- With `SampleRate` 1 and every counter's `Rate` 1 in the live config, every opted-in report is uploaded today.
- Cox's sizing target: "we only need around 16,000 reports in a given week for 1% accuracy at a 99% confidence level". The documentation repeats that "approximately 16,000 participants would allow for statistically significant measurements".

**What a report contains.** At the pinned commit, `internal/telemetry/types.go` defines a report with these fields:
- `Week` (the end day of the week covered), `LastWeek` (the Week of the previous uploaded report), `X` and `Config` (the version of the upload config used);
- per program: `Program`, `Version`, `GoVersion`, `GOOS`, `GOARCH`, and `Counters` and `Stacks` as name-to-count maps.

Reports cover a week, not a day. In the design post, the week's start day is chosen at random per installation. Cox on weekly aggregation: "it should help reduce privacy concerns by making clear that there is no way to reconstruct any kind of fine-grained trace of user behavior." A copy of each uploaded report is kept locally. The code writes it to the upload directory, which the privacy policy names `os.UserConfigDir()/go/telemetry/remote`.

**What is published.**
- The privacy policy says: "The uploaded reports are also made available as part of a public dataset at telemetry.go.dev."
- The daily merge job (`godev/cmd/worker/main.go` `handleMerge`) writes every uploaded report for a given `Week` into one public file, one JSON report per line. It merges nothing and applies no thresholds.
- Measured here: the files for weeks ending 2026-10-29 to 2026-11-04 held 1,120, 1,090, 1,408, 1,115, 1,055, 1,063 and 1,127 reports, 7,978 in total. Individual reports carry exact counts, for example `"go/invocations":5447`.

**Retention.** No retention period is stated in any Go source read. The public data index still lists files from 2023-08-05 onwards.

**Identity and IP addresses.**
- Cox's design summary: "Uploaded reports do not include user IDs, machine IDs, or any other kind of ID."
- On addresses: "The server would necessarily observe the source IP address in the TCP session uploading the report, but the server would not record that address with the data". This is stated in the 2023 design post. The privacy policy says only that reports go "to a Google server" and are "collected in accordance with the Google Privacy Policy". It makes no statement about IP addresses.
- The upload handler at the pinned commit stores the decoded report under `<Week>/<X>.json` and does not read the remote address. **[unverified]** Whether the hosting platform logs addresses was not checked.

**Re-identification.** Cox reports a concern raised in feedback on the opt-out design: "if you knew that company X was on record as being the only user of a given obscure configuration, you might be able to find their records and learn other things".

**Deletion.** `gotelemetry clear` clears "locally collected telemetry data". No Go source read says anything about deleting uploaded data.

### Mozilla

**Data review and categories.** Source: [wiki.mozilla.org/Data_Collection](https://wiki.mozilla.org/Data_Collection), revision 1257097.

The four categories:
1. "Technical data": "no or little risk of personal identification", for example OS, crashes and errors, version numbers.
2. "Interaction data": engagement with features, likewise "no or little risk of personal identification".
3. "Stored Content & Communications": for example URL history and "general information about their web browsing history (such as TLDs or categories of webpages visited over time)".
4. "Highly sensitive or clearly identifiable personal data". This includes "any data from different categories that, when combined, can identify a person, device, household or account", and location "associated with a persistent identifier, individual or small population cohorts".

Defaults:
- Categories 1 and 2: "Release & Pre-Release - eligible for Default ON."
- Category 3: "Release: Default OFF. Default ON requires prior Trust approval."
- Category 4: "Release & Pre-Release: Default OFF". Any collection "requires prior Trust approval and (i) advance user notice (ii) consent and (iii) an opt-out."
- "Default OFF" means data is collected "only if a user takes an clear, express action to opt-in".

Process:
- Categories 3 and 4 go through a sensitive data review with privacy, legal, security and data sign-offs. The request must include a "privacy analysis that explains what privacy mitigations there are … (e.g. data minimization, OHTTP, etc.)".
- The request form ([mozilla/data-review `request.md`](https://github.com/mozilla/data-review/blob/main/request.md)) asks what questions the data answers, why, what alternatives were considered, the category of each measurement, how long it will be collected, and "Where do you intend to share the results".
- "Every year … survey all of the existing data collection systems … To ensure that it is still necessary and useful to collect a piece of data."

**Publishing.** Source: [wiki.mozilla.org/Data_Publishing](https://wiki.mozilla.org/Data_Publishing), revision 1233508.
- The policy defines aggregation levels. Level 2 is "Dimension-level aggregation w/ minimum bucket sizes … minimum 'bucket' size of population 5,000", with smaller combinations "grouped into 'Other'". Level 3 is "no minimum bucket size".
- For categories 1 and 2, levels 1–3 are allowed: "For low-sensitivity data, we may not require a minimum bucket size". Categories 3 and 4 are limited to levels 1–2: "As sensitivity increases, minimum bucket size becomes increasingly important."
- Geography derived from IP is published only for "cities with a population > 15,000".

**Oblivious HTTP.** Sources:
- [Using Oblivious HTTP in Firefox on Glean](https://firefox-source-docs.mozilla.org/toolkit/components/glean/user/ohttp.html)
- Firefox source at [`5fb56bef`](https://github.com/mozilla-firefox/firefox/tree/5fb56bef1f2d93bf32a9452c4442a6360bc6e3be) (2026-11-12)
- Fastly, [Firefox Partnership Advances Internet Privacy](https://www.fastly.com/blog/firefox-fastly-take-another-step-toward-security-upgrade) (2023-10-12)

Findings:
- The documentation describes OHTTP as "a useful risk mitigation for data collections we do not wish to associate with an IP address". It is offered only for Glean custom pings.
- Such pings must not need "to be associated with an id that is sent without OHTTP … The client_id and other fingerprinting information are explicitly excluded from pings using OHTTP."
- Glean's OHTTP uploader hard-codes the relay `https://mozilla-ohttp.fastly-edge.com/` (`toolkit/components/glean/src/init/viaduct_uploader.rs`). Merino suggestions, new-tab ads and shopping also use `fastly-edge.com` relays.
- Fastly: "Fastly serves as the OHTTP Relay … Fastly never knows what information is in the request itself, and Mozilla never knows any of the metadata about the requester."

**DAP.** Sources:
- Firefox source as above
- Mozilla's archived [PPA explainer](https://github.com/mozilla/explainers/blob/00981c9d2e2ec7d96b4750ecadfcb76f430517dd/archive/ppa-experiment/README.md)
- [divviup.org](https://divviup.org/)

Findings:
- `modules/libpref/init/all.js` sets the DAP leader to `https://dap-09-3.api.divviup.org`, commented "Operated by DivviUp/ISRG". It sets the helper to `https://dap.services.mozilla.com`, "Operated by Mozilla".
- New-tab attribution sends DAP reports through `dap.ohttp.relayURL` = `https://mozilla-ohttp-dap.mozilla.fastly-edge.com/` (`browser/app/profile/firefox.js`, `NewTabAttributionService.sys.mjs`).
- The PPA explainer gives "a number of these reports to be aggregated in a batch (suggested minimum size: 50)". It adds differential-privacy noise with a "suggestion" of epsilon 1. It states: "Privacy is lost if the two organizations collude to reveal individual values."
- **[unverified]** The minimum batch sizes configured on Mozilla's live DAP tasks are not published in any source read.
- Divvi Up describes itself as "built and operated by the Internet Security Research Group". It asks prospective users to "contact our team to learn more about a paid pilot or pricing". No price is published.

### Opt-out tools

**Homebrew.** Sources:
- [docs/Analytics.md](https://github.com/Homebrew/brew/blob/1f6de78efa9e7a9b987cc88e4094e546b17e3124/docs/Analytics.md) at `1f6de78e` (2026-10-29; page `last_review_date` 2026-07-18)
- The same file at [`8b8c5e6e`](https://github.com/Homebrew/brew/blob/8b8c5e6e549b14ef827b9c335d1ff8c857f7c620/docs/Analytics.md) (2021-11-16)
- [Homebrew 4.0.0](https://brew.sh/2023/02/16/homebrew-4.0.0/)
- Issues [#142](https://github.com/Homebrew/brew/issues/142) and [#18479](https://github.com/Homebrew/brew/issues/18479)
- [formulae.brew.sh/analytics](https://formulae.brew.sh/analytics/)

What is collected now:
- Events record the package and tap, selected install options, CI and developer flags, architecture, OS, Homebrew version and whether the default prefix is used.
- "The analytics payload does not contain a user identifier or an IP-address field."
- Retention is "365 days" in InfluxDB, sent to `https://analytics.brew.sh` (`Library/Homebrew/utils/analytics.rb`).

Consent:
- "Homebrew displays a notice before analytics are enabled so a user can opt out before sending an event."
- Users opt out with `brew analytics off` or `HOMEBREW_NO_ANALYTICS=1`.
- `HOMEBREW_ANALYTICS_DEBUG=1` prints the request. It is "not an opt-out mechanism".

Before 2023:
- Events went to Google Analytics with "A Homebrew analytics user ID", generated by `uuidgen` and kept for "a 14 month retention period".
- Homebrew 4.0.0 (2023-02-16) added an EU-hosted InfluxDB that "does not store either anonymised IP addresses or an anonymised user token". Google Analytics was removed and "all existing data" destroyed on 2023-06-16.

Criticism:
- Analytics arrived on by default in April 2016. Issue #142, "Require analytics opt-in rather than make it a blind default", drew 87 comments.
- The maintainer added the first-run notice and a single opt-out command, then wrote: "We will not … be changing analytics to opt-in (in the near future, perhaps ever)".
- A 2024 request (#18479) was closed as not planned. The reply: "opt-in analytics are useless. Opting-in would skew toward a very small group".

Published aggregates:
- Measured here: the 30-day install JSON (`/api/analytics/install/30d.json`, 2026-10-13 to 2026-11-12) has 22,226 rows.
- The smallest count is 1, and 10,887 rows are below 5. No minimum count is applied.

**Next.js.** Sources:
- [nextjs.org/telemetry](https://nextjs.org/telemetry)
- `packages/next/src/telemetry/` in [vercel/next.js](https://github.com/vercel/next.js/tree/38187c536dfd3dd5bb60f1bd914bc046651218b7/packages/next/src/telemetry) at `38187c53` (2026-11-12)
- Issues [#8442](https://github.com/vercel/next.js/issues/8442), [#10713](https://github.com/vercel/next.js/issues/10713) and [#95586](https://github.com/vercel/next.js/pull/95586)

What is collected:
- The page says: "Next.js collects completely anonymous telemetry data … you may opt-out". Fields include the command, version, machine information, plugins, build duration and page count, and MCP tool names with counts.
- "We use telemetry data internally … and will only share de-identified data in the aggregate for business purposes such as marketing."
- Every payload carries `anonymousId`, `projectId` and `sessionId` (`storage.ts`). `anonymousId` is 32 random bytes, generated once and stored. `projectId` is a SHA-256 of the git remote, salted with a per-machine salt "never sent to us" (`project-id.ts`, `storage.ts`). Both are persistent per machine. That is a pseudonym, not anonymity **[inference]**.
- PR #95586 (merged 2026-07-14) added `agentName`, "the detected AI coding agent driving the process (e.g. claude, cursor, codex)".

Consent:
- Users disable telemetry with `next telemetry disable` or `NEXT_TELEMETRY_DISABLED=1`. `NEXT_TELEMETRY_DEBUG=1` prints events instead of sending them.
- The first-run notice is printed once and recorded in `telemetry.notifiedAt`. **[inference]** `storage.ts` does not delay sending until after the notice, unlike Homebrew. This was read in the code, not tested.

Criticism:
- #10713 (2020) reported that `npx next telemetry disable` in a Dockerfile did not stop a later build from re-enabling telemetry.
- No change of consent model was found.

### Thresholds and the small-population problem

**Thresholds in deployed or specified systems.**

| System | Threshold | Unit | Source |
| --- | --- | --- | --- |
| CMS (US Medicare) research outputs | no cell 1–10, nor one derivable from other cells | beneficiaries, events | [ResDAC](https://resdac.org/articles/cms-cell-size-suppression-policy), version 2024-01-26 |
| Mozilla data publishing, level 2 | 5,000, smaller combinations into "Other" | clients | Data_Publishing rev. 1233508 |
| Brave P3A over STAR | "an aggregation threshold of 50 for each layer" | reports | [brave-browser wiki, P3A](https://github.com/brave/brave-browser/wiki/P3A), edited 2026-11-06 |
| Mozilla PPA trial over DAP | "suggested minimum size: 50" | reports in a batch | PPA explainer |
| Protected Audience (Chrome) | "e.g. at least 50 people", given as an example | users | [WICG FLEDGE.md](https://github.com/WICG/turtledove/blob/main/FLEDGE.md) |
| DAP | task parameter; the draft "does not specify how to choose" it | reports | [draft-ietf-ppm-dap-20](https://datatracker.ietf.org/doc/draft-ietf-ppm-dap/), 2026-10-21, §8.6.3 |
| Go telemetry | none; every report is published | — | above |
| Homebrew, Debian popcon | none; published counts of 1 | installs | measured above and below |

**What the specifications say about small batches and fake reports.**

DAP §8.6.3: "If a batch includes too few reports, then the aggregate result can reveal information about individual measurements."

DAP §8.1: "sending known measurements to the Aggregators can allow a Collector to shrink the effective anonymity set by subtracting the known measurements from the aggregate result." DAP's mitigations are client authentication, anonymizing proxies and differential privacy.

STAR (Davidson et al., [arXiv:2109.10074](https://arxiv.org/abs/2109.10074), CCS '22) makes three points:
- It aims at projects "from small hobbyist projects to Web-scale software".
- Sybil attacks "are an unavoidable consequence of building any threshold aggregation system".
- "STAR cannot provide security for small message spaces, since this would allow a malicious aggregation server to enumerate all possible client inputs before it has received them."

**Literature.**
- Sweeney, "k-anonymity: a model for protecting privacy" (2002, [PDF](https://dataprivacylab.org/dataprivacy/projects/kanonymity/kanonymity.pdf)): "A release provides k-anonymity protection if the information for each person contained in the release cannot be distinguished from at least k-1 individuals whose information also appears in the release."
- Machanavajjhala et al., "ℓ-Diversity: Privacy Beyond k-Anonymity" (ACM TKDD 2007, [author copy](https://www.cs.rochester.edu/u/muthuv/ldiversity-TKDD.pdf)): "an attacker can discover the values of sensitive attributes when there is little diversity in those sensitive attributes". The paper calls this the homogeneity attack.
- de Montjoye et al., "Unique in the Crowd" ([Sci. Rep. 3, 1376, 2013](https://www.nature.com/articles/srep01376)): "four spatio-temporal points are enough to uniquely identify 95% of the individuals". Uniqueness "decays approximately as the 1/10 power of their resolution. Hence, even coarse datasets provide little anonymity."
- Rocher et al. ([Nat. Commun. 10, 3069, 2019](https://www.nature.com/articles/s41467-019-10933-3)): "99.98% of Americans would be correctly re-identified in any dataset using 15 demographic attributes", and "even heavily sampled anonymized datasets are unlikely to satisfy the modern standards for anonymization".
- These studies concern data about people, not tool telemetry. They bear on betake by analogy: many low-sensitivity fields together make a record unique **[inference]**.

**Debian popcon names the single-reporter case.** Source: the [popcon FAQ](https://popcon.debian.org/FAQ). "Someone who knows that you are very likely to use a particular package reported by only one person (e.g. you are the maintainer) might infer you are not at home when the package is not reported anymore." Also: "Unofficial and local packages are reported." Measured here: `by_inst.gz` lists 75,726 packages with an install count of 1.

### Transport

**What Oblivious HTTP hides.** Source: [RFC 9458](https://www.rfc-editor.org/rfc/rfc9458).
- "The combination of encapsulation and relaying ensures that Oblivious Gateway Resource never sees the Client's IP address and that the Oblivious Relay Resource never sees plaintext HTTP message content."
- The relay "knows the origin and destination of an Encapsulated Request and Response, yet it does not know the decrypted contents".
- "The Oblivious Relay Resource cannot be operated by the same entity as the Oblivious Gateway Resource."
- "Oblivious HTTP uses a one-to-one mapping between Oblivious Relay and Gateway Resources." A project cannot reuse a relay configured for someone else's gateway.
- "Traffic analysis that might affect these properties is outside the scope of this document."
- "the content of requests might be used by a server to correlate requests". OHTTP does not help when the payload itself identifies the sender.
- DAP §8.4 recommends the same arrangement: "Clients submit reports to an anonymizing proxy server which would then use Oblivious HTTP [RFC9458] to forward reports". It notes that a report's timestamp "may help an attacker to deduce which Client generated it".

**Relays a small project could use.**
- [Fastly OHTTP Relay](https://docs.fastly.com/products/oblivious-http-relay) (page updated 2023-05-31): "you must contact Fastly at sales@fastly.com to begin the onboarding process". Billing is "based on a combination of bandwidth (per GB) and requests (per 10,000)". Configuration changes go through Fastly support, and "You will not be able to log any personally identifiable information".
- [Cloudflare OHTTP Relay](https://developers.cloudflare.com/privacy-gateway/) (formerly Privacy Gateway) "is currently in closed beta – available to select privacy-oriented companies and partners".
- **[unverified]** This report found no relay offered free or self-serve to small projects. Search engines rate-limited automated queries, so the search was not exhaustive.

**What stays visible without a relay.**
- Go's design post says its server would see but not record the address. Homebrew's InfluxDB stores no IP.
- Popcon names the remaining exposure. Encryption "still reveals that a particular host is running Debian or a derivative; and the administrators of the popcon server can associate submissions with a source IP address". It offers Tor ("if USETOR is set to 'maybe' or 'yes' … the submission will be made over Tor").

### Receivers and publication

| Project | Operator | What is published | Raw retention | Source |
| --- | --- | --- | --- | --- |
| Go | Google ("a Google server") | every report, daily, plus charts | none stated; files from 2023-08-05 still listed | above |
| Homebrew | Homebrew; InfluxDB at `analytics.brew.sh` | aggregates and JSON; counts down to 1 | 365 days | above |
| Debian popcon | Debian | daily summary "does not include uuids" | "a maximum of 20 days or until the host sends a new report" | popcon FAQ |
| Mozilla | Mozilla | reviewed datasets, aggregation levels above | not examined | Data_Publishing |

Popcon is off by default: its debconf question `popularity-contest/participate` has "Default: false" (`debian/templates` in popularity-contest 1.79, via [sources.debian.org](https://sources.debian.org/src/popularity-contest/1.79/debian/templates/)). It identifies each host by "a random 128bit uuid … used to track submissions issued by the same host".

**Running cost.**
- **[unverified]** No source read states what any of these receivers costs to run.
- Cox's 2023 storage estimate for Go: "at most 80 MB" per week compressed, "or at most 4 GB for an entire year's worth of uploads", at 16,000 reports a week.

### Deletion and identity

| Project | Identifier sent | What users are told about deleting sent data |
| --- | --- | --- |
| Go | none | nothing; `gotelemetry clear` is local only |
| Homebrew since 2023 | none | nothing |
| Homebrew before 2023 | per-install UUID | nothing; Homebrew later destroyed the data |
| Next.js | `anonymousId`, salted `projectId`, `sessionId` | nothing |
| Debian popcon | per-host UUID | nothing; raw reports expire after 20 days |
| Mozilla OHTTP pings | `client_id` excluded | not examined |

No project read tells users that what was sent cannot be deleted. The projects without an identifier make the claim of anonymity and stop there.

## The issue's questions

Each section gives the evidence, the options, and a recommendation. The recommendations are this report's and are kept apart from the evidence.

### Crowd size

**Evidence.**
- betake has one known deployment, its author's, and a private repository. Any batch that arrives is attributable to its author, whatever its counts. Popcon's FAQ describes this case for a package "reported by only one person".
- Go considers about 16,000 weekly reports enough for 1% accuracy and had 7,978 for the week measured.
- Deployed thresholds for aggregate-only receivers are 50 (Brave, PPA, the Protected Audience example). Fake reports defeat any threshold when honest senders are few (DAP §8.1, STAR).

**Arithmetic.** Let *N* be the number of opted-in installations sending for a period. Let *p* be the share of them that hit a given bucket in that period. The number of senders in the bucket is then Binomial(*N*, *p*). A per-bucket minimum of *k* senders keeps the bucket with probability P(X ≥ *k*). The smallest *N* for which a bucket survives in at least half of periods is about *k*/*p*:

| *p* \ *k* | 5 | 10 | 20 | 50 |
| --- | --- | --- | --- | --- |
| 0.5 | 9 | 19 | 39 | 99 |
| 0.2 | 24 | 49 | 99 | 249 |
| 0.1 | 47 | 97 | 197 | 497 |
| 0.05 | 94 | 194 | 394 | 994 |
| 0.01 | 467 | 967 | 1,967 | 4,967 |

For survival in 90% of periods, multiply by roughly 1.2–1.6. For example, *p* = 0.1 and *k* = 10 needs 140, and *p* = 0.01 and *k* = 50 needs 5,920. The table was computed exactly from the binomial.

How these numbers apply:
- *k* counts senders, not events. One installation that hits an error 40 times is still one sender. Without an identifier, the receiver can count senders only if each report contributes at most once to a bucket.
- "Most buckets survive" depends on the spread of *p* across the upload list, which only #463's rollups can show. That measurement remains to be run.
- *N* counts opted-in senders, not installations. Cox's guesses for opt-in rates were "as low as a few percent", and "happy to get 10%". They are guesses, not measurements.

**Options.**
- (a) Not yet: #463 stays local and the issue records a reopen condition.
- (b) Send now in the Go form and accept that every payload is attributable to its sender.
- (c) Send to an aggregate-only receiver with a minimum count. At *N* = 1, every bucket is suppressed for any *k* ≥ 2, so nothing is learned.

**Recommendation.** (a). Reopen when all three of the following hold, each checkable without telemetry:
1. betake is distributed to people other than its author. There is a public repository, a release channel, or another install route.
2. There is evidence from that channel of at least *N*<sub>open</sub> distinct installations active in one week, for example release downloads or a package index's install counts. *N*<sub>open</sub> = *N*<sub>send</sub> / *r*, where *r* is an assumed opt-in rate (0.1 unless better evidence exists). *N*<sub>send</sub> is the smallest *N* at which the uniqueness test below passes for the least common row the consumers need. With the first table's numbers, *k* = 10 and *p* = 0.1 give *N*<sub>send</sub> ≈ 100 and *N*<sub>open</sub> ≈ 1,000.
3. The uniqueness test below has been run on #463's rollups, the coarsening it requires has been applied, and the resulting *p* values have been substituted for the illustration in point 2.

### Consent

**Evidence.**
- Go: off by default (`local`), one command per mode, prompts from gopls, and nothing collected before the opt-in date is uploaded.
- Mozilla's "Default OFF" requires "a clear, express action".
- Homebrew and Next.js are on by default with a first-run notice. Both drew sustained objections; Homebrew answered by adding the notice and a single opt-out command.
- Cox: opt-in costs a continuing "campaign" and raises each sender's share.

**Options.**
- Off by default with one command and a single offer at setup, as the issue proposes.
- Add Go's `local` distinction (collect locally, never send) as the default. #463 already provides it.
- Add Go's as-of rule.

**Recommendation.** Off by default, one command on and off, offered once at setup. Adopt the as-of rule: send only periods that start after opting in. Without it, data recorded under the local-only promise would leave the machine.

### Seeing what is sent

**Evidence.**
- Go keeps a copy of every uploaded report under the telemetry directory, and `gotelemetry view` charts local data.
- Homebrew and Next.js offer a debug variable that prints events. Next.js's debug mode does not send; Homebrew's does.
- Go's design post: "The aim of both these directories (including their naming) is to make the system's overall operation as transparent as possible."

**Options.**
- A log of every payload exactly as sent, with its send time and destination.
- A command that shows the next payload, built by the same code that sends it.
- A dry-run mode.

**Recommendation.** Keep a local log of each payload byte-for-byte as sent, plus a command that prints the next payload from the same builder. Nothing is shown unasked. The as-of rule and the upload list make the next payload predictable.

### Content and minimum counts

**Evidence.**
- Go sends only counters named in an upload config that changes through a public proposal. Its server rejects anything else. Strings must be "already known to the collection server", and stacks come only from released, unmodified builds.
- Go publishes raw reports with no minimum.
- Mozilla allows category 1–2 data to be published without a minimum bucket. It requires minimums of 5,000 for its level-2 aggregates of sensitive dimensions.
- Aggregate-only systems use 50 (Brave, the PPA trial, the Protected Audience example). CMS suppresses 1–10 for health data.

**The working rule changes what a minimum can do [inference].** Under "send only what could be published", each payload must be safe to publish on its own. A per-bucket minimum is applied by a receiver to the aggregates it publishes. It does nothing for a payload that is itself publishable, or that the receiver can see. Two coherent designs follow:

- **A. Go form.** Payloads are published as received. Protection comes only from what a payload can contain and from how many senders share each payload. The test is payload uniqueness, below. No per-bucket minimum.
- **B. Aggregate-only form.** The receiver cannot see individual payloads (DAP, STAR) and publishes only buckets with at least *k* senders. This needs two non-colluding operators (DAP) or STAR's model. STAR is insecure for small message spaces, and enum rollups are one. Both are open to fake reports when honest senders are few.

**Recommendation.**
- Form A, with the upload list kept in the repository and enforced on both ends, as Go does.
- The betake version and skill hash may only take values from a published list of released versions and skill texts. A locally edited skill has a hash no one else shares, which makes it an identifier. Go excludes modified tools and unknown versions for the same reason.
- Prefer weekly periods to daily ones for sending, as Go does.
- Cap each payload's contribution to a bucket, as a presence flag or a capped bucket, so that counts measure senders.
- No per-bucket minimum on the payload. If charts or summaries are derived from the payloads, a publication minimum of *k* = 10 senders, following CMS's 1–10 rule, is a reasonable floor for those derived views. It adds nothing for the raw payloads.

### Identity

**Evidence.**
- Go and Homebrew send no identifier. Homebrew dropped its UUID in 2023.
- Mozilla excludes `client_id` from OHTTP pings.
- Next.js and popcon send persistent random identifiers.
- No project tells users that sent data cannot be deleted.
- Go reports carry `LastWeek`, the date of the previous report. It is not an identifier, but it is one more field shared between a sender's consecutive reports **[inference]**.

**Options.**
- No ID, as proposed.
- A per-period random ID, which allows nothing a no-ID design does not.
- A persistent ID, which allows deletion but links every payload.

**Recommendation.** No ID, and no field that links one payload to the previous one. The opt-in text should say plainly that what is sent is published, carries no identifier, and cannot be deleted or withdrawn. Turning sending off stops future payloads only. This is a step beyond what Go, Homebrew and Next.js tell their users.

### Receiver

**Evidence.**
- Go publishes every report daily from Google's infrastructure, with no retention period stated.
- Homebrew keeps raw events 365 days and publishes aggregates.
- Popcon keeps raw reports at most 20 days and publishes a daily summary.
- No running cost is published by any of them. Divvi Up offers only paid pilots on request.

**Options.**
- A public dataset written by a minimal endpoint that validates payloads against the upload list and appends them to public files (Go's design).
- An aggregate-only service (Divvi Up).
- Nothing.

**Recommendation.** A public dataset or nothing, as proposed. Under form A, the receiver validates each payload against the upload list, rejects anything else, and publishes what it accepts unchanged. Raw and published data are then the same thing, so the receiver holds nothing private except transport metadata. State a retention period in the opt-in text; Go states none, which leaves users guessing. Who operates the receiver, and at what cost, remains open: no source gives a figure.

### Transport

**Evidence.**
- OHTTP hides the client address from the gateway, but the relay sees it and knows the destination. The relay and gateway must be different entities, and a relay serves one gateway.
- Fastly's relay requires a sales onboarding and is billed by usage. Cloudflare's is in closed beta. Mozilla's relay serves Mozilla's gateways.
- Popcon's alternative is optional Tor.
- With one sender, hiding the address hides nothing, because the content already attributes the payload **[inference]**.

**Options.**
- OHTTP through a contracted relay.
- Tor where installed, as popcon does.
- Direct HTTPS, with a receiver that does not store addresses and says so.

**Recommendation.** Decide this when the crowd condition is met, not now. Before then the address adds nothing to what the content already reveals. At reopening:
- Prefer OHTTP if a relay operator independent of the receiver can be contracted.
- Otherwise, use a receiver whose published source does not record addresses, and state that the hosting provider sees them.
- Randomise send times within the period, since timing is outside OHTTP's protection (RFC 9458) and timestamps can identify senders (DAP §8.4).

### Use

**Evidence.**
- Go approves a chart only if it serves "a specific purpose, with actionable outcomes" and can produce "statistically significant" measurements.
- Mozilla's form asks what questions the data answers and what alternatives were considered, and it reviews every collection yearly.
- The Recording decision already requires a named consumer for every field.
- Statistical power limits use. A before-and-after comparison of two skill hashes needs enough payloads for each hash; Go's own target is 16,000 a week for 1% accuracy.

**Recommendation.** Each upload-list entry names its consumer (skill prose evaluation, the post-handoff and download rules, or benchmark priorities) and the decision it informs. It also names the number of payloads that decision needs. An entry that has not informed a change within a stated period is removed, as #463 does for local fields.

## Uniqueness test

This is a specification to run once #463's exportable rollups exist. It uses one installation's data, so it bounds the problem from one side only. If one installation's periods are distinguishable from each other, then installations are distinguishable from each other at least as easily **[inference]**. Passing it is necessary, not sufficient.

**Input.** Seven or more consecutive days of #463's rows typed exportable, from one installation, after raw-record expiry has run. Local-only rows are excluded.

**Unit.** A payload is everything that would be sent for one period: the set of (rollup, key columns, value) rows for that period. The period is a day, and a week once coarsened.

**Measures**, reported for each coarsening step:
1. **Unlisted values.** Count rows whose betake version or skill hash is not in the released list. Must be 0.
2. **Distinct payloads.** The number of distinct payloads among the periods, and the size of the largest group of identical periods.
3. **Row frequency.** For each (rollup, key, value) row, the share of periods in which it appears. This estimates *p* for the crowd-size table.
4. **Rare rows.** Rows appearing in exactly one period. Each makes that period's payload unique.
5. **Linking rows.** Rows with low frequency that appear in consecutive periods. They link one payload to the next.
6. **Value space.** The number of distinct payloads the upload list allows under the current coarsening. If this is small relative to *N*, payloads repeat. STAR's warning means a small space also lets an attacker enumerate inputs; that is harmless under form A, where everything is public.

**Coarsening steps**, applied in order and re-measured after each:
1. Time: day → ISO week.
2. Counts: exact → presence, or capped buckets such as {0, 1, 2–4, 5+} per payload.
3. Durations and gaps: reduce to at most three buckets.
4. Rare codes: fold error codes and next-command values below a frequency floor into `other`, as Mozilla's level 2 folds small combinations.
5. Dimensions: replace a rollup's next command with its command family, or drop a key column.
6. Split the payload into single-row reports, sent at random times within the period. This changes the unit from payload to row: each row is then judged only by its *p* in the crowd-size table. It depends on the transport not linking reports.
7. If the consumers' rows cannot pass after step 6, do not send them.

**Pass condition**, proposed:
- Measure 1 is 0.
- After coarsening, no period's payload is unique among the installation's periods.
- No rare or linking rows remain.
- Each row the consumers need has a *p* that, with the crowd-size table, gives an *N*<sub>send</sub> the project can name.

These thresholds are a proposal for the grilling session, not drawn from a source.

## Not verified

- What any telemetry receiver costs to run. No source states it.
- Go's retention period for uploaded reports, and whether its hosting logs source addresses.
- The minimum batch sizes on Mozilla's live DAP tasks. Only the archived explainer's suggested 50 was found.
- Divvi Up's prices and default minimum batch size.
- Whether any OHTTP relay is available free or self-serve to a small project. The search was limited by rate-limited search engines.
- Whether Next.js sends events in the same run as its first notice. This comes from reading `storage.ts`, not from a test.
- Whether the literature's uniqueness results hold for tool telemetry. Applying them here is inference.
