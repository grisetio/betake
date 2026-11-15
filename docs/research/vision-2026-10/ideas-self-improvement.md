# Ideas: self-improvement

Date: 2026-10-30. Ideas round for the vision, theme **self-improvement**: how live-web learns from its own use to become more capable, faster and more reliable, and how its page classification becomes robust. Evidence and recommendations, not requirements.

## Summary

- **The classifier is the most urgent self-improvement target, and #230 fixed only part of it.** An offline probe on `main` at `dfa0dd9` built 756 synthetic pages that only *quote* challenge or block wording, as search results, short forum posts and help articles. The current rules classified **600 of them (79%) as non-ok**. 23 of the 53 class-bearing content rules fired, all of them wording rules in `Zone.BODY`. #230 removed vendor-*name* matches. It left vendor-*wording* matches, and 36 of the 53 class-bearing rules match title or body wording only. Each such false positive costs up to 20 s of challenge wait, may click on an ordinary page when the rule declares a checkbox, and puts the site on a 10-minute cooldown, doubling for every session.
- **The journal is a good operations dataset and a poor learning dataset.** It holds 201,722 events from 2026-09-29 to 2026-10-29: requests with operation, outcome, error and duration, plus 5,441 page loads with site, class, vendor and rule. It holds no page features, no command arguments, and no live-web version. A learned classifier, macro mining, or regression attribution each needs a small, content-free schema addition first.
- **Self-evaluation already pays off on today's data.** A 30-line detector over daily (operation, failure) aggregates, run retrospectively, flags the 2026-10-12 to 10-16 episode in which `click` failed with `wait_timeout` in 43 of 43, then 125 of 126 calls across 8 sessions. It flags the episode on its first day. No alert existed for it. It cannot be attributed to a build, because no event carries the live-web commit.
- **Learning to predict the agent is weak; learning to fix the tool is strong.** Next-operation prediction from the journal reaches 38% top-1 on the last four days. A predicted `read` is right 25% of the time, so speculative pre-computation would waste three of four runs. The same traces show tool-fixable waste: after `site_cooling_down`, agents retry the same command at once 70% of the time and none of the retries succeed. Runs of up to 62 consecutive `get attribute` calls point to a batch command.
- **Recommended stack**, by chance of success:
  1. Evidence-typed classification with confirmation before the breaker opens, gated by a generated mention corpus.
  2. Content-free feature logging and a weakly supervised, calibrated model that may only *veto* wording-only matches, run in shadow first.
  3. A build stamp in the journal, a daily change-point detector, and deterministic oracle-path replay as a bisectable regression gate.
  4. Mining the journal for interface changes, reviewed by a person and accepted by the benchmark.
  5. A skill-text optimiser only after #224's development and test split exists.

  Defer: macro synthesis, speculative prefetch, a local fine-tuned model, federated learning. See [Recommended stack](#recommended-stack).

## Method and limits

- **Read:** `AGENTS.md`, `docs/decisions.md`, `src/live_web/page_classifier.py`, `site_pacing.py`, `challenges.py` and `page_loads.py`, and `tests/test_classifier_rules.py` at `dfa0dd9`. Also issues #230 and #218, and the reports in PRs #219, #220, #224, #226, #233 and #234, read from their branches.
- **Journal:** queried read-only (`sqlite3 -readonly "file:…?mode=ro"`), aggregates only. No domain, URL or row appears in this report. Page loads cover only 2026-10-26 to 10-29, because older ones were pruned (`pruning_occurred = 1`). Request events cover 2026-09-29 to 10-29.
- **Offline experiments:** scratch scripts under `.work/self-improvement/`, deleted after the run:
  - the mention probe, which imports `classify` through `devenv shell -- uv run`;
  - the change-point detector;
  - the next-operation predictor;
  - the per-site latency decomposition.

  No browser was started. No change was made to `src`.
- **Literature:** arXiv abstract pages and searches through `live-web --private`, and repository metadata through `gh api`. The arXiv API rate-limited this session. Only abstracts were read, so figures from papers are the authors' claims.
- **Not done:** no benchmark run, no model training, no public-target visit.

## What the journal can and cannot teach

| Question | Journal today | Missing |
| --- | --- | --- |
| Which operations fail, how, and how slowly | Yes: 46,658 terminal requests, 4.7% failed, with typed errors and durations | Which live-web build served them |
| How often a site challenges or blocks | Yes: page loads with class, vendor, rule, status and challenge outcome. 160 non-ok out of 5,441 in four days | Whether the label was right |
| Which page shape produced a label | No | Content-free features: link and control counts, text blocks, frame count, vendor artifacts |
| Which command sequences agents use | Operation names in order per session | Arguments, refs and targets, and task boundaries |
| Which harness and skill version drove a session | No | Skill hash and harness |

Volumes set what can be learned:

- **Non-ok labels are scarce.** About 40 non-ok loads a day, spread over 13 rules. Most rules see one to five events a week, too few to train per-rule models. One model over shared, content-free features is the right shape.
- **The traces drift with live-web itself.** Agents shifted from `open` then `read` to `fetch` as the skill changed. A model trained on September traces predicts October behaviour badly. Every learned component must be retrained or re-validated when the registry changes, and so must key on the build stamp that is missing today.

## Theme 1: robust page-state classification

### Measured: mentions still fool the rules

The probe placed each of 42 phrases taken from the rules' own wording into three page shapes at six sizes. The phrases include "Sorry, you have been blocked", "Please verify you are a human", "Verify it's you" and "Too many requests". The shapes were a results page with 1 to 12 results, a short forum post, and a help article. Each page was then classified. Bodies ran from 224 to 3,322 characters, median 1,086, which is within most rules' `max_block_chars`.

| Shape | Misclassified non-ok |
| --- | --- |
| Results page | 211 / 252 |
| Short post | 210 / 252 |
| Help article | 179 / 252 |
| **All** | **600 / 756 (79%)** |

The rules that fired most were `account_verification_text`, `cloudflare_security_verification_text`, `google_verify_its_you_text`, `perimeterx_press_hold`, `cloudflare_blocked_text`, `datadome_access_restricted_frame` and `amazon_robot_check_text`. Bodies of 2,000 characters or more were still misclassified 80 times out of 168. A naive structural guard does not fix this. Requiring an interstitial to have at most eight non-empty lines still lets 188 of the 600 through, because a short post with one reply is as short as a challenge page.

Two caveats:

- The pages are synthetic. Real results pages often exceed the 1,500 to 2,500 character limits of the most sensitive rules, so the field rate is lower than 79%. The mechanism is the same one that produced #230, though, and an agent that researches bot protection, as this round's agents do, generates exactly these pages.
- The two refusal rules from #236 did not fire. Their whole-line anchoring is the right pattern, and the other wording rules lack it.

### Idea 1.1: evidence-typed rules with confirmation before the breaker opens

- **Improves:** false cooldowns from mentions, the costliest classification error, because it stops every session's use of a site. Target: 0 of the 756 mention pages open a breaker, while every existing real-challenge sample and pinned-Camoufox challenge fixture still does.
- **Mechanism:**
  - Each rule declares its evidence type as registry data:
    - *artifact*: a vendor frame or script origin, a challenge URL path, a protection cookie with a 403 or 429 status, or a challenge status code;
    - *wording*: the title or body text only.
  - An artifact match behaves as today.
  - A wording-only match is *suspected*. The broker confirms it before opening the breaker. A suspect is confirmed when the page is structurally an interstitial: few links, few controls, no main content block, an unchanged URL, or a non-200 status. Script origins also confirm it, read passively from responses the tab already received.
  - A suspect that the structure contradicts is reported on that load as a possible challenge and journaled as `disputed`. It opens no breaker and starts no click.
  - A second disputed suspect on the same site within minutes, on a different document, confirms it, because mentions are tied to one document and blocks follow the site.
- **Runtime cost:** one extra DOM count in the existing body probe, inside the 0.25 s classification budget. Confirmation reuses the existing challenge-wait loop, so it adds no new waits.
- **Data and privacy:** none new. The structural counts are computed in memory, like the body prefix.
- **Risks:**
  - A real wording-only block on a content-rich page, such as a soft paywall-style block that keeps the site's navigation, is downgraded to suspected. The second-suspect rule and the agent's report bound the cost to one or two loads.
  - Vendors that serve the challenge inside the full site chrome would need an artifact rule.
- **Cheapest decisive validation:** turn the mention probe into a generated test that every rule must pass, alongside the existing `RULE_SAMPLES` and the pinned-Camoufox challenge fixtures. Two outcomes decide it: the mention corpus drops from 600 breaker-opening pages to 0, and recall on the fixtures stays at 100%. This needs no field data and is hours of work.

### Idea 1.2: adversarial corpus as a standing gate

- **Improves:** durability. Every new rule, and every reword of an old one, is tested against pages that quote it. #230 and #236 were both found in production. Target: the next mention bug is found by the gate, not by a cooldown.
- **Mechanism:** a generator, not a fixed list. For each rule it takes:
  - its sample wording;
  - templates: results page, post, help article, news article, documentation, and a code block;
  - perturbations: quoted or unquoted, translated, inside a link, in the title.

  The gate asserts that no wording rule opens a breaker on these pages. Mutation testing runs the other way: deleting a rule's artifact evidence from a real fixture must change the class.
- **Runtime cost:** test time only. The probe classified 756 pages in well under a second.
- **Data and privacy:** synthetic. Real challenge pages remain fixtures served from vendor-shaped loopback hosts, as #230 already does.
- **Risks:** templates encode today's idea of a mention. Rotate them in from field disputes (idea 1.3), never from page text.
- **Cheapest decisive validation:** already run. 79% failure today is the baseline the gate must drive to zero.

### Idea 1.3: a learned second opinion over content-free features, calibrated, with abstention

- **Improves:**
  - precision on wording-only suspects that structure alone cannot settle;
  - recall on new interstitials that no rule names yet, which would be flagged as unknown rather than ok.

  Targets: a disputed rate below 1% of non-ok loads, and an unclassified share below 0.5% of loads, from 69 of 5,441 (1.3%) today. The second target is a budget fix, not a learning one.
- **Mechanism:**
  1. **Features**, journaled per page load. They are content-free: counts of links, controls, frames, text blocks and main-content characters, in log buckets. Also booleans: the URL changed during the wait, a vendor artifact is present, a protection cookie was set by this response. Plus the status code and the bitmap of rules that matched. No text, no URL beyond the registrable domain the journal already keeps.
  2. **Weak labels**, Snorkel-style ([Ratner et al., 2017](https://arxiv.org/abs/1711.10160)), combined by a label model:
     - artifact rules count as high-precision positives;
     - an automatic clear counts as a positive;
     - a later successful `read` of more than N characters of main content on the same document counts as a negative;
     - a handoff that the user ends with Done after a challenge reason counts as a positive. The journal records 64 handoffs started.
  3. **Model:** logistic regression or a small tree ensemble, exported as constants and thresholds in pure Python, so it adds no runtime dependency.
  4. **Calibration** with conformal risk control or Learn-then-Test ([Angelopoulos et al., 2021](https://arxiv.org/abs/2110.01052)). Pick the threshold so that the rate of false breaker openings stays at or below a chosen α with stated confidence. Otherwise abstain ([calibrated selective classification](https://arxiv.org/abs/2208.12084)).
  5. **Authority:**
     - the model may only downgrade a wording-only suspect to ok or disputed;
     - it never overrides an artifact rule;
     - it never upgrades ok to a breaker.

     Abstention falls back to idea 1.1, and the agent sees "possible challenge" in the load report.
- **Runtime cost:** microseconds per load, plus the DOM counts from idea 1.1. Training runs offline from the journal, in seconds.
- **Data and privacy:**
  - The journal lacks every feature today, so this needs a schema addition that `docs/decisions.md` already permits: counts and booleans are not URLs, titles or page text.
  - Labels need no page text either.
  - Active learning stays inside the handoff, where the user already sees the page. A one-click "this was not a check" on the viewer adds a label without storing anything. A review queue that reopens past pages would need suspect URLs kept beyond the broker's memory, which conflicts with the journal rule. Do not build it.
- **Risks:**
  - Label scarcity: about 15 true challenges a day. Calibration at α = 5% needs a few hundred labelled suspects, which is weeks of use.
  - Feedback loops: a breaker that opens stops traffic, so the site produces fewer labels. Shadow mode and a small, fixed exploration budget in fixtures, never live, avoid this.
  - Adversaries:
    - A hostile page can shape its structure to look ordinary. It can only *lower* the class of its own wording-only suspect, which hurts nobody but its own visitors.
    - A site can make a real block look like a rich page. The second-suspect rule catches it.
- **Cheapest decisive validation:** log the features in shadow for two weeks, train on the first week, and score the second against the weak labels and idea 1.1's decisions. Ship only if the model adds precision over idea 1.1 at equal recall on the fixtures. A model that merely matches structural thresholds should not ship, because simplicity breaks the tie.

### Idea 1.4: a local model that reads the page text

- **Improves:** in principle, unseen wording in any language.
- **Why not now:**
  - It reads exactly the text that adversaries control. A mention of "verify you are human" *is* text about verification, so the model inherits the #230 failure mode.
  - It costs tens to hundreds of milliseconds against a 0.25 s budget.
  - Training it would need page text kept as labelled data, which the journal rule forbids.

  Keep it as an *offline* auditor over the fixture corpus only.

## Theme 2: learning from traces

### Idea 2.1: mine the journal for interface changes, not for per-site macros

- **Improves:** calls and failures for every agent on every site. The journal already shows candidates:

  | Pattern | Count | Candidate change |
  | --- | --- | --- |
  | Immediate retry after `site_cooling_down` | 70% of 23, 0% succeed | Make the error's guidance stronger, or make the CLI refuse a retry before `reopens_at` without a broker call |
  | Retry after `tab_limit_reached` | 11% of 168, 0% succeed | Name the idle tab to close in the error |
  | Runs of `get attribute` | 149 runs of 3 or more, longest 62 | A batch form, or attributes in `find` output |
  | Runs of `search` | 201 runs of 3 or more, longest 180 | Investigate: likely one agent looping |
  | `open` then `read` | 5,124 pairs, 1.0 s apart | Already addressed by `fetch` and `open` reports (#219, #220) |
  | Retry after `not_found` | 48% retry the same command, 23% of those succeed | Report near matches in the error |

- **Mechanism:** a scheduled, aggregates-only report: operation n-grams with gaps, error-then-next transitions, and runs of repeated calls, per build. A person turns a pattern into an issue. The benchmark measures the change. This is program synthesis at the level of the interface, with a person in the loop. It follows the decisions' rule that "a requirement needs an observed failure".
- **Runtime cost:** none at serve time. The report is SQL.
- **Data and privacy:** the journal suffices. Adding the build stamp (idea 3.1) and the harness name would let patterns be split by skill version.
- **Risks:** patterns from one heavy user or one looping agent dominate. Report the session spread for every pattern.
- **Cheapest decisive validation:** done above, in minutes. Next, fix the `site_cooling_down` retry and check that its retry rate falls in the following week.

### Idea 2.2: per-site macros or programs synthesised from successful runs

- **Improves:** calls on repeated tasks. Published results:
  - [AWM](https://arxiv.org/abs/2409.07429) reports 24.6% and 51.1% relative success gains;
  - [SkillWeaver](https://arxiv.org/abs/2504.07079) reports 31.8% and 39.8%.

  Under a matched token budget, AWM, ASI and ReasoningBank lose to a plain agent ([arXiv 2606.15017](https://arxiv.org/abs/2606.15017), EMNLP 2026), and run-to-run variance dominates.
- **Mechanism:** record command sequences with arguments abstracted, induce parameterised programs, and verify each by replay on a fixture before offering it.
- **Runtime cost:** small at serve time.
- **Data and privacy:** the journal holds no arguments, so this needs a new trace store. Arguments include typed text and URLs, which is page-derived and sometimes secret data.
- **Risks:**
  - Programs keyed to refs break on re-render.
  - Programs keyed to sites drift.
  - Replay is blind after a surprise.
  - #220's bounded plan (idea 7) gets the robust part, which is many ordinary steps that stop at the first surprise, without learning.
- **Verdict:** defer. Revisit only if idea 2.1 shows one site's sequence recurring across sessions and days.
- **Cheapest decisive validation:** without a trace store, count from the journal how often one session repeats the same operation sequence of length 5 or more on the same site on different days. If that count is small, stop.

### Idea 2.3: per-site structure memory

#219 (idea 4) covers this: URL templates, which `data` source holds which keys, and layouts, built by the broker and never by a model. This theme adds one learned, low-risk variant the journal already supports: **per-site latency priors**.

- **Evidence:** the site explains 42% of the variance in log latency of single-page `fetch` calls, across 660 loads on 74 sites with 3 or more loads. 97% of the next loads finish within 1.5 times the site's previous maximum. Over all fetches, p50 is 2.6 s, p90 6.1 s and p99 20.7 s.
- **Use:** per-site deadlines and settle estimates, so that a hung load fails fast with a typed error instead of running to the global deadline.
- **Expected gain:** small. It cuts the tail, not the median. Search and fetch account for about 160 of the 208 minutes of tool time since 2026-10-26.
- **Privacy:** durations per registrable domain, local only, as the journal already keeps.

### Idea 2.4: next-observation prediction for speculative pre-computation

- **Measured:** next-operation prediction from the journal reaches 36% top-1 with one operation of context and 38.8% with three, testing on 2026-10-26 to 10-29 after training on earlier events. Predicted `read`s are right 25% of the time, and predicted `snapshot`s 16%. [Speculative Actions](https://arxiv.org/abs/2510.04371) reports up to 55% accuracy and 20% latency savings with a model predictor.
- **Gain ceiling:** `read` takes about 1 s. The agent's own gap between calls totalled 595 minutes since 10-26, against 208 minutes of tool time. A correct prediction hides at most 1 s.
- **Cost:** network prefetch spends the site's pacing budget, which `docs/decisions.md` and #226 both reject. Precomputing from the already-loaded DOM costs CPU three times out of four for nothing.
- **Verdict:** reject network prefetch. Precomputing in the broker is a measured no until the agent's next step is explicit, as in #220's plans.

## Theme 3: self-evaluation loops

### Idea 3.1: every run produces attributable metrics

- **Improves:** regression attribution. Today a failure spike cannot be tied to a build.
- **Mechanism:**
  - Stamp the live-web commit and the skill hash on `broker.started`, and the browser build, as `launch_config` already does.
  - Emit a daily rollup per (build, operation, error), the same way `page_load_daily` is kept.
  - Have the test suite record per-test outcome and duration across runs, so flakes like #218 are measured instead of rediscovered.
- **Runtime cost:** negligible.
- **Privacy:** no page data.
- **Validation:** the next build change shows up as two series.

### Idea 3.2: automatic regression detection

- **Measured:**
  - **Detector:** compare each day's failure rate per operation with the trailing baseline. Flag a day when the lower edge of the three-sigma Wilson interval exceeds twice the baseline. It needs 50 or more baseline calls and 10 or more calls that day.
  - **Run** retrospectively over 30 days of the journal, it raised 17 flags. 11 of them had failures in 3 or more sessions.
  - **The click episode was caught** on its first day, 2026-10-12, when 43 of 43 clicks failed. It flagged again on 10-16, at 125 of 126 across 8 sessions.
  - **It also caught a browser-crash day**, 10-14, when `tab new` failed 108 of 265 times across 14 sessions.
- **Limits:**
  - Some flags are usage, not regressions. On 10-29, `find text` returned `not_found` 42 of 106 times across 16 sessions. That can be an honest "no".
  - The detector needs per-error semantics: `not_found` and `wait_timeout` can be correct answers.
  - It needs the build stamp to separate a regression from a new workload.
- **Target:** detect an episode like the October click failures within one day, with at most one false alarm a week.
- **Runtime cost:** none at serve time. It runs as an operator report.

### Idea 3.3: bisectable gates without a model in the loop

- **Problem:** the benchmark is saturated on success, and model trials vary by about ±17% in tokens (#224). A bisect over model runs is slow and noisy.
- **Mechanism:** #224's *oracle paths* are the expert minimal command sequences for each task. Replay them as deterministic programs against the fixtures, with no model. A tool regression then fails an oracle replay outright, in seconds, and `git bisect run` can localise it. The pinned-Camoufox suite is already bisectable the same way. The frozen benchmark stays the release gate for model-facing effects, consulted under reusable-holdout discipline ([Dwork et al., 2015](https://doi.org/10.1126/science.aaa9375)), as #224 proposes.
- **Gain:** each oracle path is also a verified "macro" that never ships to agents. It gives most of idea 2.2's replay verification without a trace store.
- **Validation:** check out a build from 2026-10-12 to 10-16 and confirm that the oracle replay of a click task fails there and passes on `main`.

### Idea 3.4: browser-build canaries

- **Constraint:** `docs/decisions.md` requires one device that never changes between launches, and a second device from the same address is itself a signal. A live A/B canary that alternates browser builds on the signed-in profile is a device flip-flop. So is a quick rollback.
- **Mechanism:** gate a new build fully offline. Run the pinned suite, the headless-detection probes and the reach panel in fixtures, then switch once. After the switch, the challenge rates in `page_load_daily`, already split by `launch_config`, are monitored per site against the previous build's history. Roll back only for a severe regression, because the rollback is itself a device change.
- **Timing:** Camoufox's release train starts on 2026-11-01 (#234), so this is soon relevant.

## Theme 4: a tool that improves itself

### Idea 4.1: an optimiser over skill and registry text

- **Evidence:**
  - [GEPA](https://arxiv.org/abs/2507.19457) beats GRPO by 6% on average with up to 35 times fewer rollouts.
  - [SkillOpt](https://arxiv.org/abs/2605.23904) edits one skill document with bounded add, delete and replace edits. It accepts an edit only if it strictly improves a held-out validation score, and reports +19.1 points inside Claude Code over no skill.
  - [A topic-disjoint study of GEPA](https://arxiv.org/abs/2610.12601) found that nearly half of a winning prompt was a memorised answer key. Its held-out gain came from decomposed, per-dimension feedback. A single scalar reward made transfer negative.
- **Fit for live-web:**
  - The baseline is not "no skill". It is a skill already tuned on all 32 development tasks, so the expected gain is efficiency, not success.
  - Evaluating one candidate costs a #224 development comparison: about 240 trials, 6 to 12 million tokens on Pi, and 2 to 4 hours. An optimiser that tries 20 candidates costs days.
- **Mechanism:**
  1. Agents' failures from idea 2.1 and benchmark transcripts become per-dimension feedback: calls, tokens, wrong picks, bypasses and safety gates.
  2. The optimiser proposes bounded edits to registry help text, so the skill and the CLI change together and stay generated from one source.
  3. An edit is accepted only if it improves the development set on a disjoint split and harms no safety gate.
  4. Accepted edits arrive as a PR for a person to review. The frozen test set is consulted only at checkpoints.
  5. A lint rejects fixture names, hostnames and answer values in registry text.
- **Target:** at least 10% fewer tokens or calls on the test set at equal success. With 40 tasks × 3 trials, a change that small is detected with power of only 0.6 to 0.8 (#224).
- **Risks:**
  - Overfitting to fixtures.
  - Text that helps one model and hurts another. Require both harnesses.
  - Cost.
- **Verdict:** valuable after #224's split exists, not before. On a set that every edit has seen, it would only memorise.
- **Cheapest decisive validation:** one round with SkillOpt-style bounded edits on the 11 loopback text tasks for one harness. Then test on the visual tasks the optimiser never saw. A gain that does not transfer settles the question.

### Idea 4.2: agents propose fixes from their own failures

This is idea 2.1's report with a model writing the first draft of the issue. It is cheap and harmless if a person files the issue. It must never write rules or registry text directly, because page text in a failure could carry injected instructions.

## Theme 5: burning the ocean

### Idea 5.1: a local fine-tuned model for browser mechanics

- **Evidence:**
  - [Agent-as-Annotators](https://arxiv.org/abs/2604.07776) distils 2,322 teacher trajectories into a 9B student that scores 41.5% on WebArena, against a 78.24% human baseline on the original WebArena (#224).
  - #226 measured that a 30B local model would need about 17 GB on a 24 GiB machine already running the browser.
  - The mechanics live-web owns are deterministic code by decision: sessions, waits, re-finding, consent and recovery.
- **Verdict:** reject for now. What a small model would do is either already deterministic or needs judgment that the frontier model supplies. Revisit if the deterministic layer hits a measured wall that needs judgment at a cost the agent's model cannot carry.

### Idea 5.2: federated learning across users

- **Evidence:** live-web has one user today. Opt-in aggregate sharing of rule hits or structural features would fit federated analytics with local differential privacy, such as [heavy-hitter discovery](https://arxiv.org/abs/2412.14832). That is well understood, but it sends data off the machine and needs the user's say per the vision.
- **Verdict:** reject until there are other users. Design the feature log of idea 1.3 so that it *could* be aggregated: counts in buckets, no domains in shared form.

## Recommended stack

Tiers stack. Each lower tier stays as the fallback and the measurement baseline for the one above it.

| Tier | Ships | Chance of success | Runtime cost | Needs |
| --- | --- | --- | --- | --- |
| 1 | Evidence-typed rules plus confirmation before the breaker (1.1), gated by the generated mention corpus (1.2) | High. Validated offline: 600 failures today, target 0, without losing fixture recall | One DOM count | Code only |
| 1 | Build stamp, daily rollup, change-point report (3.1, 3.2); per-test flake stats | High. Retrospectively caught the October click regression on day one | None at serve time | Schema field |
| 2 | Content-free page features in the journal, then a weakly supervised, calibrated veto model in shadow (1.3) | Medium. Label-limited, so weeks of data before calibration | Microseconds | Schema fields; handoff "not a check" label |
| 2 | Oracle-path replay as a deterministic, bisectable gate (3.3); offline-gated browser-build switch with monitoring (3.4) | High once #224's oracle paths exist | Test time only | #224 |
| 3 | Journal mining for interface changes (2.1), and per-site latency priors (2.3) | Medium to high: patterns are already visible | None | Already has data |
| 4 | Skill and registry text optimiser with bounded edits and disjoint holdout (4.1) | Medium, and only after #224's split | Benchmark tokens | #224 split, both harnesses |
| Deferred | Macro synthesis (2.2), speculative prefetch (2.4), local model (5.1), federated learning (5.2), text-reading classifier (1.4) | Low by the evidence above | — | — |

Decisions this stack would need:

- Adding content-free page features and a build stamp to the journal is within today's journal rule, but should be recorded.
- Downgrading wording-only matches to *suspected* changes when the breaker opens, which `docs/decisions.md` states as "any block, and any challenge the tool could not clear".
