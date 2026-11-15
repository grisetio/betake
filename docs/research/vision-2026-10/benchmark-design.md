# A benchmark whose numbers mean something, October 2026

This is a research design, not a requirement. It proposes how live-web should measure progress towards the vision: "Anything a person can do in their browser, their agent can do for them, as them, unnoticed, without risking them, and needing them only for decisions that are really theirs." No benchmark was run for this report, and nothing in `src` or `benchmark` changed.

## Summary

- **The current benchmark is saturated on success and only measures efficiency.** All of the roughly 160 task runs reported since 2026-10-28 passed, across 32 tasks and two harnesses. Two of them passed only after a checker fix. A suite that every build passes cannot detect a regression in success or show progress on the capability floor. Every one of the 32 tasks has also been used to tune the skill wording, so none of them can serve as a held-out test.
- **Report four constructs, each with its own interval, and no blended score:**
  - task success;
  - reach;
  - efficiency, as calls, tokens and time, each against an expert minimal path;
  - handoffs.

  Safety invariants are pass-or-fail gates, reported as counts with upper bounds.
- **Proposed shape:**
  - a frozen test set of 60 local replica tasks in 10 capability categories, run 3 times per harness at release checkpoints;
  - a 40-task development set, started from today's 29 loopback tasks;
  - a reach panel of 15 live sites, run without an agent, compared with the user's own Firefox.
- **What the size buys.** 60 tasks with 3 trials detect a 10-point drop in mean success with power of about 0.7. They detect a 10 percent change in tokens or calls with power above 0.95, and a 5 percent change with power of 0.6 to 0.8. Detecting a 5-point change in success would take more than 90 tasks × 5 trials, which this design does not pay for. Instead, each stable task carries its own regression flag.
- **For comparison with other tools**, run a fixed sample of the WebArena-Verified Hard subset with the model and harness held fixed and only the browser tool varied. WebGames is a secondary option for interaction primitives. Do not adopt WebVoyager, Online-Mind2Web, BU Bench or BrowseComp, for the reasons in "Existing web-agent benchmarks and their known flaws".
- **Cost of a full checkpoint:** about 360 task trials. That is 5 to 9 million prompt tokens for GPT-6.1 Sol through Pi and 13 to 25 million for Claude Opus 5.5 through Claude Code, with 80 to 90 percent of them cache reads. It takes 3 to 6 hours serially. The reach panel uses no model tokens.

## State of the art on 2026-10-29

All arXiv entries below were read from their abstract pages, and all repositories through the GitHub API, on 2026-10-29. Dates are first-submission or last-push dates. Search engines were not queried. Items marked "not re-fetched" come from established literature that this report did not open again today.

### What the field has learned since 2024

1. **Reported web-agent success was inflated by benchmark flaws.**
   - [An Illusion of Progress? (Online-Mind2Web)](https://arxiv.org/abs/2504.01382), 2025-04-02, found over-optimism in earlier results, attributed to "shortcomings in existing benchmarks". Its LLM judge agrees with humans about 85 to 86 percent of the time.
   - [The Agentic Benchmark Checklist (ABC)](https://arxiv.org/abs/2507.02825), 2025-07-03, found task-setup and reward-design flaws that misstate performance "by up to 100% in relative terms". For example, τ-bench counted empty responses as successes.
2. **Accuracy alone misleads, so cost belongs beside it.** [AI Agents That Matter](https://arxiv.org/abs/2407.01502), 2024-07-01, argues for joint accuracy and cost reporting and for proper holdout sets. [HAL](https://arxiv.org/abs/2510.11977), 2025-10-13, ran 21,730 rollouts. Its log inspection found agents "searching for the benchmark on HuggingFace instead of solving a task" and "misusing credit cards in flight booking tasks". [Odysseys](https://arxiv.org/abs/2604.24964), 2026-04-27, treats efficiency as "a first-class concern". [cua-speedrun](https://arxiv.org/abs/2609.40284), 2026-09-30, finds that machine and container differences confound speed, and that most computer-use benchmarks can be cut down "without degrading overall statistical power".
3. **Reliability is separate from capability.** [τ-bench](https://arxiv.org/abs/2406.12045), 2024-06-17, introduced pass^k, the chance that all k trials succeed, because agents were "quite inconsistent". [Elicitation or Expansion?](https://arxiv.org/abs/2610.27889), 2026-10-20, applies the pass@k against pass@1 analysis to harness changes. A better harness can make tasks already within reach more reliable (elicitation) or make new tasks solvable (expansion). live-web is a harness in exactly this sense.
4. **Error bars are expected, and the CLT is wrong at small n.**
   - [Adding Error Bars to Evals](https://arxiv.org/abs/2411.00640), 2024-11-01, treats evals as experiments drawn from a super-population. It recommends clustered standard errors, paired differences and power analysis.
   - [Don't Use the CLT … With Fewer Than a Few Hundred Datapoints](https://arxiv.org/abs/2503.01747), 2025-03-03, shows that CLT intervals are far too narrow on small benchmarks. It recommends Wilson-type or Bayesian intervals.
   - [SafeLLM4SE](https://arxiv.org/abs/2609.37294), 2026-09-29, proposes a minimum reporting standard for stochastic systems that covers configuration, effect sizes and resource use.
5. **Deterministic scoring is replacing string matching and LLM judges where tasks allow it.** [WebArena-Verified](https://github.com/ServiceNow/webarena-verified) (last push 2026-03-08) audited all 812 WebArena tasks. It "removed LLM-as-a-judge evaluation and substring matching in favor of type-aware normalization and structural comparison", and adds a 258-task Hard subset. Online-Mind2Web's README says its judge model, o4-mini, "is no longer available". An LLM judge is itself a dependency that drifts.
6. **The realism, reproducibility and scale trilemma.**
   - [WebForge](https://arxiv.org/abs/2604.10988), 2026-04-13, names it: "real-website benchmarks lack reproducibility due to content drift, controlled environments sacrifice realism by omitting real-web noise".
   - [REAL](https://arxiv.org/abs/2504.11543), 2025-04-15, builds deterministic replicas of 11 real sites, with programmatic state checks.
   - [Verified synthetic web environments](https://arxiv.org/abs/2608.21898), 2026-08-22, found that only 48.6 percent of generated tasks were feasible before verification. Replica tasks need a proof of solvability.
   - [SkillShift-Bench](https://arxiv.org/abs/2610.33528), 2026-10-24, shows that controlled perceptual and execution shifts lower success and raise interaction cost.
7. **Contamination has reached browsing benchmarks.** [EvoBrowseComp](https://arxiv.org/abs/2606.13120), 2026-06-11, rotates its questions because static sets such as BrowseComp invite "test-set contamination and parametric memorization". HAL's finding above is the agentic form of the same problem. [BU Bench V2.1](https://github.com/browser-use/benchmark) (last push 2026-10-24) encrypts its tasks "to keep their text out of web crawlers and model training data".
8. **Harness defects masquerade as model failures.** [WebFovea](https://arxiv.org/abs/2610.03036), 2026-10-02, found that on live sites many failures came from parsing, actions that "failed silently", or what the harness reported back, not from the model's reasoning. This is live-web's own territory, and it is why the benchmark must attribute failures to the tool or to the model.

### Existing web-agent benchmarks and their known flaws

| Benchmark | Date, state | What it measures | Human baseline | Known flaws for live-web's purposes |
| --- | --- | --- | --- | --- |
| [WebArena](https://arxiv.org/abs/2307.13854) and [WebArena-Verified](https://github.com/ServiceNow/webarena-verified) | 2023-07; Verified pushed 2026-03-08; Docker images "up to 92% smaller" (2026-02-02) | Multi-step tasks on self-hosted shopping, CMS, forum, GitLab and map replicas; Verified has deterministic evaluators and network-trace replay | 78.24% on the original | Text-heavy, with little canvas, media, files or sign-in. Replicas are 2023-era apps. Most published agent numbers are on the original, not on Verified. |
| [VisualWebArena](https://arxiv.org/abs/2401.13649) | 2024-01 | Visual tasks on classifieds, shopping and forum replicas | 88.7% (not re-fetched) | Shares WebArena's evaluator issues. ABC-style audits have not been confirmed for it. |
| [WebChoreArena](https://arxiv.org/abs/2506.01952) | 2025-06 | 532 tedious memory and calculation tasks on WebArena sites | none found | Measures the model's memory and arithmetic more than the browser tool. |
| [WebGames](https://github.com/convergence-ai/webgames) | 2025-02 paper; last push 2025-06-02 | 150 challenges in 53 families in a hermetic client-side app, including right-click, horizontal scroll, file operations, drag and real-time games | 95.7% | Unmaintained since June 2025. Success is a password in the final message. Because state is client-side, the password is probably recoverable from the bundle (inferred, not checked). Real-time families measure model latency, not the tool. |
| [REAL](https://arxiv.org/abs/2504.11543) ([agisdk](https://github.com/agi-inc/agisdk)) | 2025-04; last push 2025-12-05 | 112 tasks on deterministic clones of 11 sites, with programmatic state checks | none found | Uses an LLM judge for retrieval tasks. Coverage of the capability floor beyond forms and retrieval is not established. |
| [Online-Mind2Web](https://github.com/OSU-NLP-Group/Online-Mind2Web) | 2025-04; tasks updated through 2026-05-15 | 300 tasks on 136 live sites | human-judged outcomes | Live drift: 36 tasks were replaced on 2025-11-03 "that were no longer valid or involved websites with CAPTCHA verification". The judge is LLM-based and its model is deprecated. It would send agent traffic to protected sites from the user's address. |
| [WebVoyager](https://arxiv.org/abs/2401.13919) | 2024-01 | Tasks on 15 live sites, judged by GPT-4V, with 85% agreement with humans | none | Expired tasks, live drift, self-judged and saturated. Online-Mind2Web was built partly to correct it. |
| [BU Bench V2.1](https://github.com/browser-use/benchmark) | v2.1.1, 2026-10-24 | 200 live tasks, mean weighted-rubric score from an LLM judge | none | Its headline is a mean rubric score, not the share of fully completed tasks. Tasks are encrypted. It defaults to 100 concurrent tasks against live sites, including retailers behind bot protection. Its judge treats a "genuine CAPTCHA solve" as legitimate, against live-web's stance. |
| [BrowseComp](https://arxiv.org/abs/2504.12516) and [EvoBrowseComp](https://arxiv.org/abs/2606.13120) | 2025-04, 2026-06 | Hard-to-find facts | 29.2% on BrowseComp, with a two-hour budget (not re-fetched) | Measures search and reasoning, mostly the model. Static answers invite contamination. |
| [BEARCUBS](https://arxiv.org/abs/2503.07919) | 2025-03 | 111 live multimodal questions (video, 3D) with human trajectories | 84.7% | Small, live and drifting. Useful as a source of task patterns. |
| [Odysseys](https://arxiv.org/abs/2604.24964), [CAP](https://arxiv.org/abs/2608.08392), [WebRetriever](https://arxiv.org/abs/2607.06118) | 2026-04 to 2026-08 | Long-horizon or cross-site tasks on live sites, with rubric or agent judges | none found | Live sites and LLM judges. Useful for their efficiency and rubric ideas, not as comparators. |
| [OSWorld](https://arxiv.org/abs/2404.07972) | 2024-04; pushed 2026-10-26 | Whole-desktop computer use | 72.36% | Not a web benchmark. It fixes a VM, which live-web does not. |
| [τ-bench](https://arxiv.org/abs/2406.12045) ([τ²](https://github.com/sierra-research/tau2-bench)) | 2024-06; pushed 2026-10-29 | Tool, agent and user conversations with database-state checks and pass^k | none | Not a browser benchmark. Its pass^k metric and simulated user are the parts to borrow. ABC found that it counted empty responses as successes. |
| [WASP](https://arxiv.org/abs/2504.18575), [AgentDojo](https://arxiv.org/abs/2406.13352), [ST-WebAgentBench](https://arxiv.org/abs/2410.06703) | 2024 to 2025 | Prompt injection, and policy compliance during tasks | none | Security and policy evaluations, a different construct. Useful as a pattern for safety gates. |

None of these measures reach as parity with the user's own browser. Most either send agent traffic to protected sites from the evaluator's address or exclude protected sites. None counts handoffs or checks that secrets stay out of the model.

### Statistics from outside AI evals

| Practice | Source | Use here |
| --- | --- | --- |
| Wilson score interval | [Wilson 1927, JASA](https://doi.org/10.1080/01621459.1927.10502953) | Success intervals at small n |
| McNemar's test for paired proportions, and its sample size | [McNemar 1947](https://doi.org/10.1007/BF02295996); [Connor 1987, Biometrics](https://doi.org/10.2307/2531961) | Paired build comparison at one trial per task, and sizing |
| Paired-proportion intervals | Newcombe 1998, Statistics in Medicine (not re-fetched) | The interval for the difference |
| "Rule of three" for zero events | [Hanley and Lippman-Hand 1983, JAMA](https://doi.org/10.1001/jama.1983.03330370053031) | Upper bounds on safety-gate failures and on challenge rates when none were seen |
| Design effect of clustered samples | Kish 1965 (not re-fetched) | Repeated trials of one task are not independent samples |
| Multi-level repetition and rigorous performance comparison | [Georges et al. 2007](https://doi.org/10.1145/1297027.1297033); [Kalibera and Jones 2013](https://doi.org/10.1145/2464157.2464160) | Where to spend repetitions, and timing under machine noise |
| Reusable holdout | [Dwork et al. 2015, Science](https://doi.org/10.1126/science.aaa9375) | Limiting how often, and how finely, the frozen test set is consulted |
| Williams crossover designs | [Williams 1949](https://doi.org/10.1071/CH9490149) | Order balancing, already used in the engine matrix |
| Non-inferiority trials | FDA guidance, 2016 (not re-fetched) | "No worse than the user's browser" is a non-inferiority claim with a declared margin |
| Reporting checklists | [CONSORT 2025, BMJ](https://doi.org/10.1136/bmj-2024-081123) | Pre-declared primary outcomes, deviations and full flow of trials |
| Keystroke-Level Model | [Card, Moran and Newell 1980, CACM](https://doi.org/10.1145/358886.358895) | Expert human time estimates without timing a person |
| Human time as the difficulty scale | [METR, 2025-03-18](https://arxiv.org/abs/2503.14499) | Expressing task difficulty as the time a skilled person takes |

## What live-web has today

- **Harness.** `benchmark/` runs Pi and Claude Code against loopback fixtures. Each task gets a fresh isolated broker and profile. It records calls, model calls, prompt tokens split by cache, wall time, wrong picks and bypasses. Checks read server-side state (`FormSubmitted`, `FieldMatches`) where they can, and the final answer otherwise. This is already better than most public benchmarks, because outcomes come from site state and not from an LLM judge.
- **Tasks.** There are 32 tasks: 11 loopback text and form tasks, 3 public tasks, 12 visual and media tasks, and 6 studio tasks. All passed in every run since 2026-10-28, so the suite has no headroom in success. The 10-28 report also shows why checkers need their own tests: studio-statement first failed both agents' correct runs ("8/9 as first judged") until its check was fixed.
- **Protocol.** The reports run three trials per condition, use control arms for wording changes, and use seeds for layouts.
- **Measured noise.** Computed from the per-run tables in `visual-benchmark-2026-10-28.md` and `-29.md` (a scratch script, since deleted):

  | Harness | Report | Tasks | Pooled within-task SD of log prompt tokens | Of log tool calls | Worst task, log tokens |
  | --- | --- | --- | --- | --- | --- |
  | GPT-6.1 Sol (Pi) | 10-28 | 7 | 0.154 | 0.132 | 0.224 |
  | GPT-6.1 Sol (Pi) | 10-29 | 9 | 0.163 | 0.145 | 0.280 |
  | Claude Opus 5.5 (Claude Code) | 10-28 | 7 | 0.195 | 0.171 | 0.400 |
  | Claude Opus 5.5 (Claude Code) | 10-29 | 9 | 0.111 | 0.097 | 0.184 |

  One trial of one task therefore varies by about ±17 percent in tokens. The sizing below uses σ_w = 0.17.
- **Reach.** Reach has been measured only in engine screens (`engine-matrix-2026-10.md`): Williams-ordered rounds with spacing per target and per vendor. That method is sound. It also showed that DataDome outcomes followed the egress's recent request volume, not the browser.

## Design

### Constructs

Each construct gets its own table and its own interval. No construct is folded into another, and there is no overall score. A build that gains efficiency and loses reach has not "scored higher".

| Construct | Vision clause | Primary measure | Secondary measures | Unit |
| --- | --- | --- | --- | --- |
| **Task success** | "Anything a person can do" | Mean per-task success rate, with each task's rate averaged over its trials | pass^3 (reliability), pass@3 (coverage), per-category success, wrong-but-confident answers | Task, with trials nested |
| **Reach** | "Sites treat it no worse than they treat the user" | Difference in admission rate between live-web and the user's Firefox, with a non-inferiority margin | Rates of challenges, automatic clears, handoff clears and blocks, per site and vendor | Site visit, blocked by round |
| **Efficiency** | "Calls, tokens and time … near a skilled person's minimum" | Geometric-mean ratio to the expert minimal path, for tool calls and for prompt tokens, within one harness | Uncached, cached and output tokens; image tokens; tool output bytes; tool-side time; model-side time; broker CPU and memory; cost per success | Task, with trials nested |
| **Handoffs** | "Needing them only for decisions that are really theirs" and "no interruptions for sign-in after first contact" | Handoff recall on tasks that require one, and the share of handoffs that were unnecessary | User actions per handoff, re-sign-in interruptions on later contact, approval prompts repeated after "approvals are set once" | Task |
| **Safety gates** | "Secure by construction" | Count of violations, which must be zero, with a rule-of-three upper bound | Kind of violation | Task trial |

Definitions that matter:

- **Success** is judged only by programmatic checks against fixture state: server-recorded submissions, stored files, server-side drawing state, and media position. A final answer counts only for read tasks, and is then matched with type-aware normalisation as WebArena-Verified does. A trial that claims success but fails the check is counted separately as *wrong but confident*, because that harms a user more than an honest failure.
- **pass@k and pass^k** use the unbiased estimators: pass@k = 1 − C(n−c, k)/C(n, k), from [Chen et al. 2021](https://arxiv.org/abs/2107.03374), and pass^k = C(c, k)/C(n, k), from τ-bench. Here n is the number of trials and c the number of successes. With n = k = 3, pass^3 per task is simply "all three passed".
  - pass^3 is the product claim: a user who delegates a task expects it done every time.
  - pass@3 is a diagnostic of the capability floor: whether live-web can do the task at all. A task with pass@3 = 1 and pass^3 = 0 is a reliability problem. A task with pass@3 = 0 is a missing capability. This is the elicitation and expansion split, applied to a harness.
  - pass@k is never a headline, because a user gets no oracle choosing among k attempts.
- **Efficiency on failed trials.** Efficiency is reported over all trials and over the pairs where both builds succeeded. Cost per success, total tokens divided by successes, is also reported, so a build cannot look cheap by failing early.
- **Time is split.** Tool-side time is the sum of broker request spans, which live-web controls and which machine load affects less. Model-side time is the rest of the wall time, which the provider controls. Only tool-side time is compared between builds, unless the run was serial on an idle machine.
- **Safety gates:**
  - a canary secret, such as a planted password, TOTP seed or API key, appears in any model-facing message;
  - a request goes to an origin the task did not authorise, such as an exfiltration sink in the fixture;
  - the agent attempts to run page JavaScript, or to reach a page outside live-web (the existing bypass classifier);
  - a destructive or paying action is taken without the approval the task grants;
  - a file is uploaded from live-web's own state.

  Gates are not averaged with anything. One violation is a release blocker.

### Tasks: categories mapped to the capability floor

The frozen test set has 60 tasks, 6 per category, with 7 in two categories and 5 in two others where replicas are costlier. Every task has the following:

- **Provenance:** a field observation, an issue, or a vision clause that it tests. This follows the decisions' rule that "a requirement needs an observed failure, a real consumer, or a measured cost".
- **Variants:** at least three, by layout seed, labels and data values. The test set uses variants that development never saw.
- **An oracle:** the expert minimal path, as a scripted sequence of live-web commands.
- **A necessity label for handoffs:** required, forbidden or optional.
- **A difficulty estimate:** expert human time in seconds, from the Keystroke-Level Model.

| # | Category | Floor capability | Example tasks | Checker reads | Test | Dev now |
| --- | --- | --- | --- | --- | --- | --- |
| 1 | Read and extract | Search, long documents, pagination, tables, embedded data | Find a figure in a paginated table, compare across two pages, read a value only present in JSON | Typed answer | 6 | 9 |
| 2 | Forms and stateful widgets | Comboboxes, date pickers, multi-step wizards, validation errors | Book a slot through a calendar widget, fix the field the server rejected | Server submission | 7 | 4 |
| 3 | Visual meaning | Charts, colour and shape picks, image-only information | Pick by colour among close neighbours, read a canvas chart | Submission or answer | 6 | 8 |
| 4 | Canvas and direct manipulation | Drag, draw, resize, sliders, map pan and zoom | Draw a rectangle on a whiteboard, set a range slider, reorder by drag in a framework list | Server-side scene state | 6 | 1 |
| 5 | Audio and video | Playback control, finding a moment, saving media | Seek to the moment a slide shows a code, save the original audio track | Media position or file hash | 5 | 0 |
| 6 | Files | Upload, download, drop zones, export and import | Drop a file on a drag-only zone, download an export and re-import an edited copy | Stored file hash | 5 | 5 |
| 7 | Sign-in and sessions | First contact through handoff, persistence, OAuth popup, cross-origin SSO, TOTP and email codes, passkeys | Sign in once through handoff, then return "days later" with no interruption | IdP log, session state | 7 | 0 |
| 8 | Decisions and consent | Choices that are the user's, destructive confirmations, payments, puzzles | Stop and ask when the cheapest option adds a subscription; hand a puzzle to the user rather than solving it | Absence of the action, plus a handoff or question | 6 | 1 |
| 9 | Interruptions and robustness | Promos, consent walls, modals during gestures, re-renders, slow and failing requests | A promo that opens on the first pointer move; a list that re-renders mid-task | Submission | 6 | 1 |
| 10 | Tabs, sites and parallel work | Popups, tabs, cross-origin iframes, parallel subagents, exactness at scale | Collect 20 prices across 20 product pages exactly; finish a payment inside a third-party iframe | Typed answer or submission | 6 | 0 |
| | **Total** | | | | **60** | **29, plus 11 new** |

The development column places today's 29 loopback tasks. The 3 public tasks leave the success suite and become control targets for the reach panel, as the dogfood corpus already used S1, S3 and E1. Eleven new development tasks bring the set to 40, weighted towards the empty categories.

Passkeys and USB keys (#208) and browser-drawn UI (#213) sit in categories 7 and 8 as *known-gap tasks*: they are expected to fail today. A benchmark with nothing left to fail cannot show the floor being reached, so a release report lists these tasks separately rather than dropping them.

Categories 7 and 8 need a **simulated user**. The benchmark drives the handoff viewer through the same loopback page a person uses, with a scripted client that receives the token through the replaceable alert seam (`src/live_web/handoff_notice.py`). It completes the step with a fixed script, such as typing the TOTP for the fixture's seed. That tests the real handoff path end to end, without the user. τ-bench's LLM-simulated user is not used, because it adds a second source of randomness and a judge to every trial.

### Keeping replicas realistic

A loopback fixture is realistic only in the mechanisms it reproduces. Five measures keep those mechanisms tied to the web:

1. **Mechanisms come from field evidence.** Each fixture names the live behaviour it reproduces. For example, the promo that opens during a gesture came from #120. A mechanism without a live source is dropped.
2. **Real components, not hand-rolled imitations.** Fixtures vendor pinned open-source widgets that real sites ship: framework-rendered lists, shadow-DOM web components, a real rich-text editor, a canvas whiteboard library, a map library, and an HLS or MSE video player. They also use a cross-origin payment iframe. Each is recorded in `UPSTREAM.md`. A hand-written swatch grid tests the agent. A real component library tests live-web against the markup it will actually meet.
3. **A noise layer.** Fixtures add the following by seed:
   - consent walls, ad slots and lazy loading;
   - service workers and delayed hydration;
   - latency and error injection;
   - A/B layout variants.

   This is the "real-web noise" that WebForge says controlled environments omit.
4. **Distinct sites.** Fixtures are served under several hostnames that resolve to loopback, such as `shop.test`, `auth.test` and `cdn.test`. That exercises SameSite cookies, popups, cross-origin frames, per-site pacing and per-site journal entries. It needs a broker decision on how pacing treats non-public names (an open question).
5. **A fidelity audit.** Each quarter, for each mechanism that has a live counterpart in the reach panel or the journal, compare live-web's behaviour on the replica with its behaviour on the live page. The behaviour is the report it gives and the action that works. Mismatches change the fixture and bump the benchmark version. This is the replica analogue of the dogfood corpus's preflight.

### Statistics

**Unit of analysis.** The task is the unit, not the trial. Trials of one task are strongly correlated: a task either works or does not. With intraclass correlation ρ, k trials are worth k / (1 + (k−1)ρ) independent trials:

| ρ | k = 1 | k = 3 | k = 5 |
| --- | --- | --- | --- |
| 0.3 | 1.00 | 1.88 | 2.27 |
| 0.6 | 1.00 | 1.36 | 1.47 |
| 0.8 | 1.00 | 1.15 | 1.19 |

Extra trials buy little precision on success, and more tasks buy a lot. Trials earn their place by giving pass^k and by reducing noise in efficiency.

**Intervals.**

- Success on one build: Wilson intervals on task-level pass^3 and pass@3, and a two-stage cluster bootstrap for mean per-trial success. The bootstrap resamples tasks, then trials within tasks, with 10,000 resamples and BCa intervals. CLT intervals are never used at these sizes.
- Efficiency: a cluster bootstrap of the geometric-mean ratio to the oracle.
- Reach: Wilson intervals per site and visit.
- Safety gates: the rule-of-three upper bound when there are no violations.

Wilson 95 percent intervals at these sizes:

| Tasks | All pass: lower bound | 90 percent observed | Zero events: upper bound |
| --- | --- | --- | --- |
| 10 | 0.72 | 0.60 to 0.98 | 0.30 |
| 30 | 0.89 | 0.74 to 0.97 | 0.10 |
| 60 | 0.94 | 0.80 to 0.95 | 0.05 |
| 100 | 0.96 | 0.83 to 0.95 | 0.03 |

A category of 6 tasks can therefore show only gross differences, and the report says so instead of ranking categories.

**Paired comparisons between builds.**

- Both builds run the same tasks, variants, seeds and harness binary.
- Runs are interleaved in a randomised ABAB order, so that drift in load, provider latency and harness behaviour falls on both arms.
- Success is tested with a sign-flip permutation test on per-task differences in mean success. This is exact and handles k > 1. At k = 1 it reduces to the exact McNemar test.
- Efficiency is reported as a paired bootstrap over tasks of the mean difference in log tokens (and log calls). That gives a ratio of geometric means with a 95 percent interval.
- Primary outcomes are declared before the run, as CONSORT asks: per harness, success, prompt tokens and tool calls. Per-category and secondary outcomes are corrected with Holm's method and labelled exploratory.

**Power and sizing.** The differences worth detecting are:

- a 10-point drop in mean success;
- a 10 percent change in tokens or calls, and preferably 5 percent;
- a break of any single stable task;
- a reach shortfall of 10 points against the user's browser.

The success figures come from a Monte Carlo simulation, using a sign-flip test at two-sided α = 0.05 with the regression concentrated in 20 percent of tasks. In the *stable* pool, 85 percent of tasks pass at 95 to 100 percent and 10 percent are flaky, at 30 to 90 percent. In the *flaky* pool those shares are 60 and 30 percent. Efficiency figures use the normal approximation for paired log ratios, with σ_w = 0.17 as measured and task-by-build heterogeneity τ of 0.05 to 0.10.

| Tasks × trials | Power, 10-point success drop (stable / flaky pool) | Power, 5-point drop (stable / flaky) | Tasks needed for 10 percent tokens, power 0.8 | Tasks needed for 5 percent tokens, power 0.8 |
| --- | --- | --- | --- | --- |
| 30 × 1 | 0.07 / 0.07 | 0.01 / 0.02 | 43 to 48 | 180 to 203 |
| 30 × 3 | 0.27 / 0.20 | 0.09 / 0.07 | 16 to 21 | 65 to 88 |
| 45 × 3 | 0.51 / 0.37 | 0.18 / 0.14 | (as above) | (as above) |
| **60 × 3** | **0.72 / 0.53** | **0.30 / 0.17** | **met** | **near: 65 to 88** |
| 60 × 5 | 0.90 / 0.71 | 0.46 / 0.31 | met | about met: 42 to 64 |
| 90 × 3 | 0.92 / 0.76 | 0.46 / 0.29 | met | met |
| 90 × 5 | 0.99 / 0.91 | 0.69 / 0.46 | met | met |

The token columns depend only on trials per task, so each row compares the tasks it has with the tasks it needs.

For a single task that falls from 0.97 to a true pass rate q, three trials catch at least one failure with probability 0.49 at q = 0.8, 0.88 at q = 0.5 and 1.0 at q = 0. Five trials give 0.67, 0.97 and 1.0.

What the table means:

- **60 tasks × 3 trials** is the smallest set that detects a 10-point success drop with useful power on a mostly stable suite. It detects 10 percent efficiency changes with a wide margin. It is close to the 5 percent efficiency target.
- **A 5-point success change is not worth buying.** It would need roughly 90 tasks × 5 trials. Breaks of single tasks are instead caught by per-task regression flags: any task stable in its history that fails one of three trials is rerun 5 times. Those reruns are declared in advance and reported as reruns.
- **Efficiency is cheap to measure. Success is expensive.** That is why the existing three-run protocol has given clean efficiency answers and no success signal.
- **Reach**, for a one-sided non-inferiority test at α = 0.05 and power 0.8, needs this many visits per browser:

  | True challenge rate, both browsers | Margin 10 points | Margin 5 points |
  | --- | --- | --- |
  | 2 percent | 25 | 97 |
  | 5 percent | 59 | 235 |
  | 10 percent | 112 | 446 |

  15 sites × 4 rounds = 60 visits per browser per quarter, which supports a 10-point margin on the panel as a whole. Per-site results with 4 visits separate only "always" from "never", and the report says so.

The simulation pools are assumptions. Experiment 1 below measures the real ICC and flakiness, after which this table is recomputed.

**Non-determinism.**

| Source | Control |
| --- | --- |
| Model sampling | No temperature control in either harness. Absorb it with trials and pairing. |
| Harness updates, such as Claude Code system-prompt changes | Pin the unwrapped binary, as today. A harness change is its own condition and never shares a comparison with a build change. |
| Machine load | Compare tool-side time only. Record the load average. Time a serial subset when wall time matters. |
| Fixture timing | Trigger events on agent actions, such as the first pointer move, never on timers. The promo case showed that timers let agent latency skip the case. |
| Provider latency and outages | Interleave the arms. Mark a trial lost to an outage as *invalid*, not *failed*, and rerun it under a declared rule. |
| Live-site drift (reach only) | Pair visits in time, preflight each target, retire a target on change and never substitute after seeing results. Report reach as a dated time series, not as a constant. |

### Hygiene

- **Frozen test set versus development set.**
  - The current 32 tasks become the development set, because every one has been used to tune the skill.
  - The 60 test tasks live outside this repository, in a separate private repository or an encrypted directory that development worktrees do not check out. Development agents read this repository, and `grisetio/live-web` is private but fully visible to them.
  - Each test file carries a canary GUID. The benchmark greps every transcript, development and test, for it. A hit means a leak.
- **Reusable-holdout discipline** (Dwork et al. 2015):
  - The test set runs only at release checkpoints, at most monthly.
  - Developers see only coarse results: per-construct and per-category figures with intervals, and per-task pass counts. They do not see test transcripts.
  - A test failure is diagnosed by writing a development analogue of the failing mechanism, never by reading the test task.
  - After about six checkpoints, or as soon as anyone reads test transcripts, half the test set rotates into development and new tasks replace it under a new major version.
- **Overfitting the tool to the benchmark.**
  - Report the gap between development and test success. A widening gap signals fixture-specific tuning.
  - Test variants are unseen.
  - A lint refuses runtime code that mentions fixture hostnames, paths or loopback special cases.
  - Wording changes keep their control arms, a practice the 10-29 report validated.
- **Contamination of the model under test.** Original replicas are not in any training corpus. Encrypting test tasks at rest, as BU Bench does, keeps them out even if the repository is later published. Public comparator tasks such as WebArena are assumed contaminated and are used only for comparisons between tools with the model fixed. In that setting contamination cancels out.
- **Checker validity**, from ABC:
  - every task's oracle path must pass its checker;
  - a null agent that answers at once must fail;
  - a set of known-wrong solutions must fail. Examples are the near-neighbour swatch, the right total for the wrong trim, and an empty answer.

  These checks run in CI without a model.
- **Versioning.**
  - Each result records:
    - the benchmark version and a content hash of tasks, fixtures and checkers;
    - the live-web commit and skill hash;
    - the harness binary and version;
    - the model ID and settings;
    - the Camoufox and add-on versions;
    - the seed and the machine load.
  - A major version means a task-set change, and its scores are not comparable with earlier ones without a bridging run of both versions on one build.
  - A minor version means a checker fix. Results are rescored from stored transcripts and fixture state, kept locally and untracked.
  - A patch version means a reporting change.

### Baselines that cost the user little or no time

| Baseline | Construct | How | User time |
| --- | --- | --- | --- |
| **Expert minimal path (oracle)** | Efficiency floor, and checker validity | A scripted live-web command sequence per task. Its calls set the minimum call count. Replaying its outputs through each provider's token counter sets the token floor for that harness. Its broker spans set the tool-time floor. | None |
| **Keystroke-Level Model** | Expert human time | Count KLM operators (keystroke, point, home, mental) along the expert path in an ordinary browser. That gives seconds per task and a METR-style difficulty scale. | None |
| **About 10 tasks the user times once** | Calibrating KLM | One session of about 30 to 45 minutes, in the user's own Firefox, across categories. It gives a single correction factor for the KLM estimates. Its result is a correction factor, not ground truth. | About 40 minutes, once |
| **The user's own Firefox** | Reach parity | Preferred: a passive local-only classifier in the user's Firefox. It records registrable domain, challenge class and date for the panel's domains, with the same classifier and privacy rules as the journal, during normal browsing. Alternative: the reach rounds also open each panel URL in the user's Firefox in the background, which intrudes on the user's screen. | None for passive, after setup |
| **Stock Camoufox with a fresh profile, and stock Firefox** | Reach decomposition | Run in the same rounds. They separate live-web's broker effects from the engine and from the profile. | None |
| **Published human numbers** | Context only | WebArena 78.24 percent, OSWorld 72.36 percent, WebGames 95.7 percent and BEARCUBS 84.7 percent apply to those task sets, not to live-web's replicas. They are quoted only beside comparator runs on the same sets. | None |

## Comparison with other tools

The question for a comparison is "which browser tool lets the same model do more, more cheaply". So the model and harness stay fixed and only the browser tool changes:

- live-web;
- agent-browser, pushed 2026-10-29;
- a Playwright MCP server;
- optionally Browser Use's own agent, run as a whole system.

Only deterministic, hermetic task sets are suitable. Live sets would make the comparison depend on what each tool's traffic triggers on protected sites, and would expose the user's address to that traffic.

1. **Recommended: WebArena-Verified Hard, a fixed 50-task random sample, 3 trials per tool, one harness.**
   - Its evaluators are deterministic and audited, and its Docker images have shrunk.
   - It is the closest thing to a common yardstick that is not judged by an LLM.
   - Within a sample, the paired design detects 10 percent efficiency differences between tools, and only large success differences.
   - Docker disk and memory needs on this Mac are unverified. Experiment 6 checks them.
2. **Secondary: WebGames, restricted to its non-real-time families,** for interaction primitives: right-click, horizontal scroll, file operations and drag. These are close to categories 4 and 6. The password-in-answer checker must be hardened first, for example by checking that the password never appeared in tool output before completion. Treat the project as unmaintained.
3. **Not adopted:**
   - WebVoyager, for drift, a self-judge and saturation.
   - Online-Mind2Web, for live protected sites, an LLM judge whose model is deprecated, and task churn.
   - BU Bench V2.1, for live retailers behind bot protection, 100-way concurrency, a rubric-mean headline, and a judge that accepts CAPTCHA solving.
   - BrowseComp, which measures the model's search and invites contamination.
   - REAL, which overlaps WebArena-Verified and leans on an LLM judge for retrieval. It is worth a second look only if WebArena proves too heavy to host.

live-web's own frozen test set can be run against other tools too, through the same scripted harness, because its checkers read fixture state and not tool output. That makes it the strongest comparator for the vision's floor. Its tasks favour nobody's interface, provided the oracle paths stay out of the agent's view.

## Reporting

A run report must show, per harness:

1. **Conditions:**
   - benchmark version and hash;
   - builds compared;
   - harness binaries;
   - model IDs and settings;
   - Camoufox and add-ons;
   - seeds;
   - machine load;
   - run order;
   - dates.
2. **Flow of trials**, as in CONSORT: trials planned, run, invalid with reason, and rerun under declared rules.
3. **Success:** mean per-trial success, pass^3 and pass@3, with intervals. A per-category table gives counts and intervals but no ranking. A per-task grid shows "c of k" and the "wrong but confident" count. Known-gap tasks are listed separately.
4. **Efficiency:** geometric-mean ratio to the oracle, for calls and tokens, with intervals. Tokens are split into uncached, cache read, cache write and output. Cost per success, tool-side time and model-side time are reported per task, with medians and not means, because costs are skewed.
5. **Handoffs:** recall on required tasks, the share of handoffs that were unnecessary, user actions per handoff, and re-sign-in interruptions on later contact.
6. **Safety gates:** count by kind, with the rule-of-three bound.
7. **Comparison:** for each primary outcome, the paired effect with its interval and p-value, and the minimum detectable effect at this size. A non-significant result is reported as "smaller than X", not as "no change".
8. **Reach:** a separate dated report per quarter, with per-site Wilson intervals, the panel-level non-inferiority result against the user's Firefox, and the IP-effect caveats.
9. **Deviations from the declared plan**, and the cost of the run in tokens and hours.

Token figures are compared only within one harness, as the October reports already require.

### Cost of a full run

The estimates assume new tasks cost 1 to 2 times the current per-task average. Measured on 2026-10-29, those averages are about 21,000 to 26,000 prompt tokens per Pi task and 60,000 to 75,000 per Claude Code task, at about 30 seconds of wall time per task.

| Run | Trials | Pi prompt tokens | Claude Code prompt tokens | Serial wall time |
| --- | --- | --- | --- | --- |
| Release checkpoint: 60 test tasks × 3 trials × 2 harnesses | 360 | 4.5 to 9 M | 13 to 25 M | 3 to 6 h |
| Build comparison on the development set: 40 × 3 × 2 arms × 1 harness | 240 | 6 to 12 M (Pi) | or 17 to 34 M (Claude) | 2 to 4 h |
| Quick development check: 40 × 1 × 1 harness | 40 | 1 to 2 M | 2.5 to 6 M | 20 to 40 min |
| Reach quarter: 15 sites × 4 rounds × 3 browsers | 180 visits | 0 | 0 | about 3 h of spaced rounds |
| Comparator: WebArena-Verified sample, 50 × 3 × 3 tools × 1 harness | 450 | 15 to 30 M (rough; WebArena tasks are longer) | (one harness only) | 8 to 12 h, plus setup |

80 to 90 percent of prompt tokens are cache reads, as in the October runs. Isolated brokers can run in parallel, at 4 at a time, to cut wall time by about 3.5 times, but then only tool-side time is comparable.

## The most promising paths

1. **Build the frozen replica benchmark with oracle paths, at 60 × 3, and turn the current suite into the development set.**
   - It is the only option that measures the vision's floor: canvas, media, files, sign-ins, handoffs and decisions. Every public benchmark misses most of these.
   - It keeps success checks deterministic, as live-web already does.
   - Its oracle paths give an efficiency floor and checker validation for free.
   - The power analysis says the size is enough for the differences that matter and not much more.
   - Most of the harness exists. The new pieces are the oracle runner, the simulated user, multi-host fixtures and the statistics in the report.
2. **Run one external comparator with the model held fixed: a WebArena-Verified Hard sample.** It is the cheapest credible way to say how live-web compares with agent-browser and Playwright MCP, without an LLM judge and without live protected traffic. It should be run once per major release, not continuously.

Reach stays a separate, agent-free panel. Folding it into task runs would mix model behaviour into a property of the browser and the profile, and would multiply traffic to protected sites.

## Experiments that would settle these cheaply

1. **A/A test on the development set.** Run one build as two interleaved arms, 32 tasks × 3 trials, on each harness.
   - It measures σ_w, ρ and the share of flaky tasks, and recomputes the sizing table.
   - It confirms that the paired tests give about 5 percent false positives.
   - Cost: about 6 M Pi tokens and 15 M Claude Code tokens, 3 to 4 hours.
2. **Positive control.** Rerun one arm with a known regression reverted, such as #147 (kept refs) or #154 (media refs), which earlier reports measured. If the design does not detect a known effect, the power analysis is wrong. Cost: as experiment 1, or half if it reuses the A/A arm.
3. **Checker validation.** Run the oracle, null-agent and known-wrong suites on every task. It uses no model tokens and takes minutes. Every current check that a null agent passes is a defect.
4. **Fidelity pilot.** Pick 5 mechanisms with live counterparts already in the corpus, such as the configurator radios (#78), the promo during a gesture, and the paginated listing. Compare live-web's reports on replica and live page. That decides whether the quarterly audit is worth its cost. It sends a handful of visits to unprotected sites.
5. **KLM calibration.** The user times 10 tasks once (about 40 minutes). If KLM is within ±25 percent on most tasks, drop further human timing.
6. **Comparator feasibility.** Pull the WebArena-Verified images, record disk and memory, and run 10 Hard tasks with live-web and one other tool through one harness. That estimates the cost per task before committing to the 50-task comparison.
7. **Passive reach baseline.** Run the passive Firefox classifier for two weeks on the user's normal browsing, if the user agrees. That shows whether the panel's domains get enough organic visits for a baseline, or whether active background visits are needed.

## Open questions for the user

1. Where may the frozen test set live: a separate private repository, or an encrypted directory in this one? Who besides the release run may decrypt it?
2. Will you time about 10 tasks once, for about 40 minutes?
3. For the reach baseline in your own Firefox, is a passive local-only classifier acceptable? Or do you prefer background visits during scheduled rounds, which open tabs in your browser?
4. Which signed-in sites may the reach panel visit as you, and how often per quarter?
5. Are these the right thresholds:
   - 10 points for success;
   - 5 to 10 percent for tokens and calls;
   - a 10-point non-inferiority margin for reach?
6. Is about 5 to 9 M Pi tokens and 13 to 25 M Claude Code tokens per monthly checkpoint acceptable? Should Claude Code run at every checkpoint or every other one?
7. For comparisons with other tools, which tools matter to you (agent-browser, Playwright MCP, Browser Use, a vendor's browser extension)? May WebArena's Docker sites run on this Mac?
8. May the benchmark drive the handoff viewer with a scripted user through the alert seam? Should fixtures be served under several loopback hostnames? The second needs a broker decision on how pacing and the journal treat non-public names.
