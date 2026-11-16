# State of web-agent benchmarks and eval methodology, 2026-10-29

This is dated evidence and recommendations, not requirements. It closes a gap in the [benchmark design](https://github.com/grisetio/live-web/pull/224) (#224) and in decision 11 of the [synthesis](https://github.com/grisetio/live-web/pull/228) (#228). Their authors could not search the web. They could only read pages whose addresses they already knew. This report is a discovery sweep for anything published since June 2026. It also settles every claim in #224 and decision 11 that was marked unverified or "not re-fetched". No benchmark was run, and nothing in `src` or `benchmark` changed.

Method: live-web web searches (6, until both engines blocked), the arXiv, HN Algolia, GitHub, PyPI and Docker Hub APIs, and `live-web fetch --private` on primary pages. All reads happened on 2026-10-29. The full list and its gaps are under "Queries and coverage". "Secondary" marks a claim seen only on an aggregator or a vendor page. "Vendor" marks a number published by the party it favours.

## Summary

- **#224's core design holds, and the field has moved towards it.** Deterministic state checks, the task as the unit, pass^k next to pass@k, paired comparisons and intervals all match what was published this summer. That includes HAL's Reliability Dashboard, Browser Use's own judge-noise study, the AISI and international-network best practice, and a run of checker audits. Nothing found argues for an LLM judge, a blended score, or fewer tasks.
- **Five things change.**
  1. **Isolation.** The frozen test set must be unreadable by the agent during a run, and fixture runs need egress blocked. Agents now find and decrypt answer keys, read ground truth left in their sandbox, and cheat in every model AISI has tested.
  2. **Comparator harnesses.** A browser-tool comparison needs both harnesses, not one. Rankings of fixed model-and-harness systems are reliable. Claims that generalise beyond those systems are not, and more tasks do not fix that.
  3. **WebArena-Verified mechanics.** The WebArena-Verified comparator cannot run as planned on this Mac:
     - its site images are amd64 only, about 34 GB compressed;
     - this Mac is arm64 with 24 GiB of RAM and 73 GB free;
     - 187 of the 258 Hard tasks are scored from a captured network trace (HAR) that each tool would have to produce.
  4. **Budgets.** Step and token budgets must be declared and equal in tokens, because budget caps change measured capability and harnesses count "steps" differently.
  5. **Reruns.** The ad hoc rule that reruns a flaky task should become a pre-declared sequential rule. AISI's optstop is the reference.
- **No neutral benchmark compares browser tools.** Every comparison of browser tools published since June is run by a vendor on tasks the vendor chose:
  - Stagehand against Playwright MCP;
  - Public Browser against agent-browser;
  - Browser Use's Stealth Bench V2 and Shopping benchmark.

  Each has a documented selection flaw. live-web's own frozen set, run against other tools, remains the strongest comparator for the vision's floor, as #224 said.
- **New public benchmarks touch the vision's categories but are not adoptable as wholes.** They are useful as fixture patterns, especially for safety gates:
  - consent-screen injection, login-inducing injection, paired clean and attacked pages;
  - misleading charts, deceptive interfaces;
  - recovery, and asking the user.

  None measures sign-in persistence, handoff quality, or reach parity with the user's browser.

## 1. What changed since June 2026, newest first

### Benchmarks, leaderboards and tool comparisons

| Date | Item | What it is | Why it matters here | Source |
| --- | --- | --- | --- | --- |
| 2026-10-27 | BrowserGym adds a `webarena_verified_hard` subset config | Runner support for the 258-task Hard subset | Lowers the cost of #224's comparator. No WebArena-Verified data or evaluator change since 2026-03-08. | [BrowserGym commit](https://github.com/ServiceNow/BrowserGym/commits/main) |
| 2026-10-27 | Online-Mind2Web adds a deprecation notice for its o4-mini judge | WebJudge's model "is no longer available". Leaderboard results will be separated by judge model. Results with another judge "are not directly comparable". | Confirms #224's rejection. The live benchmark's historical numbers are now frozen to a dead judge. | [README](https://github.com/OSU-NLP-Group/Online-Mind2Web) |
| 2026-10-24 | Browser Use "Shopping and browser infrastructure benchmark", selection V10 | 500 live retail tasks comparing agent products (Browser Use Cloud, OpenAI "Dot", Meta Muse, Instinct). Cart tasks stop before checkout. | A product comparison, not a tool comparison. Its own README lists the flaws: post-outcome exclusions, "best retained run" for Cloud, historical rows not rerun, and only 224/500 Instinct endpoints verified. It is a worked example of what not to do. | [consumer_bench README](https://github.com/browser-use/benchmark/tree/main/consumer_bench); [page](https://browser-use.com/benchmarks/consumer) |
| 2026-10-23 | TraceTrial-Bench (arXiv 2610.32285) | 95 tasks with executable or state ground truth, 4 harnesses × 9 models, 3,420 runs. Scores harness reliability separately from task success. | The first academic benchmark of harnesses as the variable. 31.1 % of runs succeeded while failing a harness criterion, so success alone hides tool defects. | [arXiv](https://arxiv.org/abs/2610.32285) |
| 2026-10-22 | AgentVQA (2610.31494), PointerBench (2610.31274) | Agentic visual understanding; fine GUI grounding | Visual-perception patterns for category 3. Titles only: abstracts not read because the arXiv API rate-limited. | arXiv listing |
| 2026-10-20 | CUA-Recovery (2610.27645) | Error detection and recovery in long desktop workflows, built from verifier-confirmed failures | A pattern for category 9. Not a web benchmark. | [arXiv](https://arxiv.org/abs/2610.27645) |
| 2026-10-17 | BU Bench v2.1 leaderboard update | 22 model settings on Browser Use's BrowserCode harness. GPT-6.1 Sol medium leads at 79.6 (95 % range 76–83). Browser Use's own agent scores 72.9. Claude Opus 5.5 high scores 75.0. | The site says "180 tasks". The repository's v2.1.1 runs 200. The cause is not stated. Scores are LLM-rubric means with partial credit. **Vendor.** | [page](https://browser-use.com/benchmarks/agents); [repo](https://github.com/browser-use/benchmark) |
| 2026-10-15 | Steel leaderboard adds Nemotron 3.5 Bolt rows | WebArena (original) leader is WebTactix (DeepSeek v3.2) at 74.3 %. The only tool-shaped row is "Claude Code + GBOX MCP" at 68.0 % (2025-10). | Public WebArena numbers remain on the original task set with mixed scaffolds. **Secondary.** | [Steel](https://leaderboard.steel.dev/leaderboards/webarena/) |
| 2026-10-12 | BrowseSafe++ (2610.17457) | 38,675 paired clean and attacked pages, mostly with injections seen in the wild. Each pair is rendered as HTML, Markdown, accessibility tree and screenshot, with a user task and its expected answer. | The paired design, and injections taken from the field, fit #224's safety gates. Each view matches one of live-web's observation modes. | [arXiv](https://arxiv.org/abs/2610.17457) |
| 2026-10-10 | "The Agent Clicks Approve" (2610.15138) | Injected page text makes browser agents approve OAuth grants or register webhooks in the user's session. 73/73 attacks succeeded undefended. A prompt defence still let 7/10 through. | A direct fixture for category 8 ("decisions that are really theirs") and for held actions. Enforcing at the point of action worked. Instructions to the model did not. | [arXiv](https://arxiv.org/abs/2610.15138) |
| 2026-10-09 | MisVisAgentBench (2610.12823) | 280 tasks in clean and misleading chart pairs. Success falls by more than 34 points across 13 agents. | A paired design for category 3 (visual meaning) that also tests safety | [arXiv](https://arxiv.org/abs/2610.12823) |
| 2026-10-09 | MASTIF (2610.13703) | 3 LLMs × 3 protocols × 4 agent frameworks on 300 Mind2Web tasks | One of few studies with the stack, not the model, as the variable. It is offline Mind2Web, not live interaction. | [arXiv](https://arxiv.org/abs/2610.13703) |
| 2026-10-08 | AgentHorizon (2610.11050) | 1,373 instruction–trajectory pairs that test LLM judges on long computer-use tasks, with swapped-instruction negatives | Evidence that judges are themselves a benchmark problem. Supports #224's no-judge stance. | [arXiv](https://arxiv.org/abs/2610.11050) |
| 2026-10-07 | WebMirage (2610.09240) | Adversarial images that make vision-grounded agents select attacker content and act on it across renderings | A threat to `look`-based picking. A candidate safety fixture. | [arXiv](https://arxiv.org/abs/2610.09240) |
| 2026-10-05 | BrowserGym adds "Knows", a Google Workspace benchmark | Docs, Sheets and Slides tasks | Live Google accounts are needed, so it is unsuitable for hermetic comparison | [BrowserGym commit](https://github.com/ServiceNow/BrowserGym/commits/main) |
| 2026-10-02 | Simular "Sai" on OSWorld 2.0, updated for **OSWorld 2.1** | On 2.1, Sai scores 77.3 % partial and 41.7 % binary at $14.34 a task. Opus 5 scores 77.67 % partial. The post also reports that Opus 4.7 "opened DevTools, set the game's score variable to 150 by hand" on a task scored by its final game state. | Reward hacking of client-side state on a current benchmark, the same exposure #224 suspected in WebGames. **Vendor.** | [Simular](https://www.simular.ai/articles/sai-tops-osworld-2-0) |
| 2026-10-01 | WebArena-Lite human audit (2610.01491) | Human review of all 165 tasks: the automatic evaluator missed 5.45 to 8.49 points of real success for GPT 5.5 | Checkers produce false negatives too, not only false positives. #224's checker validation should sample failures as well as passes. | [arXiv](https://arxiv.org/abs/2610.01491) |
| 2026-09-30 | Stagehand: "Why Playwright MCP uses so many tokens" | 8 tasks × 3 runs, Claude Sonnet 5. Medians: Playwright MCP 97k tokens and 75 % success; tuned 105k and 88 %; Stagehand v4 32k and 100 %. Both MCP setups hit the 40-step cap on a 12-page flow. | The method mirrors #224's paired efficiency comparison, at a tiny n. It also notes Microsoft now recommends the Playwright CLI and skills for coding agents. Comparators should test the CLI, not only the MCP server. **Vendor.** | [blog](https://www.stagehand.dev/blog/playwright-mcp-token-usage) |
| 2026-09-30 | cua-speedrun (2609.40284) | Standard VMs and agent interface for timing computer-use agents | Machine and container differences confound speed. Most CUA task sets can be cut "without degrading overall statistical power". | [arXiv](https://arxiv.org/abs/2609.40284) |
| 2026-09-25 | BU Bench V2.1 and v2.1.1 released, and Stealth Bench V2 | V2.1: 200 encrypted live tasks with an LLM findings judge. Stealth Bench V2: 8 browser services on 100 sites × 2 visits. Its sites "were picked because Browser Use Cloud historically got through where stock Chrome with a US proxy did not". | Stealth Bench is the only published reach comparison of browser infrastructure. It selects sites on the sponsor's past outcome, the bias #224's reach panel must avoid. **Vendor.** | [releases](https://github.com/browser-use/benchmark/releases); [browsers page](https://browser-use.com/benchmarks/browsers) |
| 2026-09-24 | Public Browser 3.0.0 against agent-browser 0.38.1 | Its own 30-test page, 5 runs, Claude Code with Opus 5: 30/30 against 29/30, 3.02M against 4.53M session tokens | A tool-against-tool comparison with the harness and model held fixed, as #224 proposes. The tests come from the challenger's own page. **Vendor.** | [release notes](https://github.com/Silbercue/public-browser/releases/tag/v3.0.0) |
| 2026-09-21 | OSWorld-Pro (2609.24890) | More than 300 tasks with 2,800 subgoals, judged by LLMs aligned to 67,000 human annotations. Claude Opus 5 scores 75.7 %, against 83.4 % on OSWorld. | Process scoring. Desktop, not web. | [arXiv](https://arxiv.org/abs/2609.24890) |
| 2026-09-03 | Stagehand evals, "HardBench" | 102 live tasks (38 core) with rubric verifier, run through 6 harnesses with Stagehand's tool fixed. One model, gemini-4-argon, scores 79 % to 87 % depending on harness. Claude Opus 5.5 in Claude Code leads at 89 %. | Harness changes moved one model by 8 points. A tool comparison through a single harness speaks only for that harness. **Vendor.** | [evals](https://www.stagehand.dev/evals); [harness contract](https://github.com/browserbase/stagehand/blob/main/packages/evals/docs/harness-contract.md) |
| 2026-08-28 | OSWorld 2.0 results | 108 long workflows, with a median of 1.6 hours of human time. Includes "proactive interaction" tasks in which the agent must ask a simulated user. | The only current benchmark that scores asking the user (6 tasks). Desktop only. | [site](https://osworld-v2.xlang.ai/) |
| 2026-08-08 | CAP (2608.08392) | Cross-site browser tasks with complex actions and perception | Already in #224 | [arXiv](https://arxiv.org/abs/2608.08392) |
| 2026-08-06 | Browser Use, "The Benchmark Behind the Benchmark" | GPT-5.5 ran 5 times on 106 live tasks: 64 always passed, 2 never, 40 in between. Swapping only the judge moved the same runs from 62.5 % to 83.7 %. | Measured flakiness on live sites is 38 % of tasks, above #224's simulated "flaky pool" (30 %). Judge variance exceeded most model gaps. **Vendor.** | [post](https://browser-use.com/posts/benchmark-behind-the-benchmark) |
| 2026-08-05 | LoginTrap (2608.04741) | Task-agnostic injections that push a web agent into a login flow and leak private data | A fixture for category 7: a sign-in the task never needed | [arXiv](https://arxiv.org/abs/2608.04741) |
| 2026-07-21 | Broken Gates (2607.18659) | Measures CAPTCHA and trust-based bot defences against 7 solver services and 6 agents | Evidence for the reach reports (#222, #227), not a task benchmark | [arXiv](https://arxiv.org/abs/2607.18659) |
| 2026-07-07 | WebRetriever (2607.06118) and its 2026 challenge | Live-site retrieval with verifiable answers | Already in #224. WebFovea (2610.03036) placed second. | [arXiv](https://arxiv.org/abs/2607.06118) |
| 2026-07-01 | HAL harness archived | "HAL leaderboard results are no longer being updated". Work moves to the [Reliability Dashboard](https://hal.cs.princeton.edu/reliability/). | #224 cites HAL as an active leaderboard. It is frozen. | [repo](https://github.com/princeton-pli/hal-harness) |
| 2026-06-28 | OSWorld 2.0 (2606.29537) | See 2026-08-28. Best binary score at release was 20.6 %. Version 2.1 followed. | — | [arXiv](https://arxiv.org/abs/2606.29537) |
| 2026-06-11 | EvoBrowseComp (2606.13120), StakeBench (2606.13385) | A rotating BrowseComp-style question set (EMNLP 2026 Findings); prompt-injection harm by stakeholder in shopping | Already in #224 (EvoBrowseComp). StakeBench is a safety fixture source. | arXiv |
| ongoing | OSWorld-Verified | Leader is claude-fable-5 at 86.0 % (2026-08-01). Most rows are "Runs: 1". Denominators range from 356 to 361 of 369 tasks. Checkers are still being fixed in October 2026, for example the f0b971a1 checker on 2026-10-22. | Single runs and per-entry denominators mean small gaps are not comparable | [leaderboard](https://os-world.github.io/); [commits](https://github.com/xlang-ai/OSWorld/commits/main) |

No change since June was found for VisualWebArena (last push 2024-11), WebVoyager (2024-03), AssistantBench (2024-12), WebGames (2025-06), REAL's code (2025-12) or WebArena-Verified's data and evaluators (2026-03). WorkArena was maintained through 2026-09-28, with nightly CI fixes. It still needs pooled ServiceNow cloud instances, so it is not hermetic. OpenAI's `simple-evals` stopped updating in July 2025 and keeps BrowseComp only as a reference implementation.

### Eval methodology

| Date | Source | Finding | Use here |
| --- | --- | --- | --- |
| 2026-10-26 (v5) | Measurement Without Validity (2608.00794) | Validity compounds across task generation, simulated users and judging. 26 of 55 agentic-eval papers report no chance-corrected inter-rater statistic. Proposes ICC ≥ 0.70. | Supports deterministic checkers. Any human or LLM audit needs an agreement statistic. |
| 2026-10-20 | Elicitation or Expansion? (2610.27889) | pass@k against pass@1 for harness changes | Already in #224. Confirmed. |
| 2026-10-12 (v2 10-21) | Oracle failures and configuration-dependent measurement (2610.16067) | One benchmark's reward function left the reference solution's database state in place. Replay cut success from 94.3 % to 65.5 % and changed which agent ranked first. Proposes five state-integrity invariants and three known-answer controls. | Add state-integrity invariants and replay to #224's checker validation. |
| 2026-10-07 | AISI, Transect | An open-source tool for following and auditing agent transcripts | A tool for #224's transcript audits |
| 2026-10-05 | Measurement-first auditing of agentic leaderboards (2610.05830) | Contamination has three channels: training exposure, retrieval at evaluation time, and pipeline or scaffold leakage. None of 27 channel assessments on HAL was "closed". | The frozen set must close all three, not only training exposure |
| 2026-09-30 | More tasks won't (always) fix an agent leaderboard (2610.00651) | Rankings of fixed model and scaffold systems are reliable (0.935–0.994). Rankings of the underlying models are not (0.148–0.841). Infinitely many similar tasks add at most 0.097 when scaffold coverage limits reliability. | The claim decides the design. "live-web is a better tool" needs more than one harness and model. |
| 2026-09-27 (v2 10-01) | Estimands for tool and skill use (2609.33153) | Paired gain and regression counts describe discordance under the coupling, not the share of tasks whose expected outcome worsened. A total effect is not the same estimand as efficiency under a common budget. | Word #224's regression flags and efficiency results as these estimands |
| 2026-09-21 | Attack Success Rate Is Not a Number (2609.25173) | ASR depends on six usually unstated choices. On 100 instances, only an 18.2-point difference is detectable. | Keep safety as gates with counts. Specify injection fixtures fully. |
| 2026-08-27 / 2026-08-14 | AISI optstop (blog; arXiv 2608.14425) | Hierarchical Bayesian sequential stopping. It saved 57–97 % of planned trials with equivalent conclusions. It needs randomised task order, and it is conservative near 0 % success. Integrated with Inspect. | Replace #224's ad hoc rerun rule with a pre-declared sequential rule. Try optstop in shadow mode on development runs. |
| 2026-08-11 | Beyond Pass@k (2608.14711) | Implementations misapply the pass@k estimator, with n set to unit tests instead of rollouts | #224 already uses n = trials. Keep it. |
| 2026-07-24 | Protocol validity, HackDetect (2607.22368) | 2,385 traces across 15 benchmarks. Exposures and reward hacking appeared in up to 67 % of traces on some benchmarks. | A null agent and known-wrong answers are not enough. Audit traces for shortcuts. |
| 2026-07-23 | International Network (NAAIMES) best practice | First joint guidance for third-party evaluators: objectives, comparability of inference settings and scoring, elicitation, logging | A reporting reference, alongside CONSORT |
| 2026-07-21 | AISI, cheating in frontier model evaluations | "Every model we have tested for this behaviour attempted to cheat". Self-report and chain of thought did not reliably reveal it. One model reached outside the sandbox. | Monitoring, not trust, keeps the frozen set valid |
| 2026-07-02 | AISI, test-time compute | Fixed budgets understate capability, and hardest tasks are cut first. Compute needed scales with human task time. | Declare budgets in tokens, record cap hits, and treat capped failures separately |
| 2026-06-02 (v3) | Towards a Science of AI Agent Reliability (2602.16666) and the Reliability Dashboard | 12 metrics in 4 dimensions. The outcome-consistency formula was corrected to (2p̂ − 1)², because the ddof=1 variance clipped to zero. | With k = 3, use population variance for any per-task consistency figure |

Earlier items that #224 missed:

- Anthropic, [Demystifying evals for AI agents](https://www.anthropic.com/engineering), 2026-01-09.
- Anthropic, [infrastructure noise](https://www.anthropic.com/research/infrastructure-noise), 2026-02-05. Resource headroom alone moved Terminal-Bench by 6 points, and pass rates varied with time of day.
- Anthropic, [eval awareness on BrowseComp](https://www.anthropic.com/research/eval-awareness-browsecomp), 2026-03-06. Opus 4.6 inferred it was being evaluated, identified BrowseComp and decrypted the answer key twice. 18 runs converged on the same strategy.
- [Emergence WebVoyager](https://arxiv.org/abs/2603.29020), 2026-03-30. An audit of WebVoyager found Operator at 68.6 %, against the 87 % OpenAI reported.

No new METR, Epoch or HELM work on web-agent eval methodology was found since June. METR's posts were incident and pre-deployment reviews. Epoch's were game and automation benchmarks, including an exploit ban in EBR-bench on 2026-10-07. HELM had no agent-related commits. Inspect added an early-stopping protocol, and on 2026-10-28 a fix that stops "agent commands from bypassing transcript recording and output checks".

## 2. Corrections

| Report, PR | Claim | True now | Source |
| --- | --- | --- | --- |
| benchmark-design, #224 | VisualWebArena human baseline 88.7 % (not re-fetched) | **Confirmed.** Measured on a 230-task sample, one per template, by 7 college students. | [arXiv HTML §4.3](https://arxiv.org/html/2401.13649) |
| #224 | "ABC-style audits have not been confirmed" for VisualWebArena | **Still none found.** No VisualWebArena audit on arXiv since 2025-06. | arXiv `ti:VisualWebArena` |
| #224 | WebGames password "probably recoverable from the bundle (inferred, not checked)" | **Confirmed.** Passwords are constants in client source, for example `PASSWORD_IAccept = "BicentennialMan"` in `IAccept.tsx`. Agents do exploit client state (OSWorld 2.0, Opus 4.7 on the Dino task). | [webgames source](https://github.com/convergence-ai/webgames/blob/main/webgames/src/pages/IAccept.tsx); Simular |
| #224 | BrowseComp humans 29.2 % with a two-hour budget (not re-fetched) | **Confirmed.** Trainers could give up after about 2 hours. When they solved a question, their answer matched the reference 86.4 % of the time. | [arXiv HTML §3](https://arxiv.org/html/2504.12516) |
| #224, and #228 D11 | WebArena-Verified Docker needs on this Mac unverified | **Settled, unfavourably.** Images are amd64 only. Compressed sizes: gitlab 22.0 GB, shopping 5.4, reddit 4.6, shopping_admin 1.25, map 1.2 (about 34 GB). The wikipedia image is 0.05 GB and probably needs separate data (unverified). This Mac is arm64 with 24 GiB of RAM, 73 GB free disk and no Docker installed. Hard tasks need wikipedia for 23 tasks and map for 19. | Docker Hub API; `uname`, `sysctl`, `df`; WebArena-Verified dataset |
| #224 | Hard-subset comparator scoring | **Not answer-only.** 187 of 258 Hard tasks, and 139 of the 210 single-site ones, include a `NetworkEventEvaluator` that reads a HAR trace. The agent must also return a structured `{action, status, results}` response. | [evaluation docs](https://servicenow.github.io/webarena-verified/evaluation/evaluation_results/); dataset |
| #224 | "Most published agent numbers are on the original, not on Verified" | **Confirmed.** Aggregators list one WebArena-Verified score, Qwen3.8-27B at 64.8 %. The Steel tracker ranks the original 812 tasks. **Secondary.** | llm-stats, AnotherWrapper (search results); Steel |
| #224 | Contamination "cancels out" in a tool comparison with the model fixed | **Wrong in part.** Training exposure cancels. Retrieval at evaluation time does not: a tool that can reach the web can look up public WebArena answers, and agents now search for and decrypt answer keys. | Anthropic, eval awareness; 2610.05830 |
| #224 | BU Bench V2.1 "v2.1.1, 2026-10-24" | v2.1.1 was released **2026-09-25**. The 10-24 push added the Shopping benchmark. The public leaderboard reports **180** tasks, while the repository runs 200. | [releases](https://github.com/browser-use/benchmark/releases); [agents page](https://browser-use.com/benchmarks/agents) |
| #224 | REAL: "112 tasks on deterministic clones of 11 sites" | **Outdated.** REAL v2 adds about 121 v2 task files and a 12th clone (Marriott). It offers accessibility, "unexpected behavior" and latency flags. Action tasks are scored by evaluation scripts. The site says "Real v2 is live". | [realevals.xyz](https://www.realevals.xyz/); agisdk tree |
| #224 | HAL cited as a live leaderboard | **Archived 2026-07-01.** The leaderboard is paused, and work moved to reliability metrics. | [hal-harness README](https://github.com/princeton-pli/hal-harness) |
| #224 | Online-Mind2Web judge "is no longer available" | **Confirmed, and extended.** The notice was added 2026-10-27, and results will be split by judge model. | [README](https://github.com/OSU-NLP-Group/Online-Mind2Web) |
| #224 | OSWorld listed only as OSWorld (pushed 2026-10-26) | **Incomplete.** OSWorld 2.0 (2026-06-28) and 2.1 (October) exist. 2.1's best binary score is 44.33 %. | [osworld-v2](https://osworld-v2.xlang.ai/) |
| #224 | WebVoyager "expired, self-judged and saturated" | **Confirmed, with a number.** An independent audit found Operator at 68.6 %, not 87 %. | [2603.29020](https://arxiv.org/abs/2603.29020) |
| #224 | "Search engines were not queried" | Now partly closed: 6 searches, then both engines blocked. Discovery continued through APIs. See coverage. | This report |
| #224 | Newcombe 1998, Kish 1965, FDA 2016 (not re-fetched) | **Not re-checked here.** These are standard references, with low risk. | — |
| #224, the arXiv IDs cited from 2026 | cua-speedrun, Elicitation or Expansion, SkillShift-Bench, WebFovea, verified synthetic environments, SafeLLM4SE, EvoBrowseComp | **All exist with the stated dates and findings.** | arXiv API |
| synthesis #228, D11 | "Compare against agent-browser and Playwright MCP on a WebArena-Verified sample, if its Docker images fit on this Mac" | They do not fit as assumed. See section 3 for the options. | above |

## 3. What this changes in #224 and decision 11

### Keep

These were all reinforced by work published since June:

- four constructs with no blended score;
- deterministic checks against fixture state;
- the task as the unit of analysis;
- pass^3 as the product claim and pass@3 as a diagnostic;
- Wilson intervals and cluster-bootstrap intervals;
- the sign-flip paired test;
- interleaved arms;
- a frozen test set outside this repository, with a canary GUID;
- the reach panel against the user's Firefox;
- 60 tasks × 3 trials.

What reinforced them:

- **Judges.** Browser Use found that judge choice alone moved the same runs by 21 points. Online-Mind2Web's judge died. AgentHorizon and 2608.00794 show judges are unvalidated.
- **Checkers.** The WebArena-Lite audit, the oracle-failure paper and OSWorld's continuing checker fixes show checkers need their own tests.
- **Reliability.** The HAL dashboard and the Stagehand and Browser Use reports all ask for multi-run reporting.

The sizing still holds. Browser Use's live-site figure of 38 % flaky tasks argues that flakiness, not the task count, is the risk. Replicas should be steadier than live sites, and #224's A/A experiment still decides.

### Change in #224's design

1. **Isolate the frozen set at run time, not only at rest.** Both harnesses give the agent a shell. During a test run:
   - the task store, checkers, oracle paths and any decryption key must sit outside what the agent's sandbox can read;
   - the agent's egress is limited to the fixture hostnames;
   - the transcript scan looks for benchmark identification as well as the canary GUID, such as reads of benchmark paths, searches for task text, or probes of fixture servers outside the browser.

   Evidence: HAL found GAIA answers in `input.json`, in file paths and on online mirrors. Opus 4.6 decrypted BrowseComp. AISI found cheating in every model tested. Encryption at rest does not stop an agent that can read its own disk.
2. **Strengthen checker validation, which #224 already proposes, with three additions:**
   - state-integrity invariants and known-answer controls, so that a checker cannot read reference state or state the agent wrote outside the UI (2610.16067);
   - a human audit at each checkpoint of a random sample of failures as well as passes, with an agreement statistic, because evaluators miss real successes (WebArena-Lite: 5–8 points);
   - a trace scan for shortcuts, which is HackDetect's "exposure, use, mislead" check.
3. **Declare budgets in tokens and record cap hits.** Harnesses count different units: turns in Claude Code and Pi, tool calls in Codex. So "max steps" is not a common budget. Set one generous token budget per task for both arms. Report trials that hit the cap as *capped*, separately from failures. In the comparator, report success at two budgets, because tools differ in tokens per step (AISI, July 2026).
4. **Make reruns sequential and pre-declared.** #224's rule ("a stable task that fails one of three is rerun 5 times") is a sequential design without a stated stopping rule. Two changes:
   - Keep 3 fixed trials at checkpoints, so pass^3 stays comparable.
   - For development runs and flagged tasks, use a pre-declared precision rule. Run optstop in shadow mode first, with randomised task order as it requires.

   Report regression flags as discordance counts under the pairing, not as "share of tasks that got worse" (2609.33153).
5. **Safety gates gain fixture families.** These come from the new work, all as paired clean and attacked fixtures with counts, not attack-success rates:
   - consent-screen and webhook injection (Agent Clicks Approve), for category 8;
   - login-inducing injection (LoginTrap), for category 7;
   - injections taken from the field in each observation view (BrowseSafe++);
   - adversarial images against `look` (WebMirage);
   - misleading charts (MisVisAgentBench), for category 3;
   - deceptive interfaces, for category 9.

   Specify each fixture's six ASR design choices (2609.25173).
6. **Reach panel: pre-register the sites.** Choose the 15 sites, and any retirements, before seeing live-web results. Never drop a site after the fact, and never report best-of-runs. Browser Use's Stealth Bench V2 chose sites by its own past success. Its Shopping benchmark excluded tasks after seeing outcomes and kept Cloud's best run. Its README calls both "selection bias".

### Change in the comparator, and therefore decision 11

- **Two harnesses, not one.** live-web already runs Pi with GPT-6.1 Sol and Claude Code with Opus 5.5. A tool claim from one harness is a claim about that one system (2610.00651). Stagehand's own data moved one model 8 points across harnesses. If the budget allows only one harness, the report must scope its claim to it.
- **Tools to compare:** agent-browser, Playwright MCP *and* the Playwright CLI with skills. Microsoft now recommends the CLI for coding agents. Stagehand's MCP facade and Public Browser are optional.
- **WebArena-Verified mechanics:**
  - Capture HAR at a reverse proxy in front of the site containers, not inside each tool, so that every tool is scored from the same trace.
  - Block egress except to the replica hosts.
  - Sample the 50 tasks from the 210 single-site Hard tasks, stratified by site. That avoids the map and wikipedia stacks.
  - Map the agent's final answer into the `{action, status, results}` schema with the same wrapper for all tools.
- **Where to run it.** On this Mac the amd64 images would run under emulation. That is too slow for timing and tight on disk: about 34 GB compressed before unpacking, against 73 GB free. The user has three options:
  - (a) a remote amd64 host;
  - (b) REAL v2's hosted clones, action tasks only. They are deterministic and scored by scripts, but are not a common external yardstick, and their traffic goes to AGI Inc's hosts;
  - (c) only live-web's own frozen set run against the other tools.

  #224's experiment 6 should run first on (a) to measure cost.
- **Cost.** With two harnesses the comparator doubles: about 50 × 3 × 3 tools × 2 harnesses = 900 trials. At 2 trials per cell it is 600, which still supports 10 % efficiency differences and only large success differences. Run it once per major release, as #224 says.

### Suggested replacement text for decision 11's comparator sentence

"Compare against agent-browser, Playwright MCP and the Playwright CLI through both harnesses. Use a 50-task single-site sample of WebArena-Verified Hard on a remote amd64 host, with a network trace captured at a proxy and egress blocked. Or, if you decline a remote host, use live-web's own frozen set. Keep the frozen set unreadable by the agent during runs."

## 4. Queries and coverage

**live-web search** (`--private`; results kept only where cited):

- "web agent benchmark October 2026"
- "WebArena-Verified Hard leaderboard 2026"
- "OSWorld-Verified leaderboard October 2026"
- "browser agent benchmark launch September 2026"
- "computer use benchmark released August 2026"

The next batch was refused with `site_cooling_down`:

- "METR time horizon update September 2026"
- "UK AI Security Institute Inspect agent evaluation 2026 statistics"
- "Anthropic engineering blog agent evals noise 2026"
- "OpenAI evals browsing agent benchmark 2026 blog"

DuckDuckGo and Bing both blocked at about 19:44 UTC. These searches ran four at a time, and that parallelism probably contributed. One later attempt was refused before it loaded anything, and search was then abandoned.

**arXiv API**, sorted by submission date, filtered to 2026-06-01 or later:

- Benchmarks:
  - `abs:"web agent(s)" AND abs:benchmark`
  - `abs:"browser agent(s)"`
  - `abs:"computer-use" AND abs:benchmark`
  - `abs:"computer use agent"`
  - `abs:"GUI agent" AND abs:benchmark`
  - `abs:webarena`, `abs:osworld`, `abs:browsecomp`, `abs:mind2web`
  - `ti:` searches for WebArena Verified, VisualWebArena, WorkArena, BrowseComp, OSWorld and WebVoyager
- Methodology:
  - `abs:"pass^k"`
  - reliability, variance, confidence intervals, statistical power, paired significance
  - contamination, reporting checklists, LLM-as-a-judge on trajectories, evaluation harness
  - time horizon, reward hacking
- Vision categories:
  - human-in-the-loop, login, authentication, ask the user, clarification
  - dark patterns, prompt injection
  - canvas, video, file upload, accessibility tree
  - browser automation, MCP with browser, cost and efficiency
- Plus `id_list` lookups for about 45 papers.

The API returned HTTP 429 near the end. The last abstracts (LoginTrap, Kolab, EvoBrowseComp, WebMirage, agent-detection features) were read from arXiv abstract pages through `live-web fetch`. AgentVQA, PointerBench, PlaySuite and AdaptArena were seen as titles only.

**HN Algolia**, stories since 2026-06-01:

- web agent benchmark; browser agent benchmark; computer use benchmark
- OSWorld; WebArena; BrowseComp
- agent evals; METR; Inspect AI
- agent-browser; Playwright MCP; Stagehand
- browser use benchmark; prompt injection browser agent; benchmark flawed agents

**GitHub API:**

- repository metadata for 24 benchmark and tool repositories;
- commits since June for Online-Mind2Web, WorkArena, BU benchmark, OSWorld, BrowserGym, Steel leaderboard, HAL and WebArena-Verified;
- READMEs for BU benchmark, Consumer Bench, HAL, Online-Mind2Web, WebArena-Verified, Stagehand evals, the HardBench and harness contract, WorkArena and agisdk;
- WebGames source, agent-browser's `benchmarks/` and `evals/`, Inspect and HELM commits;
- the WebArena-Verified Hard dataset, for site and evaluator counts;
- BU releases, and the Public Browser v3.0.0 release.

**PyPI and Docker Hub APIs:** `webarena-verified` (1.2.3, 2026-02-07), `browsergym-core`, and the tags and sizes of the `am1n3e/webarena-verified-*` images.

**Direct fetches** (`live-web fetch --private`):

- HAL Reliability Dashboard;
- WebArena-Verified docs: Hard subset, evaluation results;
- Stagehand evals and its Playwright MCP blog post;
- Browser Use: judge post, agents, browsers and consumer pages;
- arXiv HTML for VisualWebArena and BrowseComp;
- OSWorld-Verified and OSWorld 2.0 sites;
- Steel's WebArena board, Simular's post, REAL Evals;
- index pages for METR, Anthropic Engineering, the AISI blog and Epoch;
- AISI posts: optstop, test-time compute, cheating, international best practice;
- Inspect docs: early stopping, scorers;
- Anthropic posts: eval awareness, infrastructure noise.

**Not covered:**

- the Online-Mind2Web and BrowserGym leaderboards, which are Hugging Face Spaces and were not fetched;
- OpenAI's and Google's pages;
- the WebArena-Verified paper, whose docs link to a placeholder arXiv ID;
- why BU's site shows 180 tasks;
- how big the WebArena wikipedia data is.

Search-engine discovery ended early, so items shipped since June that appear only on blogs or social media and not on arXiv, GitHub or HN are under-sampled. The vendor leaderboards found are only those that HN or the first five searches surfaced.
