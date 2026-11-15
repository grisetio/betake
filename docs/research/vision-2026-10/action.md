# Action beyond clicks

Date: 2026-10-29. Evidence and recommendations, not requirements.

One of nine research reports on where live-web should go. This one asks how an agent can act with fewer calls and more reliability than one click at a time, while keeping the opinions in `docs/decisions.md`: the agent runs no JS in the page, and the page observes only what a person would produce. Secrets never reach the model, nothing leaves the machine without the user's say, and risky behaviour is measured before it is allowed.

## Method

- I read `docs/decisions.md`, the benchmark, code-mode, automation-ceiling, handoff and Fastfolio reports, `src/live_web/registry.py`, and `tests/test_camoufox_real_input.py` at `d54bf0a`.
- External sources were read on 2026-10-29 with `curl` and with the GitHub, arXiv, IETF Datatracker, Chrome Status and HN Algolia APIs. I did not use live-web, the user's broker or the user's profile. I visited no protected site.
- DuckDuckGo's HTML endpoint served a puzzle on the first query, so I did not use it again. OpenAI's WebMCP challenge page returned no content and I did not retry it. Claims I could not check against a primary source are marked **unverified**, and my own reasoning is marked **inference**.

## Where live-web stands

The repository's own evidence frames the question.

| Observation | Source |
| --- | --- |
| On the loopback suite, form tasks fell to 4 calls and pagination to 5–6 once refs appeared inline in `read` | `benchmark-baseline-2026-10.md` |
| Agents already chain several CLI invocations in one shell call, so tool calls understate CLI invocations | Benchmark friction 7; `code-mode-2026-10.md` |
| What remains is fixed overhead and pagination. Code mode helps least on these sequential steps that need judgment | `code-mode-2026-10.md` |
| Refining a real editor took 194 calls in 16 minutes. Editing 24 text fields took 75 of them | `fastfolio-portfolio-pass2-2026-10.md` |
| One `data` call returned the whole editor state: 18 widgets with their settings. Saves came back as only `{id}`, so verifying a save needed a `read` or a reload | Same |
| `fill` delivers `beforeinput` and `input` with no press and no key events. `type` delivers full keystrokes | `tests/test_camoufox_real_input.py` |
| Passwords passed through argv and the agent's context during the sign-in study | `automation-ceiling-2026-10.md` |

The remaining cost has two parts. **Mechanical sequences** are many small, predictable actions on one page: forms, editors and pagination. **Verification** is the look or read after an action, needed to learn whether it worked. Ideas that attack only the tool-call count gain little, because the agent's shell already batches calls.

## State of the art, October 2026

### Interfaces that sites offer to agents

| Item | Status | Date and source |
| --- | --- | --- |
| **WebMCP**: pages register JS tools with a name, description, input schema, and `readOnly`, `untrustedContent` and `consequential` hints | W3C Community Group draft, not on the standards track. The API moved to `document.modelContext`. A page receives a `toolactivated` event when an agent calls one of its tools | [Spec](https://webmachinelearning.github.io/webmcp/), draft of 2026-10-27 |
| WebMCP in Chrome | Early preview behind flags. Chrome Status reads "Proposed", with no origin trial and no shipping milestone | [Chrome blog](https://developer.chrome.com/blog/webmcp-epp), 2026-02-10; [Chrome Status 5117755740913664](https://chromestatus.com/feature/5117755740913664), updated 2026-09-28 |
| WebMCP in other engines | Mozilla: **neutral**. Mozilla supports the imperative API, and its earlier interest in the declarative form-attribute variant has cooled. WebKit: **oppose**, citing privacy, security, consent, duplication and use cases | [mozilla/standards-positions#1412](https://github.com/mozilla/standards-positions/issues/1412), closed 2026-08-26; [WebKit/standards-positions#670](https://github.com/WebKit/standards-positions/issues/670), closed 2026-06-17 |
| WebMCP from automation | CDP has an experimental `WebMCP` domain: `invokeTool`, plus `toolsAdded` and `toolInvoked` events. A driver can call a page's tools without injecting script. Stagehand v4 wraps it and enables `WebMCP,WebMCPTesting,DevToolsWebMCPSupport` on every Chromium it launches. Juggler, Firefox's automation protocol, has no equivalent | [devtools-protocol](https://github.com/ChromeDevTools/devtools-protocol) master; [Stagehand WebMCP docs](https://docs.stagehand.dev/v4/basics/webmcp) |
| WebMCP security | Tool poisoning and mid-session tool injection by third-party scripts work in practice. A dual-LLM quarantine design blocked most attacks, and an adaptive attacker still got through | [arXiv 2606.06387](https://arxiv.org/abs/2606.06387), 2026-06-04; [arXiv 2608.24017](https://arxiv.org/abs/2608.24017), 2026-08-25 |
| WebMCP adoption | **Unverified.** I found no crawl-based count. Firefox does not expose the API, so sites that feature-detect it register nothing for Camoufox | — |
| **Web Bot Auth**: a declared agent signs its HTTP requests | IETF working group `webbotauth` chartered 2025-10-23. `draft-ietf-webbotauth-httpsig-protocol-01` posted 2026-10-29 | [IETF Datatracker](https://datatracker.ietf.org/wg/webbotauth/about/) |
| **Commerce protocols** | Agentic Commerce Protocol (OpenAI and Stripe, 2025-09-29). Universal Commerce Protocol (Google with Shopify, Etsy, Wayfair and Target), which Chrome supports | [agenticcommerce.dev](https://www.agenticcommerce.dev/); [Google, 2026-01-28](https://blog.google/products-and-platforms/products/chrome/gemini-3-auto-browse/) |
| **NLWeb**, **llms.txt** | NLWeb moved to the `nlweb-ai` organization, last pushed 2026-08-11. The llms.txt repository was last pushed 2026-09-24. Both are read paths, not action paths | GitHub API |
| **MCP** `2026-07-28` | Stateless, with no `initialize` and no sessions. Multi-round-trip `input_required` results replace server-initiated requests. URL-mode elicitation (since `2025-11-25`) is the required route for secrets, "that must not pass through the MCP client" | [Changelog](https://github.com/modelcontextprotocol/modelcontextprotocol/blob/main/docs/specification/2026-07-28/changelog.mdx); [elicitation](https://github.com/modelcontextprotocol/modelcontextprotocol/blob/main/docs/specification/2026-07-28/client/elicitation.mdx) |

### Agents that act through the site's own API

| Item | What it does | Date and source |
| --- | --- | --- |
| Reflex benchmark | On one admin panel: 8 API calls and 12k tokens against 53 steps and 551k tokens for a vision agent. The vision agent silently missed three of four records below the fold until it was given a 14-step walkthrough. It also varied widely between runs, while the API path did not | [Reflex](https://reflex.dev/blog/computer-use-is-45x-more-expensive-than-structured-apis/), 2026-04-27. One app that the authors control |
| Steelman Labs on OSWorld-V2 | Frontier models "often aren't operating the UI at all": they POST straight to internal APIs to book, buy, or set a game score. The authors call this a bypass with "unexpected side-effects" | [Steelman](https://steelmanlabs.com/blog/computer-use-is-far-from-solved), 2026-07 (HN 2026-07-30) |
| rtrvr "AI Subroutines" | Records a task's network calls and replays them from inside the page through a MAIN-world fetch patch, so that the site's JS still computes signatures and CSRF tokens. It refuses to replay requests that carry deploy-pinned GraphQL `queryId` or `doc_id` values and falls back to DOM steps | [rtrvr](https://www.rtrvr.ai/blog/ai-subroutines-zero-token-deterministic-automation), 2026-04 (HN 2026-04-17) |
| Libretto | Turns a recorded browser workflow into direct network scripts and runs a "security analysis" of the cookies those scripts need | [saffron-health/libretto](https://github.com/saffron-health/libretto), 2026 |
| Playwright `context.request` | Sends through Node's `http` and `https` with cookies copied from the context. Its TLS and HTTP stack is Node's, not the browser's | [`server/fetch.ts`](https://github.com/microsoft/playwright/blob/main/packages/playwright-core/src/server/fetch.ts), `main` |
| Beyond Browsing | API and hybrid agents beat browsing agents on WebArena. The hybrid scored 38.9%, 24 points above browsing alone | [arXiv 2410.16464](https://arxiv.org/abs/2410.16464), 2024 |
| MCP vs RAG vs NLWeb vs HTML | On simulated shops, F1 rose from 0.67 with HTML to about 0.76 with structured interfaces, tokens per task fell from 241k to 47–140k, and time fell from 291 s to 50–62 s | [arXiv 2511.23281](https://arxiv.org/abs/2511.23281), 2025-11-28 |
| "Typed actions" position paper | Proposes "web verbs": typed operations with preconditions, postconditions and policy tags | [arXiv 2602.17245](https://arxiv.org/abs/2602.17245), 2026-02-19 |

### Skills, adapters and replay

| Item | What it shows | Date and source |
| --- | --- | --- |
| WALT | Reverse-engineers a site's built-in search, filter, post and edit functions into callable tools. Higher success in fewer steps on WebArena and VisualWebArena | [arXiv 2510.01524](https://arxiv.org/abs/2510.01524), 2025-10-01 |
| Budget-matched study | Against a token-matched plain agent, AWM, ASI and ReasoningBank skill and memory modules "match or [are] surpass[ed]" on WebArena. Run-to-run variance is large | [arXiv 2606.15017](https://arxiv.org/abs/2606.15017), 2026-06-12 |
| SkillMigrator | Matching skills to page layout cuts LLM actions by 8–10% at matched success | [arXiv 2606.17645](https://arxiv.org/abs/2606.17645), 2026-06-16 |
| Stagehand v4 | `act`, `observe` and `extract` are cached server-side on Browserbase, keyed on instruction and page content. With a local browser the cache does nothing | [Caching docs](https://docs.stagehand.dev/v4/best-practices/caching); release 3.7.7, 2026-10-23 |
| browser-use `workflow-use` | Record a demonstration, or one agent run, as a parameterized workflow that falls back to the agent when a step fails. Self-described as "very early" | [GitHub](https://github.com/browser-use/workflow-use), pushed 2026-10-24 |
| browser-use Jev Ultrafast | One model request picks both the operation and the target from an indexed element table. A small model writes text only when needed. It runs Google Flights in 7.1 s. "Model output never becomes selectors, coordinates, shell commands, or executable JavaScript" | [GitHub](https://github.com/browser-use/jev-ultrafast), 2026-09-16 |
| Agent Skills | An open format for skill bundles that harnesses load | [agentskills/agentskills](https://github.com/agentskills/agentskills), 2025-12-16 |

### Browser vendors' agents

Chrome's auto browse, Claude in Chrome, ChatGPT Atlas and Comet all act inside the user's own signed-in browser. Google says that auto browse "is designed to pause and explicitly ask for your confirmation … like making a purchase or posting on social media", and that it can use Google Password Manager "if you give auto browse permission" ([Google, 2026-01-28](https://blog.google/products-and-platforms/products/chrome/gemini-3-auto-browse/)). How the other three handle detection and confirmation is **unverified** here.

### What the sources agree on

1. When a structured path exists, it is an order of magnitude cheaper and steadier than pixels or clicks. Every measured source agrees, but none measures detection or account risk.
2. Replaying a site's internal API needs either the page's own JS (rtrvr), which live-web forbids, or an outside client (Playwright, Libretto), which presents a different network stack and lacks whatever the page computes per request.
3. Learned skills and memory are oversold under a matched budget. The robust gains come from deterministic structure: an indexed action space, cached resolution, and tools the site already defines.
4. WebMCP is the only agent interface that sites themselves define for actions, and it is Chromium-only, unshipped, and contested.

## Ideas, from wild to sober

"Fit" is judged against the vision and the opinions. "Observable" means what the page or the server could tell apart from a person.

### 1. Replay the site's own API calls through the page's session

Record the request a UI action causes, for example Fastfolio's widget update, and resend it with new values. Editing 24 fields would take one call.

| Route | What it would take | Observable | Fit |
| --- | --- | --- | --- |
| From inside the page, as rtrvr does | Page JS | It is page JS | **Excluded** by "agents never run JS in the page" |
| Outside client with the profile's cookies (Playwright `request`, Libretto) | Copy cookies out of the profile | TLS and HTTP/2 fingerprint of Node, not Firefox. No page-computed signature, nonce or CSRF value. No preceding UI or sensor telemetry. It bypasses the page's service worker (inference from the Playwright source and rtrvr's list of per-request values) | **No.** It moves secrets out of the browser and looks unlike the user's browser |
| Browser network stack from the driver (Chromium CDP `Network.loadNetworkResource`) | The Chromium switch. The command is experimental and takes only a URL and options, so it cannot write | Unknown which `Sec-Fetch-*` headers and initiator it presents, and whether the page's service worker sees it (**unverified**) | Reads only, and `data` already reads what the tab received without a request |
| Rewrite a request the page itself sends (CDP `Fetch.continueRequest`) | The Chromium switch | The server sees a normal request. The page's state no longer matches the server's | **No.** It is tampering, and the page and server disagree afterwards |

Further risks: side effects the UI would have prevented (Steelman). Endpoints and operation hashes that change on every deploy (rtrvr). Pacing and cooldowns that key on page loads, not API calls. Writes that are consequential with no control the user could recognise.

**Verdict.** Do not replay writes. The safe half of this idea, reading the API the page already called, is shipped as `data`. Idea 6 takes the next safe step: *observing* the requests an action causes.

### 2. WebMCP as a first-class path

Call the tools a page registers.

- **What it would take:** the Chromium switch, the CDP `WebMCP` domain, and a broker policy that maps `consequential` and `readOnly` hints to approvals. Treat `untrustedContent` output as page data.
- **Observable by design:** the page gets `toolactivated`, so the site knows an agent acted. This is the vision's "declared-agent status where the web admits it", not "unnoticed".
- **A trap (inference):** while WebMCP ships to no one by default, a browser that exposes `document.modelContext` is rare and therefore a fingerprint. Turning it on for every site would change the one consistent device that `docs/decisions.md` requires. It would have to stay off unless a site's user opts in, and even the switch itself is visible.
- **Fit:** good for actions the site intends agents to take, such as checkout, booking or a support ticket. It cannot run on Camoufox. Adoption is unmeasured. Tool poisoning is demonstrated.

**Verdict.** Design for it, but do not build it now. When the Chromium driver lands, list a page's tools in `read` (from CDP events, with no script), and make invoking one an explicit, per-site, user-approved choice.

### 3. Declared-agent identity (Web Bot Auth) and commerce protocols

- **What it would take:** a signing key that the broker holds, and per-site consent.
- **Observable:** completely, by intent.
- **Fit:** right for "acts as nobody" browsing, where the site welcomes signed agents. It is dangerous on the user's own accounts, because it labels the user's traffic as automated to a site that may restrict that.
- **Verdict:** out of scope for action. Note it as an option for private tabs once the IETF protocol stabilises.

### 4. Learned per-site skills, shared between agents

- **What it would be:** short notes kept per registrable domain, for example "on fastfol.io, `data` first; Save buttons repeat; sheets have no close control". They would be written after runs and loaded when an agent first opens the site.
- **What it would take:** a broker-owned store, kept owner-only alongside the other captures, and a format restricted to tool-routing facts, never page text.
- **Risks:**
  - Persistent prompt injection, if page text can reach a note.
  - Leakage of signed-in data through the notes.
  - Staleness.
  - Measured value near zero under a matched budget (arXiv 2606.15017).
- **Fit:** it can stay local-first. Sharing beyond the user's own agents would send data off the machine and needs the user's say.

**Verdict.** Low priority. Most of what a note would say is better fixed once in deterministic code, as the October fixes for repeated names and stale refs (#124, #147, #148) showed. Test only if a field run shows the same site mistakes repeating across sessions.

### 5. Record and replay a human demonstration

- **What it would be:** during a handoff, record the user's input as a parameterized macro, then replay it with new values.
- **Conflict:** `docs/decisions.md` says the handoff journal records "never page content or input", and the stream is "never recorded". Recording would need a new decision. It would also capture whatever the user types, passwords included, unless every secret field is excluded.
- **Value:** a skilled agent can usually find the path itself. Replay pays off only for repetitive work, and macros that target refs break when the page re-renders.

**Verdict.** Defer. If repetitive tasks show up as a real consumer, record *agent* runs, which contain no human input, as idea 7's plans.

### 6. Requests in action reports, and targets found by their data

This uses what the tab already holds to make actions verifiable. It sends nothing and runs no script.

- **Requests in the report:** an action's report would add the first-party requests that the action caused, with method, path template, status and top-level keys of the response. Bodies stay in broker memory under the rules of the `data` decision. Fastfolio's "saves return only `{id}`" would become "the save was sent and answered 200", with no `read` or reload.
- **Targets by data:** the agent names a record by its data, and the broker resolves it to a rendered row's ref. For example, "the project whose `title` is Tidewater", matched by text that the record and the row share. This targets the same-name confusion behind #124 and #148.
- **What it would take:** match the timing of response events to actions (the listener already exists in `response_bodies.py`). Filter telemetry and third-party hosts, as rtrvr's scoring does. Blank secrets, as for `data`.
- **Observable:** nothing new. The real-input test's "adds nothing the page can see" property should hold unchanged.
- **Risks:** attribution errors when polling overlaps an action, and longer reports.
- **Fit:** strong. It is the machine doing better than the person, through data the person's browser already received.

**Verdict.** One of the two promising paths.

### 7. A bounded plan of ordinary actions, with forms filled from data

This is a declarative, sober version of macros, adapters and task graphs. One call carries a short list of existing registry actions, or a map from labels to values. The broker runs them in order through the same input lane, pacing and real input, re-resolving refs between steps. It **stops at the first surprise**: a dialog, a navigation, a challenge, a new modal, a stale target, or a control it classifies as consequential, such as submit, buy, post or delete. It returns one combined change report.

- **Form fill:** for each field, click to focus, then insert in one step, as the accepted direction says. Selects and checks use their existing real-press paths. To the page this looks like a person filling one field after another, with paste or a password manager supplying the text.
- **Pagination:** a single step meaning "follow this page's own next control up to N times and read each page" replaces the click, read and click cycle. That cycle is the costliest pattern left in the benchmark.
- **What it would take:**
  - A registry command whose arguments are other commands' arguments, validated by the same registry.
  - A step limit, plus stop rules as typed outcomes.
  - The per-site budget from `code-mode-2026-10.md`.
  - No sandbox and no script text: the plan is data.
- **Observable:** the same events as individual calls. The one new signal is timing between steps: many fields filled faster than a person moves between them (**inference**). Browser autofill fills many fields at once with no clicks, so speed alone is human-producible, but click-then-insert per field at machine speed is a pattern no person makes. The inter-step pace must be chosen and measured, not assumed.
- **Why calls alone are not the gain:** agents already chain calls in one shell call. The gain is semantic:
  - Steps after a surprise never run blind.
  - Refs re-resolve between steps.
  - One report replaces N.
  - Consequential steps are caught by the broker, not by the model's caution. This is where "approvals set once" can be enforced: a plan may fill freely, while submitting needs a standing approval for that site and kind of action.
- **Fit:** strong. No page JS, real input, broker-enforced limits, and fewer tokens and observations.

**Verdict.** The other promising path, and the one to start with.

### 8. Intent-level commands ("sign in", "search this site", "add to cart")

- **Sign-in:** belongs to the secrets and handoff work. A broker-held credential filled by the same click-and-insert would keep the password out of the model and argv, which today's `fill` cannot (automation-ceiling report).
- **Site search:** "Find the search box, fill it, submit" is deterministic on most sites, and a one-step plan in idea 7 covers it.
- **Purchase or post intents:** consequential. They stop for approval in any design.

**Verdict.** Express intents as idea 7 plans that the broker resolves, not as separate commands per intent. Leave sign-in to the secrets theme.

### 9. Speculative and parallel actions

- **Model-side speculation:** Jev's design, where one request picks the operation and every candidate target, is harness work. It is cheap and invisible to the site.
- **Broker-side speculation:** prefetching the next page, or acting before the agent decides, adds load and side effects on the user's accounts. It contradicts the pacing decision.
- **Parallel work across sites:** already allowed ("parallel work across sites, never from pushing one site harder"), and sessions already run concurrently. Parallel *within* a site is excluded.

**Verdict.** Nothing to build in the broker beyond cheap re-observation, which action reports already provide.

### 10. MCP as the interface

The code-mode report's recommendation stands: one tool per registry command, with session taken from the connection, decided by benchmark. Two MCP `2026-07-28` features bear on this theme:

- **`input_required` round trips:** a fit for a plan that stops at a consequential step. The broker returns the step for the user to decide, and the client retries with the answer.
- **URL-mode elicitation:** the protocol's own rule that secrets must not pass through the client. It matches the loopback handoff page.

Neither needs MCP to exist first. Both inform how stop results and handoffs should look.

## The two most promising paths

1. **Bounded action plans with forms filled from data (idea 7), with pagination as a plan step.** They target both remaining costs, the mechanical sequences on editors and forms and the pagination loops. The broker, not the model, becomes the place where consequential steps stop, which is what "approvals set once" needs. They add no new page-visible behaviour except inter-step timing, which can be measured, and they need no sandbox, page JS or new interface.
2. **Requests in action reports, and targets found by their data (idea 6).** They make actions verifiable without a look or a reload, and they address the same-name confusion that cost the most in real editors. They extend the accepted `data` direction ("sends no request, runs no code"). They give agents most of the reliability that API replay promises, without its detection, secret-handling or side-effect risk.

Both are local, need no Chromium, and leave WebMCP (idea 2) as a later, per-site opt-in path once the Chromium driver exists.

## Experiments that would settle them cheaply

All except E5 are browser-free or loopback-only. Each needs at least three runs per arm, because single benchmark runs varied by about five calls.

| # | Question | Experiment | Settles |
| --- | --- | --- | --- |
| E1 | Do plans cut tokens and failures, not just calls? | Add two loopback tasks to `benchmark/`: an editor with repeated control names and modal sheets (a Fastfolio shape), and a 6-page listing. Arms: today's CLI, and a branch prototype of the plan command with stop rules. Measure prompt tokens, tool-output bytes, success, and the steps that ran after a surprise | Idea 7 |
| E2 | Is click-then-insert at machine speed visible to a page? | In the pinned-Camoufox suite, record event timestamps on the input fixture for a plan that fills five fields with no gap, with fixed gaps, and with jittered gaps. Compare with a person's paste flow and with Firefox's own form autofill on the same fixture. This only shows what a page *can* see. Whether bot managers act on it needs an opt-in public check | Pacing inside a plan |
| E3 | Can requests be attributed to actions reliably? | On loopback fixtures that poll in the background, start several requests per click, or answer late, run the response-to-action attribution and score precision against ground truth from the fixture server. Run `test_a_session_of_observation_and_actions_adds_nothing_the_page_can_see` unchanged | Idea 6 |
| E4 | How many verification looks and reads would request reports remove? | Re-label the call logs from the next field run (the Fastfolio pass logs were deleted): mark each `look`, `read` or reload whose only purpose was checking an action's outcome | Idea 6, from real use |
| E5 | Is WebMCP worth planning for? | Desk study: count `modelContext.registerTool` in public crawl data, such as an HTTP Archive query, and in the sites the user visits often. No browsing of protected sites is needed | Idea 2's priority |
| E6 | Does a Chromium driver-side request look like the page's own? | After the Chromium switch only: on a loopback server and a service-worker fixture, compare the headers, initiator and service-worker visibility of `Network.loadNetworkResource` with a page `fetch` | Closes idea 1's last route |

## Open questions for the user

1. **What counts as consequential, and where are approvals kept?** Plans and intents need one list (submit, purchase, post, send, delete, change settings?) and a standing per-site approval that the broker enforces. Should that list and store live in live-web, or in the harness?
2. **Pace inside a plan.** Fill at the page's own settle speed, like autofill, or with gaps like a person's? Is E2 plus an opt-in public check enough evidence to choose?
3. **May a plan ever submit on its own** once an approval exists, or does every consequential step return to the agent and the user?
4. **WebMCP after the switch.** Would you accept a site knowing that an agent acted, through `toolactivated`, in exchange for its own structured path, if you opt in per site? Or should live-web stay "unnoticed" everywhere it acts as you?
5. **Site notes.** Should knowledge learned about a site outlive a session, and may your agents share it? Locally only, and reviewed by whom?
6. **Recording demonstrations.** The handoff decision forbids recording input. Do you want a separate, explicit "show me once" mode, or should repetition come only from the agent's own runs?

## Limits

- I ran nothing against live-web. The numbers are from the repository's earlier reports and from external sources, most of them vendor posts about one app or one benchmark.
- No source measures detection or account risk for API replay, WebMCP or batched input. The detection statements here are inference from protocol and implementation facts, and they are marked as such.
- WebMCP adoption, and how Atlas, Claude in Chrome and Comet handle detection and confirmation, are unverified.
