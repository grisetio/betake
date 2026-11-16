# Ideas: pacing and reputation

Date: 2026-10-30. This is research: evidence, ideas and a recommendation, not requirements. It belongs to the October 2026 vision ideas round. Its theme is how the broker, never the calling agent, schedules all traffic for the most throughput while keeping reputation (L4) intact. The criterion is chance of success: coverage of each detection level today and durability as detection evolves, with runtime cost and detection risk counted, and simplicity only breaking ties.

## Summary

- **The journal shows no rate effect at today's pacing.** Over 3 days, 5,451 page loads, 86 sessions and 803 sites, the challenge rate stayed between 1.2% and 1.9% whether the egress had carried 0 or more than 40 loads in the previous minute, with peaks of 112. A model within each site finds no effect of spacing or egress rate. A pooled model finds the *opposite* sign, because the breaker and agents' habit of abandoning challenged sites decide which loads exist. Any model fitted naively to this journal learns that more traffic is safer.
- **Most hard outcomes are decided before pacing can act.** 37 of 83 challenges were the first load of that site in the journal. All 3 DataDome loads and both Akamai loads were blocked on an isolated first touch, hours to days apart. No rate policy changes a first touch, and no per-site or per-vendor bucket would have prevented any of them.
- **Clustering follows the session, not the egress.** After a challenge on another site of the same vendor in the previous 10 minutes, a load was challenged 47% of the time when that earlier challenge came from the same session, against 21% otherwise. When it came from another session, the rate was 26% against 23%. Here that is the task choosing protected sites, not reputation spreading. DataDome, the vendor where the [engine matrix](../engine-matrix-2026-10.md#ip-effect) saw egress-wide spread, has only 3 loads here.
- **Search is a pacing bottleneck, not a detection one.** Search was 36% of page loads and caused 77% of all pacing wait: 2,179 of 2,847 seconds, all on DuckDuckGo. DuckDuckGo ran at the bucket's ceiling of about 30 queries a minute, up to 450 in an hour, with no genuine challenge in 1,923 browser loads. The only two search "challenges" were false positives from the bare `datadome` pattern in `page_classifier.py` matching query text (#230). They opened the breaker on both engines within one second, and 23 searches failed with `site_cooling_down` over the next 15 minutes.
- **#226's egress cap would have been ruinous.** Replaying the journal through #226's proposed 20 navigations a minute delays 69% of loads, by 9.6 minutes on average and 40 minutes at the 95th percentile. Vendor buckets alone delay 0.9% of loads.
- **The journal cannot yet support a per-vendor model.** It records the vendor only on challenged loads, so a vendor's admitted loads are invisible and no per-vendor rate has a denominator. It also ignores `Retry-After`.
- **Reputation is not a congestion-control problem.** TCP's loss signal is cheap, frequent and forgotten quickly. A challenge is rare, expensive, remembered for hours or days, shared across a vendor's customers and with the user, and only appears after the hidden score has already moved. AIMD and BBR-style probing find the limit by crossing it, which [the decisions](../../decisions.md#site-pacing-and-challenges) rule out on the user's own address.

**Recommended stack** (details in [Recommended stack](#recommended-stack)):

1. **Fallback and baseline:** today's per-site bucket and breaker, unchanged.
2. **Server signals:** honour `Retry-After` and the RateLimit fields.
3. **Scheduler shape:**
   - work-conserving deficit round-robin across sessions, with priority classes;
   - a wait estimate on every reply;
   - search as a shared budget across engines and sessions.
4. **Admission control by vendor belief:** decide *whether* to spend reputation on a vendor, not how fast. It uses a small hidden-state filter per vendor and egress, fed by passive vendor detection on every load and by the names of cookies the profile already holds.
5. **Loosening:** only through conservative, propensity-logged challengers, judged offline by doubly robust evaluation before promotion.

Federated statistics, offline RL and model-predictive control over a POMDP remain options. None of them fits a single-user dataset yet.

## Dataset

The local operational journal, read-only, from its first page-load record at 2026-10-26 21:45 UTC to 2026-10-30 00:00 UTC. Only aggregates appear here: no domains other than the two search engines and vendor names, and no raw rows. Earlier days hold request events but no page-load classes. The window includes deliberate stress: #102's protected-site dogfood on 2026-10-27, and research fan-outs on 2026-10-29, which ran up to 10 concurrent sessions and 1,559 loads in one hour.

| Measure | Value |
| --- | --- |
| Page loads | 5,451 (search 1,963, fetch 3,204, open 235, other 49) |
| Sessions, sites | 86 sessions, 803 distinct registrable domains |
| Loads in the previous 60 s, egress-wide | median 32, p90 75, max 112 |
| Sessions active in the previous 60 s | median 3, max 10 |
| Challenged or blocked | 83 (1.5%), after removing 2 search false positives |
| of which cleared automatically | 28, all Cloudflare |
| of which first touch of the site | 37 |
| Pacing waits | 1,179 waits, 2,847 s; DuckDuckGo alone 612 waits, 2,179 s |
| Breakers in the table | 40 sites, highest level 4 |

Challenges by vendor:

| Vendor | Sites | Challenged or blocked | Hard (not cleared) | First touch |
| --- | --- | --- | --- | --- |
| Cloudflare | 25 | 54 | 26 | 22 |
| Origin or WAF (403, 429) | 9 | 18 | 18 | 6 |
| reCAPTCHA | 3 | 5 | 5 | 3 |
| DataDome | 3 | 3 | 3 | 3 |
| Akamai | 2 | 2 | 2 | 2 |
| Unidentified | 1 | 1 | 1 | 1 |

A per-vendor *rate* cannot be computed. A site is attributed to a vendor only once it has been challenged, so the sites that vendor protects and that admitted live-web are counted as unprotected. This selection also makes the challenge rate on any first touch look higher for "known" sites than it is.

### Rate effects

Challenge rate by egress loads in the previous minute, all non-search loads:

| Loads in previous 60 s | Loads | Challenged | Rate |
| --- | --- | --- | --- |
| 0–2 | 314 | 6 | 1.9% |
| 3–9 | 650 | 8 | 1.2% |
| 10–19 | 810 | 10 | 1.2% |
| 20–39 | 1,510 | 22 | 1.5% |
| 40 and more | 2,167 | 37 | 1.7% |

Discrete-time hazard models, the logistic form of a Cox model with one row per load:

- **Pooled, all non-search loads.**
  - First touch raises the log-odds by +0.61 (p = 0.03).
  - A challenge anywhere in the previous 10 minutes raises them by +0.76 (p = 0.01).
  - The log of same-site loads in the previous 10 minutes *lowers* them: −0.37 (p = 0.02).
  - The log of the egress rate has no effect: −0.09, CI spans zero.
- **Site fixed effects, repeat loads on the 25 sites with both outcomes.** There are 290 loads and 41 challenges. The log gap since the last same-site load (−0.03, p = 0.74), the egress rate (−0.40, p = 0.21) and a recent challenge (p = 0.31) show no effect.

The negative same-site coefficient is the logging policy talking. A challenge opens the breaker, so a challenged site gets no loads for 10 minutes or more. Agents also stop using sites that challenge them. Sites that admit freely accumulate traffic. Together, these make heavy same-site traffic look protective. This is the central data problem for every learned idea below: the journal is generated by a deterministic policy, so the outcome of any different policy is unobserved, and the variation that exists is chosen by agents for reasons tied to the outcome.

### Clustering

- **Same-vendor clustering, by source session.** Over known-vendor loads, a challenge on another site of the same vendor in the previous 600 s raises the challenge rate from 21% to 47% when it came from the same session (34 loads). It raises the rate from 23% to 26% when it came from another session (94 loads).
- **Cleared challenges as an early signal.** On Cloudflare sites, a load that was challenged and cleared automatically was followed by a hard challenge on the same site within the hour 36% of the time (11 loads), against 43% after an admitted load. Cleared challenges are no measurable precursor at this sample size.
- **Sharing cooldowns across a vendor's sites.** If a hard block from a vendor had also cooled that vendor's other known sites for an hour, it would have refused 18 admitted Cloudflare loads to avoid 6 challenged ones. On origin and WAF sites it would have refused 64 admitted loads to avoid 3. Origin 403 and 429 responses are per origin and must never be shared. No DataDome or Akamai load was affected, because each of their sites appeared once.

### Search

- **Volume.**
  - DuckDuckGo served 1,923 loads to 69 sessions.
  - The busiest session sent 24% of them and the busiest five 45%.
  - Loads per active minute: median 5, p99 30, max 31. The maximum is the bucket's ceiling of a 2 s gap with a burst of 3.
  - Busiest hour: 450 loads, on 2026-10-29 14:00 UTC.
  - Bing served 40 loads, only as a fallback.
- **Challenges.** There was no genuine challenge in the browser, including after the 2026-10-29 17:33 UTC hour in which a scripted, non-browser query from the same egress received DuckDuckGo's image challenge (#102 comment). The engine challenged the scripted client and kept admitting the browser profile on the same address. That points to the client and profile rather than egress volume alone.
- **Waits.** Search queueing reached p99 7.2 s and max 102 s. The site bucket is broker-wide, so search is paced across sessions. It is not *budgeted*:
  - no long-window quota per engine;
  - no fairness between sessions;
  - no shared results between sessions asking the same thing;
  - when one engine cools down, the full rate spills onto the other.

### Policy replay

The journal's arrival stream was replayed through each candidate scheduler as an open-loop simulation. Each load starts at the earliest moment when every bucket it draws on has a token. The schedule is work-conserving across sites, and limits are the ones each proposal names. Open-loop replay overstates queueing, because real agents would issue fewer requests while waiting. The order of magnitude stands.

| Policy | Mean added delay | p95 | p99 | Max | Loads delayed > 1 s | Search p95 | Wait-hours over 3 days | Challenged loads delayed |
| --- | --- | --- | --- | --- | --- | --- | --- | --- |
| P0 site buckets (today) | 0 s | 0 s | 0.3 s | 0.1 min | 0.2% | 0.2 s | 0 | 0 of 83 |
| P1 #226: site, vendor (DataDome 1 per 30 min, others 2 per 60 s), egress 20/min | 575 s | 2,405 s | 2,735 s | 47.7 min | 69.4% | 2,098 s | 871.5 | 61 |
| P2 vendor buckets only, map learned online | 1.2 s | 0 s | 0.7 s | 7.4 min | 0.9% | 0.2 s | 1.8 | 19 |
| P3 egress 60/min only | 17 s | 139 s | 169 s | 2.9 min | 15.7% | 140 s | 25.7 | 18 |
| P4 egress 120/min only | 0 s | 0 s | 0.3 s | 0.1 min | 0.2% | 0.2 s | 0 | 0 |

With a vendor map known in advance ("oracle"), P1 delays 66 challenged loads instead of 61, and every other figure moves by under 1%. A delayed challenge is not a prevented one: on this journal, no evidence says that a delay would have changed any of those outcomes.

## Framing: what pacing can and cannot buy

| Level | Does the scheduler move it? |
| --- | --- |
| L1 Environment | No. A fingerprint is the same at any rate. |
| L2 Event heuristics | Within a page only: input timing belongs to actions, not to the navigation scheduler. |
| L3 Behavioural ML | Partly. Request cadence, inter-arrival regularity and navigation path are features of session-level models. Jitter and arrival paths are scheduler outputs. |
| L4 Reputation | Yes, and this is the scheduler's whole domain: the volume and burstiness each IP, profile and account shows each vendor over minutes to days, shared across that vendor's customers. |
| L5 Attestation | No. |

Seen as control, L4 differs from network congestion in five ways that decide which ideas work:

1. **Rare loss.** About 1.5% of loads here. On hostile vendors, by contrast, outcomes are near-deterministic.
2. **Expensive loss.** One challenge can cost the user's own reach on every site of that vendor, and cost account standing.
3. **Long memory.** The engine matrix saw DataDome admit only after pauses of 35 minutes or more. #102 resets a two-day quiet window after a handful of plain-HTTP requests.
4. **Latent state.** The vendor's score moves before any challenge is visible.
5. **Confounding.** Outcomes mix fingerprint, profile history, navigation path and rate, and vendors retrain without notice.

Ideas that need many cheap losses fail on points 1 to 3. Ideas that learn from logged outcomes fail on point 5 unless the logging changes.

## Ideas

Each idea lists the levels it covers, the mechanism, runtime cost, data needs, risks, and the cheapest decisive validation.

### 1. Nested token buckets per site, vendor and egress

- **Levels:** L4. The durability is moderate: buckets encode today's guesses and do not adapt.
- **Mechanism:**
  - Each navigation draws from its site's bucket, its vendor's bucket and the egress bucket, in a hierarchical token bucket such as HTB or GCRA.
  - Work-conserving across sites.
  - A per-account tier, as today.
- **Runtime cost:** negligible: O(1) per navigation, a few hundred bytes per key.
- **Data:** a vendor for each site, which the journal lacks except on challenged sites (see [What to measure](#what-to-measure)), and a value per budget, which no data supports.
- **On our journal:**
  - Vendor buckets cost little: 0.9% of loads delayed.
  - A low egress cap costs enormously: 20 a minute is P1 above.
  - Neither prevents a first-touch block, which is where the hard vendors acted.
- **Risks:** an egress cap low enough to matter for reputation destroys machine speed. A Cloudflare vendor bucket would throttle a large share of the web, while Cloudflare's rate limits are per zone and its bot score is a network-wide model unaffected by our spacing ([rate limiting](https://developers.cloudflare.com/waf/rate-limiting-rules/), via #226).
- **Validation:**
  - Done offline here for cost.
  - Benefit needs #226's experiment 4, vendor coupling on a disposable egress.
- **Verdict:**
  - Keep site buckets.
  - Add a vendor bucket only for vendors with cross-customer IP reputation (DataDome, HUMAN, Kasada, Akamai) once vendor detection exists.
  - Make an egress bucket a high safety ceiling (120 a minute costs nothing on this journal), never a reputation tool.

### 2. AIMD per site or vendor

- **Levels:** L4. Its coverage collapses whenever loss is expensive.
- **Mechanism:** additive increase of rate on clean loads, and multiplicative decrease on a challenge. The breaker is already the multiplicative decrease.
- **Runtime cost:** negligible.
- **Data:** none beyond outcomes.
- **On our journal:** DuckDuckGo had 1,923 clean loads, so AIMD would raise its rate past 30 a minute until the engine challenged. The same holds for every clean site, the user's account sites included. It finds the limit by crossing it, from the user's address. That is the exact behaviour the decisions forbid.
- **Risks:** it reliably produces the event we optimise against, and on shared-reputation vendors the damage lands on other sites and on the user.
- **Validation:** none needed; the argument is structural.
- **Verdict:**
  - Reject for detection outcomes.
  - Acceptable only for explicit, cheap, short-memory server signals, which is idea 4.

### 3. BBR-like probing and passive congestion marks

- **Levels:** L4.
- **Mechanism:** estimate the "bottleneck" from a delay or mark signal that comes before loss, as BBR models delivery rate and RTT (Cardwell et al., ACM Queue 2016). Candidate marks:
  - challenges cleared automatically;
  - vendor cookie refreshes, by name only;
  - rising time to first byte;
  - 403s on subresources;
  - a vendor's challenge script loading on an admitted page.
- **Runtime cost:** small; the tab already holds these signals.
- **Data:** cleared challenges are in the journal. The others are not recorded.
- **On our journal:** cleared Cloudflare challenges did not precede hard ones (36% against 43%, 11 cases).
- **Risks:**
  - Probing upward is AIMD's flaw again.
  - Marks a vendor controls can be removed or inverted without notice.
- **Validation:** log the passive marks for two weeks, then test whether any mark predicts a hard challenge on the same vendor within an hour, by AUC with a site-blocked split.
- **Verdict:** use marks only to *slow down* earlier, never to probe up. Their value is unproven.

### 4. Honour the server's own rate signals

- **Levels:** L4 for origins and WAFs. It is the most durable idea here, because it follows the standards.
- **Mechanism:**
  - On 429 or 503 with `Retry-After` (RFC 9110), cool that site for exactly the stated time, or longer if the breaker says so.
  - Read the `RateLimit-Policy` and `RateLimit` fields ([draft-ietf-httpapi-ratelimit-headers](https://datatracker.ietf.org/doc/draft-ietf-httpapi-ratelimit-headers/), WG draft as of 2026-05) and keep under the advertised quota.
  - Google's crawlers slow a whole hostname on many 500, 503 or 429 responses and recover as errors fall. On 2026-10-06 Google documented `Retry-After` for this ([reduce crawl rate](https://developers.google.com/crawling/docs/crawlers-fetchers/reduce-crawl-rate)).
- **Runtime cost:** negligible. The headers are in responses already received.
- **Data:** the journal saw 7 HTTP 429 blocks and 11 403 blocks. `src` reads neither header today, so every 429 gets the generic 10-minute cooldown.
- **Risks:** small. A long `Retry-After` is the site's explicit request.
- **Validation:** a loopback fixture returning 429 with `Retry-After` and RateLimit fields; assert the cooldown and the agent's message.
- **Verdict:** ship it. This is the cheapest true reduction in reputation risk available.

### 5. Survival and hazard models of challenge risk

- **Levels:** L4, plus the L3 cadence features if they are included. Durability is low unless refitted continuously.
- **Mechanism:**
  - A hazard of challenge per load, conditioned on request history.
  - The history: same-site and same-vendor counts over several windows, time since the last load, time since the last challenge, and first touch.
  - Model forms: Cox with vendor frailty, a Weibull time-to-challenge under cumulative load, or the discrete-time logistic form used above.
- **Runtime cost:** microseconds per evaluation.
- **Data:** hundreds of events per vendor. The journal holds 83 events, 54 of them Cloudflare, and no denominators per vendor.
- **On our journal:** the pooled fit has the wrong sign and the within-site fit is flat (see [Rate effects](#rate-effects)).
- **Risks:** a confounded model drives the scheduler towards more traffic. It is the most dangerous idea if adopted on today's data.
- **Validation:** refit after the measurement changes, with site fixed effects and propensity-logged variation (idea 9). Accept only if the rate coefficient is stable across two disjoint weeks.
- **Verdict:** use it as an analysis tool, not as a controller.

### 6. Bayesian online estimation per vendor

- **Levels:** L4. It is durable because beliefs update with every outcome.
- **Mechanism:**
  - A hierarchical Beta–Binomial on the challenge probability for each vendor and egress, split into first touch and repeat.
  - A shared prior across vendors, and a forgetting factor so old outcomes fade.
  - A posterior predictive gives P(challenge) for the next load before it is sent.
- **Runtime cost:** negligible: two numbers per cell.
- **Data:** outcomes with denominators, which needs passive vendor detection.
- **On our journal:**
  - Every first touch: posterior mean 4.7% (95% CrI 3.3–6.2%), from 37 of 801.
  - DataDome on this egress: 3 of 3 blocked. With the engine matrix's 87 of 100 challenged as prior evidence, the posterior predictive for the next DataDome load is above 85%.
- **Risks:** a small sample per vendor, mitigated by the hierarchy. The vendor map must be right.
- **Validation:** offline replay of the journal as a prequential (predict-then-update) log score against a constant-rate baseline. It needs no new traffic.
- **Verdict:** recommended as the belief layer under idea 7.

### 7. Admission control: maximise throughput subject to a bound on P(challenge)

- **Levels:** L4, durable while outcomes stay observable.
- **Mechanism:**
  - Treat each navigation as spending a risk budget.
  - Admit a load if its predicted P(challenge), plus the risk already spent in the vendor's window, stays under ε. Otherwise hold it until the belief decays, or refuse it with an explanation.
  - This is a chance-constrained schedule, or Bandits with Knapsacks with risk as the knapsack (Badanidiyuru, Kleinberg and Slivkins, FOCS 2013).
  - Where P(block) is near 1, the throughput-optimal action is not "slower" but "not at all from here". The agent gets an immediate, typed answer: this site is behind a vendor that blocks this egress; skip it or hand it over.
- **Runtime cost:** negligible.
- **Data:**
  - idea 6's posteriors;
  - a site's vendor *before* its first load. The names, never values, of cookies the persistent profile already holds for that site give it for every site the profile has visited. A map learned only from loads cannot know a new site's vendor.
- **On our journal:**
  - Take ε = 20% per vendor and a 24-hour memory.
  - If each site's vendor had been known before the load, the second DataDome load, 19 hours after the first, would have been refused instead of blocked. The third, 40 hours later, would have been admitted as a fresh probe.
  - With the vendor learned only from loads, none of the three is refused, because each was a different site's first touch.
  - No admitted load was refused either way, because no other load went to those vendors.
  - On Cloudflare and unprotected sites the posterior stays far under ε, so it adds no delay.
- **Risks:**
  - Refusing early loses an admission that a cooled vendor might have granted.
  - That mostly happens after a quiet window, which the belief's decay must capture.
  - ε is a user preference, the same question as #226's "how much of your reach should agents spend".
- **Validation:** replay with priors from the engine matrix, counting refusals of loads that were in fact admitted. On this journal that count is zero. Then wait for #102 step 1 for fresh DataDome outcomes, without inducing any.
- **Verdict:** recommended. It is the principled form of today's breaker, extended from a site to the vendor and egress, and it serves "needing them only for decisions that are really theirs": a block it predicts becomes a handoff offer, not a burned load.

### 8. Safe exploration: constrained Thompson sampling, conservative bandits, safe RL

- **Levels:** L4 on loosening only. Durable, because it keeps exploring as vendors change.
- **Mechanism:**
  - Arms are pacing settings for a site class, such as the DuckDuckGo gap.
  - Each choice is constrained to keep cumulative outcomes within a fraction of the current baseline's ("conservative bandits", Wu, Shariff, Lattimore and Szepesvári, ICML 2016, [arXiv 1602.04282](https://arxiv.org/abs/1602.04282)).
  - Alternatively, choose only settings whose upper confidence bound on risk is under ε. That is the SafeOpt family (Sui et al., ICML 2015), and the constrained-MDP view of safe RL.
- **Runtime cost:** small.
- **Data:** many outcomes per arm. A doubling from 1.5% needs about 1,500 loads per arm, and a doubling from 0.5% about 4,500 (α = 0.05, power 0.8). Only search engines and a handful of heavy sites reach that.
- **Risks:**
  - Exploration on the user's own address spends real reputation.
  - The decisions allow loosening only "when the detection report shows a site stays clean". That is compatible with conservative bandits only if the constraint is set from that report.
- **Validation:** simulation against a synthetic hazard with a cliff, as DataDome appears to have. Measure the probability of crossing the cliff before convergence.
- **Verdict:** recommended only for high-volume, cleanly measured sites (the search engines first), and never on vendors with shared reputation.

### 9. Off-policy evaluation, champion and challenger, offline RL

- **Levels:** this is infrastructure for 5 to 8, not coverage itself.
- **Mechanism:**
  - Inverse propensity scoring or doubly robust estimates of a candidate policy's challenge rate and delay from logged data (Dudík, Erhan, Langford and Li, *Statistical Science* 2014).
  - Champion and challenger: a small, randomised share of traffic runs the candidate, with the propensity logged.
- **Runtime cost:** negligible online; analysis offline.
- **Data:** IPS needs the logging policy's probability of each action. Today's policy is deterministic, so for any policy that differs, IPS is undefined and doubly robust estimates reduce to the confounded model of idea 5.
- **On our journal:** no valid off-policy evaluation is possible.
- **Risks:**
  - Randomising pacing toward faster spends reputation.
  - Randomise only within the envelope the detection report already allows, and only on sites with long clean histories.
- **Offline RL:** too thin and too confounded to extrapolate safely. Reject.
- **Validation:** log `(budget, propensity)` per navigation for two weeks of challenger traffic on the search engines. Check that a DR estimate of the champion's own rate matches its observed rate within its CI.
- **Verdict:** recommended as the gate before any loosening is promoted. Start propensity logging now, because it is what makes every later learned policy evaluable.

### 10. POMDP over hidden reputation, with model-predictive control

- **Levels:** L4. The most durable in principle, because it models exactly what is hidden.
- **Mechanism:**
  - Per vendor and egress, a 2 or 3 state hidden Markov chain, such as trusted, suspicious and flagged.
  - Transitions are driven by our loads and by time.
  - Observations are challenge outcomes and passive marks.
  - A forward filter gives the belief of "flagged".
  - MPC chooses admissions over a horizon of hours to maximise completed work, subject to P(flagged) ≤ ε at every step.
  - Today's breaker is a degenerate policy of such a model.
- **Runtime cost:** small: a few states and a short horizon, recomputed per admission or per minute.
- **Data:** transition rates. These cannot be fitted from the journal. They can be set from the engine matrix (recovery after about 35 minutes, flagging after about 8 requests in 2 minutes) and refined by idea 6.
- **Risks:**
  - Model misspecification.
  - Unidentifiable parameters on a single egress.
  - The "user" share of traffic is unobserved input.
- **Validation:** simulation against the engine matrix's DataDome traces. Compare refusals and admissions against idea 7's simpler belief rule. If MPC does not beat idea 7 by a measurable margin in simulation, keep idea 7.
- **Verdict:** a later upgrade of idea 7, sharing its interface and data, worth building only if idea 7's refusals prove too conservative.

### 11. Opt-in federated aggregate statistics with differential privacy

- **Levels:** L4. This is the only idea that escapes the single-egress data problem.
- **Mechanism:**
  - Clients report per-vendor counters: loads, challenges, first-touch outcomes, rate bins.
  - No domains and no URLs.
  - Reports go through a two-server aggregation such as DAP ([draft-ietf-ppm-dap](https://datatracker.ietf.org/doc/draft-ietf-ppm-dap/), revision 19, 2026-07) or Prio (Corrigan-Gibbs and Boneh, NSDI 2017), with differential privacy noise on the aggregate.
- **Runtime cost:** negligible on the client. Two aggregators must be operated.
- **Data:** many users. The project today has essentially one.
- **Risks:**
  - It conflicts with "domains stay on this machine". Vendor-level counters keep domains local, but this is still a new outward flow that needs a decision.
  - Poisoning.
  - A population of agents that vendors could learn to fingerprint from the shared policy.
- **Validation:** none possible until there are users.
- **Verdict:** defer. Keep the counter schema vendor-level from the start so the option stays open.

### 12. Scheduling theory: fairness, priority, deadlines and wait estimates

- **Levels:** none directly. This is throughput and latency, and it is durable because it does not depend on detection.
- **Mechanism:**
  - Deficit round-robin across sessions within each bucket (Shreedhar and Varghese, IEEE/ACM ToN 1996), so one session's crawl cannot starve another's single read.
  - Strict priority classes:
    - interactive (`open`, actions, a single `fetch` URL, a search the agent waits on);
    - bulk (later URLs of a multi-URL `fetch`);
    - speculative (prefetch and reopening reclaimed tabs).
  - Deadline-aware admission: earliest deadline first, with the existing up-front `PacingTimeout` when the deadline cannot be met.
  - A wait estimate. Token state is deterministic, so the broker can tell an agent, before a request runs, when it will start and which budget holds it. The agent can then reorder its own work instead of sleeping, without pacing itself.
- **Runtime cost:** small: one queue per session per bucket.
- **Data:** queue and execution durations are in the journal. Which budget held a load is not.
- **On our journal:** with up to 10 concurrent sessions and one session sending 24% of search, unfair queueing is plausible. The search queue's p99 was 7.2 s overall and 19.7 s while 8 or more sessions were active, which bounds the gain.
- **Risks:** few. Priority inversion if interactive work hides bulk, which is solvable with a bulk weight floor.
- **Validation:** replay the journal through FIFO and through DRR with priorities, and compare per-session p95 waits. This is offline and decisive for the scheduling half.
- **Verdict:** recommended.

### 13. Search as a shared, budgeted resource

- **Levels:** L4 on search engines. Its durability is high, because it is a budget, not a fingerprint trick.
- **Mechanism:**
  - A per-engine bucket keeps short-window spacing, plus a long-window quota per hour and per day across all sessions.
  - The long-window quota is sized from the measured clean ceiling. DuckDuckGo admitted 450 loads in an hour; no evidence sets a value above that.
  - DRR across sessions.
  - A broker-wide results cache keyed by the normalised query, kept in memory only with a short lifetime. Search results are public, and sessions are a collision boundary, not a security one, as the decisions put it.
  - Spill to the second engine when the first is *over budget*, not only after it fails, so neither engine absorbs the full rate.
  - Per-engine breakers that a classifier false positive cannot trip on both engines at once, which #230 just demonstrated.
- **Runtime cost:** small. Caching saves loads.
- **Data:** the journal has no query hashes, so cache value is unknown. Count normalised-query hash repeats in memory, never stored, for a week.
- **Risks:**
  - A long-window quota set too low starves research fan-outs.
  - Cached results go stale within minutes, which is acceptable for search.
- **Validation:** replay the journal with a per-hour quota at 450 and at 300 on DuckDuckGo, spilling to Bing. Measure spill share and added delay. Then measure cache hit rate passively.
- **Verdict:** recommended. This closes the real gap the brief named.

### 14. Arrival shape: jitter and navigation path

- **Levels:** L3 (cadence regularity) and L4. Durability is unknown.
- **Mechanism:**
  - Draw inter-arrival gaps from a distribution instead of a fixed 2 s.
  - Prefer entering a site through its own pages over cold deep links. This is the reach report's "arrive like the user" and the engine matrix's open question.
- **Runtime cost:** jitter is free. Path entry costs one or two loads per cold site.
- **Data:** none in the journal.
- **Risks:** the decisions say live-web need not imitate people. Jitter that only lowers throughput buys nothing unless cadence is a feature.
- **Validation:** the engine matrix's open-question experiment (deep link, home-page entry, warmed profile) on a disposable egress.
- **Verdict:** measure first. Do not build.

## What to measure

The numbers in every idea above are guesses until these exist. All are passive: they add no request and read only what tabs already hold.

1. **Vendor presence on every load, not only on challenges.**
   - Names, never values, of vendor cookies: `datadome`, `_abck`, `__cf_bm`, `cf_clearance`, `_px*`, `KP_UIDz`.
   - Vendor script origins in the page's received responses.
   - This gives every per-vendor rate its denominator and is the precondition for ideas 1, 5, 6, 7 and 10.
2. **Server rate signals.** HTTP status, `Retry-After`, and RateLimit values.
3. **Which budget held each load, and for how long.** Today only per-site daily wait totals exist.
4. **Request class** (interactive, bulk, search, restore) on the page-load record. Today it comes only from a trace join.
5. **Propensity of each pacing decision,** once any randomised challenger runs.
6. **Classifier fidelity.** Fix #230 before any model reads challenge labels: two false positives here opened two breakers at once.
7. **Normalised-query hash repeats**, counted in memory, for the search cache decision.

Canaries:

- Synthetic canary loads on a hostile vendor are themselves loads that spend reputation, so they do not measure without cost. Real traffic already provides probes: every first touch after a quiet window is one.
- Controlled rate experiments belong on a disposable egress the user supplies (#226 experiment 4), never on the user's own address.
- Sample sizes favour this split:
  - Hostile vendors at about 50% challenge separate in about 10 loads per arm, cheap in count but costly in reputation, so a disposable egress.
  - Clean sites near 1% need thousands of loads per arm, cheap in reputation but slow, so real traffic and conservative bandits.

## Recommended stack

The tiers stack. The strongest ships, and each simpler one stays as fallback and as the baseline the next is measured against.

| Tier | Contents | Covers | Why it earns its place |
| --- | --- | --- | --- |
| 0 | Per-site token bucket and breaker, account tier, refusal latch (unchanged) | L4, per site | The fallback and baseline. The replay shows it costs almost nothing. |
| 1 | `Retry-After`, RateLimit fields and 429 or 503 handled per site; #230 fixed before breakers trust labels | L4 at origins | Standards-based, durable, free, and removes a demonstrated false-positive cascade |
| 2 | DRR across sessions, priority classes, deadline admission, wait estimates; search as a shared budget across engines and sessions with a long-window quota, over-budget spill, and an in-memory results cache; a high egress safety ceiling (120 a minute, not 20) | Throughput; L4 on search | Closes the search gap. Keeps machine speed, with p95 search wait as the measure. |
| 3 | Passive vendor detection on every load and from the names of cookies the profile already holds, a per-vendor-and-egress Bayesian belief with decay, and admission by bounded P(challenge); vendor buckets only for shared-reputation vendors | L4 across a vendor's customers | Spends reputation only where it buys an outcome, and turns predicted blocks into handoff offers |
| 4 | Conservative or constrained Thompson-sampling challengers for loosening on high-volume clean sites, with propensity logging and doubly robust evaluation before promotion | L4, adaptive | The only safe route to faster limits, consistent with "loosen only on the detection report" |
| Later | A POMDP filter with MPC replacing tier 3's rule; opt-in DAP aggregates | L4 | Only once tier 3's refusals are shown too conservative, or once users exist |

Not recommended:

- AIMD or BBR-style upward probing on detection outcomes.
- Offline RL.
- Hazard models as controllers on today's confounded data.
- #226's 20-a-minute egress cap.
- Cloudflare-wide vendor buckets or cooldown sharing: 18 admitted loads refused for 6 challenges avoided.

What decides between the tiers, cheapest first:

1. **Measurement.** Ship the passive measurements, then replay this report's scripts on two weeks of data.
2. **Fairness.** Replay FIFO against DRR on per-session p95 waits.
3. **Search quota.** Replay quotas of 450 and 300 an hour on DuckDuckGo, with spill.
4. **Belief scoring.** Run a prequential log score of the vendor belief against a constant rate.
5. **Fresh DataDome outcomes.** Run #102 step 1 after its quiet window, for the first outcomes on a cooled egress.
6. **Vendor coupling.** Only on a disposable egress: #226 experiment 4.

## Limits

- **Small sample.** One user, one residential egress, and 3 days of page-load classes. The sample is dominated by research fan-outs and one deliberate protected-site dogfood, so it under-represents everyday browsing and over-represents bursts.
- **Unmeasured hostile vendors.** DataDome and Akamai have 5 loads between them, so nothing here measures their rate response. The engine matrix remains the evidence for DataDome's egress-wide memory.
- **Optimistic replay.** It is open-loop and does not model how agents react to waits. Delay figures for strict policies are upper bounds, and "challenged loads delayed" says nothing about prevention.
- **Corrected labels.** Two search false positives were removed by hand: both engines, one second apart, the `datadome_captcha_delivery` rule on a page whose query contained the word. Other classifier errors may remain.
- **Uncited and unread sources.** Papers cited by venue and year come from prior knowledge, and their text was not reread on 2026-10-30. arXiv's API refused a query ("Rate exceeded") and was not retried. Vendors' own pages were not loaded, under #102's quiet window.

## Method

- **Journal analysis.**
  - Read-only queries (`mode=ro`) of the operational journal.
  - Page-load records joined to their request's operation through the trace ID.
  - Python with pandas, statsmodels and scipy through `uv run --no-project`.
  - Scripts lived under `.work/`, printed aggregates only, and were deleted afterwards. No row, domain list or timestamp series left the machine beyond the aggregates in this report.
- **Policy replay.** A discrete-event simulation over the journal's load timestamps. Each candidate's buckets were taken as written in its proposal, and the schedule was work-conserving across sites.
- **Web sources.**
  - `live-web search --private` and `fetch --private` for the Google crawl-rate page, the RateLimit and DAP drafts, and the conservative-bandits paper.
  - The Crossref and Hacker News Algolia APIs by `curl`.
  - No vendor-hosted page was loaded.
