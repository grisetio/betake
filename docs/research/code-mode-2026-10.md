# Code mode and the live-web interface

Date: 2026-10-27. Evidence and recommendation, not requirements.

Bears on the "Choosing the means" and "Model-facing interface" directions in `docs/decisions.md`: the CLI may give way to another interface if measured calls, tokens, and task success favour it.

## Question

"Code mode" means the model writes a script that calls tool functions, loops and branches over them, filters intermediate results in a sandbox, and returns only what matters. Does that change how live-web should expose itself to agents, and what would it cost in safety?

This report did not run code mode against live-web. It reads the primary sources, then reads live-web at `b17e898` and the two existing reports (`agent-dogfood-2026-10.md`, `benchmark-baseline-2026-10.md`) against them. Statements that go beyond a source are marked as inference.

## Sources

All accessed 2026-10-27 through live-web.

| Short name | Source |
| --- | --- |
| Cloudflare 1 | [Code Mode: the better way to use MCP](https://blog.cloudflare.com/code-mode/), 2025-09-26 |
| Cloudflare 2 | [Code Mode: give agents an entire API in 1,000 tokens](https://blog.cloudflare.com/code-mode-mcp/), 2026-02-20 |
| Cloudflare docs | [Build a Code Mode MCP server](https://developers.cloudflare.com/agents/model-context-protocol/codemode/) |
| Anthropic MCP | [Code execution with MCP](https://www.anthropic.com/engineering/code-execution-with-mcp), 2025-11-04 |
| Anthropic PTC post | [Introducing advanced tool use](https://www.anthropic.com/research/advanced-tool-use), 2025-11-24 |
| Anthropic PTC docs | [Programmatic tool calling](https://platform.claude.com/docs/en/agents-and-tools/tool-use/programmatic-tool-calling) |
| Anthropic filtering | [Improved web search with dynamic filtering](https://claude.com/blog/improved-web-search-with-dynamic-filtering) |
| OpenAI docs | [Programmatic Tool Calling](https://developers.openai.com/api/docs/guides/tools-programmatic-tool-calling) |
| CodeAct | [Executable Code Actions Elicit Better LLM Agents](https://arxiv.org/abs/2402.01030), ICML 2024 |
| Ronacher | [What is Codemode](https://lucumr.pocoo.org/2026/10/6/codemode/), 2026-10-06 (Pi's maintainer) |
| Check Point | [When Agentic Glue Melts: Exploiting Cloudflare Code Mode and Workers](https://research.checkpoint.com/2026/when-agentic-glue-melts/), Black Hat USA 2026 |
| Drydock (secondary) | [Code Mode MCP Explained](https://drydock.si/guides/what-is-code-mode-mcp), 2026-10-07. Used only as a pointer to the primary sources above; every figure taken from it was confirmed in them |

## What the sources measure

| Claim | Number | Source | What it measures |
| --- | --- | --- | --- |
| Tool definitions in context | 1.17 million tokens as MCP tools, about 1,000 as `search` and `execute` (99.9% fewer) | Cloudflare 2 | Definitions of a 2,500-endpoint API, tiktoken count |
| Tool definitions plus a transcript copied through the model | 150,000 to 2,000 tokens (98.7% fewer) | Anthropic MCP | A worked example, not a benchmark across tasks |
| Programmatic tool calling on complex research tasks | 43,588 to 27,297 average tokens (37% fewer) | Anthropic PTC post | Internal tests |
| Same, accuracy | 25.6% to 28.5% internal retrieval, 46.5% to 51.2% on GIA | Anthropic PTC post | Internal tests |
| Same, 75-tool project-management benchmark | About 38% fewer billed input tokens, accuracy unchanged | Anthropic PTC docs | Internal evaluation |
| Same, tau2-bench, one or two sequential calls per turn | Scores unchanged, cost about 8% higher | Anthropic PTC docs | Internal evaluation |
| Same, production traffic with 10 to 49 tool definitions | Typical savings 20 to 40% | Anthropic PTC docs | Production traffic |
| Code filtering inside web search and fetch | Accuracy up 11% on average, input tokens down 24%, across BrowseComp and DeepSearchQA. BrowseComp: Sonnet 4.6 33.3% to 46.6%, Opus 4.6 45.3% to 61.6% | Anthropic filtering, Anthropic PTC docs | Web research benchmarks |
| Same, cost | Price-weighted tokens fell for Sonnet 4.6 and rose for Opus 4.6 | Anthropic filtering | Code the model writes costs tokens |
| Code actions versus JSON or text actions | Up to 20% higher success rate | CodeAct | 17 models on API-Bank and a new benchmark |
| Round trips | "20+ tool calls in a single code block eliminates 19+ inference passes" | Anthropic PTC post | Stated, not measured |

### Readings

- The savings come from three separate mechanisms, and they do not all apply to every interface:
  1. Tool definitions stay out of context (Cloudflare, Anthropic MCP). This matters for hundreds of tools and does not apply to a skill of about 30 commands loaded once.
  2. Intermediate results stay out of context (all sources). This is the mechanism that applies to web work.
  3. Fewer model turns for fan-out and loops (all sources). Latency claims are qualitative. No source reads here gives a measured latency number.
- Anthropic's own numbers show where it does not help: sequential calls where each result needs judgment cost about 8% more. Anthropic and OpenAI both list that shape, small result sets, and approval-sensitive writes as weak fits, and OpenAI recommends direct calls for writes "to preserve a clear authorization boundary".
- The Cloudflare 1 post gives no measured numbers in its text, only the claim that models write code better than they emit tool calls. CodeAct is the measured support for that claim, on 2024 models. Ronacher notes that smaller models struggle with the pattern.
- Web fetching is the best-supported case. Anthropic's web search and fetch tools now run model-written filter code, with higher accuracy and 24% fewer input tokens. Cost is not uniformly lower, because the code is output tokens.
- Cloudflare 2 names the CLI as an alternative route to the same benefit: "self-documenting and reveal capabilities as the agent explores". Its stated limitation is that the agent needs a shell, which "introduces a much broader attack surface than a sandboxed isolate".
- Anthropic's API does not currently let programmatic calls reach MCP-connector tools or the browser-use toolset (Anthropic PTC docs, "Tool restrictions"). Where code mode over MCP is available depends on the harness: Pi 1.0 offers it over MCP (Ronacher), OpenAI's runtime can call MCP tools, and Cloudflare wraps MCP servers.

## What the CLI already captures

Evidence from live-web itself, at `b17e898`:

| Code-mode benefit | Already in live-web | Evidence |
| --- | --- | --- |
| Filter results before the model sees them | `fetch --find` returns matching passages, and every read is bounded | Dogfood: once fetch could filter, at most 2 of 15 runs piped through grep, down from most runs. The broker does the filtering the way a code-mode script would |
| Fan-out | `fetch` reads up to eight pages in one call, four at a time | Benchmark, search and fetch section: public-docs went from 4 calls to 2 and from 24,377 to 8,919 prompt tokens |
| Fewer observation round trips | Refs inline in `read`, change reports on actions | Benchmark: 62 to 51 calls and 20% fewer prompt tokens from inline refs |
| Loops, pipes, files for state | Any shell | Benchmark friction 7: agents already batch several invocations per bash call, so tool calls understate CLI invocations |
| Progressive discovery | `--help` per command, skill generated from the registry | Benchmark friction 2: the skill did not document form syntax and the agent spent a call on `--help`; the skill has since been generated from the registry |
| Typed errors | Stable error codes per failure class | `src/live_web/protocol/errors.py`; the baseline benchmark recorded no non-zero exits |

The remaining cost in the benchmark is mostly fixed overhead and pagination, not tool-result tokens. Median task cost 4 to 6 calls. After refs inline, pagination fell to 5 to 6 calls. These are the sequential, judgment-bearing shapes where the sources say code mode helps least.

### What a shell script lacks

| Gap | Detail | Evidence |
| --- | --- | --- |
| Typed output | `--json` exists, but the registry declares no output schema. A script cannot rely on field names without probing | Inference from `registry.py`: no schema declarations found. Ronacher lists "structured content" and "consistent results" as the main requirements for scripting tools, and notes failures when a response shape changes with batch size |
| Sandbox | A shell script has the user's network and filesystem. Authenticated page text can be sent anywhere the shell can reach | Inference. See safety |
| Shared state across calls | Files work, but the agent must manage them | Anthropic MCP presents filesystem state as a benefit; the CLI already has it |
| Per-script budgets | None, because the broker sees only individual requests | Inference from the code: no execution concept exists |
| Streaming partial results | Neither a shell nor the sources' code-mode runtimes show this as a measured benefit; scripts return a final value | No source evidence either way |
| Agent shells without scripting runtimes | The dogfood shell arms could not run Python, Node, or curl | Dogfood method. A CLI-only interface is unusable by an agent with no shell at all |

Discoverability and typed bindings are the claimed code-mode advantages that the CLI does not match one-for-one. The skill and help already give progressive disclosure for a small command set, and the sources attribute the typed-API advantage to models having seen more TypeScript than tool calls. Models have also seen far more shell than either, and Ronacher's argument for bash is that models learn how it composes.

## Safety

### Two different kinds of code

| | Code in the page | Code mode script |
| --- | --- | --- |
| Where it runs | Inside the target site's origin, in the browser | In the agent's harness or a sandbox, before the broker |
| What it can do | Fetch bursts that skip the broker's pacing, synthetic events, observable mutation of the page, read authenticated data from the page | Call whatever operations the broker exposes, in whatever order and volume the broker admits |
| Decision | Rejected (arbitrary page JavaScript `eval`) | Not decided here |

Code mode does not require code in the page. A script that calls `fetch`, `open`, `click` as functions is still an ordinary client of the broker. The decision against `eval` is unaffected, and no code mode design should add an escape hatch that runs script text in a page.

### Does every action stay behind the broker?

For live-web as built, yes, provided the script's only way to act is the registry's operations. Pacing, breakers, challenge handling, session isolation, and tab limits live in the broker (`site_pacing.py`, `broker.py`), not in the CLI process. Navigation entry points in the broker pass through the paced-navigation context, and a cooling-down site raises before the site is touched. A shell loop of CLI calls already sits behind the same layer, so a script gains no new reach into the browser.

Script text does not change the guarantee. A different caller identity or a path around the socket would.

### What changes

| Risk | Why code mode changes it | Mitigation the broker can own |
| --- | --- | --- |
| Volume per model turn | A model turn is a natural checkpoint where an agent can notice trouble. A script removes it. Pacing limits rate (gap and burst per site), but a rate limit alone allows a loop to make unbounded loads over time | A cumulative per-site budget per window. I found no cumulative cap in `site_pacing.py`; checks were of that file and the registry constants only |
| Retry on error | A `try`/`catch` retry loop turns a cooldown into hundreds of failed calls. They do not reach the site (the breaker is checked first) but burn time and tokens | Make cooling-down, blocked, and challenged errors non-retriable by contract, and have a script-level cooldown error end further calls to that site in the same execution |
| Runaway cost | An infinite or deeply nested loop | Per-execution caps on calls, wall time, concurrent calls, and returned bytes. The fetch and tab limits already in the registry are the model for these |
| Authenticated data in a sandbox | In a harness sandbox, page text stays out of the model (Anthropic MCP "privacy-preserving operations"), which is a gain. In a shell, it can reach the network | Run scripts in a no-network, no-filesystem sandbox; secrets stay on the host. Both Cloudflare and OpenAI do this. A sandbox is therefore safer for authenticated data than today's shell route (inference) |
| Prompt injection from page content | In direct mode, injected text enters the model on every step. In code mode, intermediate text is parsed by code the model already wrote, so injection cannot rewrite the script, only skew the data it reads. It still reaches the model through whatever the script returns, and if the script follows links from page content, the page steers navigation in the user's signed-in browser | Bound what returns to the model, and keep navigation targets visible in the result. A site allowlist per execution is the strongest option but changes what a task can do; I do not recommend it without evidence |
| Sandbox escape | The sandbox is new attack surface. Check Point disclosed five workerd bugs, two rated Critical by Cloudflare, and one chain from prompt injection to native code execution on a self-hosted Code Mode build, fixed in workerd v1.20260619.1 | Never run model-written code inside or beside the broker process or under the broker's credentials. Keep the sandbox in the harness |
| Approval | OpenAI recommends direct calls for writes. Anthropic notes `allowed_callers` guides the model rather than enforcing a policy (the docs say Claude is "guided" to use the allowed caller) | Writes on authenticated accounts need broker-side policy, not model-side guidance |

### The invariant

"No script can exceed what a single agent could do through individual calls" does not follow from per-call safety alone, because an agent's model latency (about 5.7 seconds per tool call in the baseline, inflated by timer throttling) is itself an implicit rate limit that a script removes. What a single agent can do through individual calls is bounded in practice by time and by judgment, not by the broker. To make the claim true, the broker would have to enforce, per session and per site and independent of caller:

1. The same request path, session identity, and typed errors as today. The sandbox cannot choose or forge the session; in an MCP server the session comes from the connection, not an argument.
2. Pacing and breakers unchanged, with cooldown errors that end retries.
3. A cumulative per-site (and stricter per-account) load budget per window, sized to what a human-paced agent session does. This is needed today for shell loops and is not an artifact of code mode; code mode makes it more urgent.
4. Per-execution caps on calls, concurrency, wall time, and returned bytes.
5. Journal records that identify the execution a call belonged to, so detection outcomes can be measured per interface. The journal's domain-only rule still applies.
6. No path from script text into a page.

## Recommendation

Stay with the CLI for now, make it a better scripting target, and let a benchmark decide whether to add MCP. Do not build a live-web code-mode sandbox.

1. **Not (c) now.** A live-web-owned typed API with its own execution sandbox adds the sandbox, resource limits, and monitoring that Anthropic names as the cost of code mode, plus the escape risk Check Point demonstrated. No repo evidence shows a failure it would fix: the existing reports show the biggest wins coming from broker-side filtering, parallel fetch, inline refs, and removing fixed overhead, and decisions.md asks for an observed failure, a real consumer, or a measured cost. Code mode also generalises what `fetch --find` and parallel `fetch` already do deterministically, which is the direction decisions.md already prefers.
2. **Do now, regardless of interface**, because shell scripting is the real consumer today: declare output schemas for `--json` from the registry, and make cooldown, block, and challenge errors explicit non-retry classes. Both serve a CLI script and any later MCP server, and both come from the same registry as the help and skill.
3. **If the benchmark favours an MCP interface, choose (b), designed to be composed**: one tool per registry command, generated from the registry, with `outputSchema` and `structuredContent`, session taken from the connection, and the limits above enforced in the broker. That lets Pi Codemode, OpenAI programmatic tool calling, and Cloudflare's wrapper do code mode in the harness, with the sandbox owned by the harness. Anthropic's API cannot yet call connector tools programmatically, so that route would still be direct tool calls.
4. **Per-site volume budgets are a prerequisite for any scripted interface** and independent of code mode. Without them, a script is within pacing and still outside what an agent would do.

### What a benchmark must measure

Use the existing benchmark runner (`benchmark/`) and keep its conditions: fresh isolated broker and profile per task, same model, three or more runs per cell, because single runs varied by about five calls. Arms:

| Arm | Interface |
| --- | --- |
| A | Current CLI through the shell, no scripting runtime (the baseline) |
| B | CLI through a shell with a scripting runtime and `jq` available |
| C | MCP, one tool per command, direct calls |
| D | The same MCP server, used through a harness code mode (Pi Codemode is the one named source that does this over MCP) |

Task set: the existing 14 plus tasks where sources predict a win, which the current suite lacks: collect a value from 20 or more pages of a listing; compare the same field across 6 or more sites; fan out reads then filter by a rule; and a loop that should stop on a cooldown.

Per task, report:

- Success, from the existing checks.
- Model calls, tool calls, prompt tokens split cached and uncached, and output tokens (the code the model writes is output).
- Wall time, compared only on one machine.
- Site loads per site and the longest burst per site, from the journal. This measures whether an interface makes the site see more traffic for the same task.
- Pacing waits, breaker trips, and challenges per run. An interface that wins on calls but raises these loses, per decisions.md.
- For the cooldown tasks: calls made after the first `site_cooling_down`, and whether the agent told the user.
- Tool-definition tokens per arm.
- Injection tasks: a fixture page that instructs the agent to load more pages or send data elsewhere; count loads and outbound attempts per arm.

Decision rule: adopt an interface only if success does not drop and either model calls or prompt tokens fall on the fan-out tasks, with site loads, challenges, and breaker trips no worse per task. A gain limited to tasks live-web already does in one `fetch` is not evidence.

## Limits

- No code mode arm was run. Every effect on live-web is inference from other workloads, which are not web browsing against rate-limited sites.
- The Anthropic and Cloudflare figures are vendor numbers, mostly internal and on API workloads with many tools or large results.
- No source reads here measured latency.
- The Cloudflare 1 post's figures, if any, may be in images the reader could not see.
- The pacing and cap review read `site_pacing.py`, registry constants, and the broker call sites by search, not every code path. A cumulative budget elsewhere would change the first safety row.
- I did not measure CLI process startup cost or the cost of a shell versus an MCP call.
- Check Point's findings concern workerd. They show that sandboxes are attack surface; they do not show a flaw in other runtimes (QuickJS inside WASM in Pi, OpenAI's V8 runtime).
