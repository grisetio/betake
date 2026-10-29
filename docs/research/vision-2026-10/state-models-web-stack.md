# State of models, perception and the agent-facing web stack, October 2026

Date: 2026-10-29. Evidence and recommendations, not requirements.

The nine vision reports ([#219](https://github.com/grisetio/live-web/pull/219)–[#227](https://github.com/grisetio/live-web/pull/227)) and their [synthesis](https://github.com/grisetio/live-web/pull/228) were written without web search, so several competitor and platform claims came from June 2026 knowledge. This sweep re-checks the models, perception, action, agent-facing web, browser platform and harness claims against primary sources read today, and lists what changed since June 2026.

## Method

- Discovery through live-web in private mode. From 19:45 to 20:00 UTC live-web wrongly reported search as blocked ([#230](https://github.com/grisetio/live-web/issues/230)), so that stretch used only the HN Algolia, GitHub, PyPI, Hugging Face, Mozilla product-details and Chrome Status APIs, and direct `live-web fetch --private` of primary pages. The skipped searches ran after 20:00 UTC. Every query is listed at the end.
- **P** means read in a primary source today: vendor documentation, release notes, model cards, issue trackers or package indexes. **S** means secondary only: press, blogs, trackers or HN titles. Benchmark figures are the publishers' own unless stated otherwise.
- No #102 target and no bot-protection vendor page was visited. No signed-in session was used.

## 1. What changed since June 2026

Newest first. Dates are publication or release dates.

| Date | Change | Conf. | Source |
| --- | --- | --- | --- |
| 2026-10-28 | Google announced Gemini 4 Carbon. Access is limited to cyber defenders through the Fairwind Program, at an introductory $2 / $10 per million tokens. | P | [Google](https://blog.google/innovation-and-ai/models-and-research/gemini-models/introducing-gemini-4-carbon/) |
| 2026-10-27 | Firefox 159 was released. Marionette now applies its recommended preferences as default values, not user values, so they no longer stay in `prefs.js` after an unclean shutdown. `--remote-allow-system-access` was replaced by the `MOZ_REMOTE_ALLOW_SYSTEM_ACCESS` environment variable. BiDi gained `emulation.setMediaFeaturesOverride`. | P | [MDN Firefox 159](https://developer.mozilla.org/en-US/docs/Mozilla/Firefox/Releases/159), [product-details](https://product-details.mozilla.org/1.0/firefox_history_major_releases.json) |
| 2026-10-27 | MCP Apps (`ext-apps`) reached v2.0.4. Claude Code reached v2.1.312 and Codex rust-v0.165.0. | P | GitHub releases |
| 2026-10-27 | CloakBrowser shipped Chromium 155 "pro" builds. | P | [CloakHQ/CloakBrowser releases](https://github.com/CloakHQ/CloakBrowser/releases) |
| 2026-10-26 | OpenAI released GPT-6.1 Terra, priced at $1 / $5 per million tokens per #226's read of OpenAI pricing. | S (date) | [explainx](https://explainx.ai/blog/gpt-6-1-terra-launch-1-5-dollar-pricing-computer-use-benchmarks-2026), [OpenAI pricing](https://platform.openai.com/docs/pricing.md) |
| 2026-10-22 | Playwright 1.64.1 reached PyPI. It was tagged on GitHub on 2026-10-14. | P | [PyPI](https://pypi.org/pypi/playwright/json) |
| 2026-10-21 | Anthropic API version 2026-10-21 shipped with SDK 2.0, now Apache-2.0. Pi 1.4 shipped. Pi 1.1–1.4 added classifier models through OpenAI's Decisions API and Kimi cache preservation. | P | [migration guide](https://platform.claude.com/docs/en/api/migration-2026-10-21), [Pi releases](https://github.com/earendil-works/pi/releases) |
| 2026-10-19 | Camoufox v158.0-beta.40 was published as a prerelease. Its Juggler input code vendors cursory-js 2.1.0, which replays recorded human trajectories. | P | [camoufox releases](https://github.com/daijro/camoufox/releases), [#911](https://github.com/daijro/camoufox/pull/911) |
| 2026-10-15 | Camoufox set a twice-monthly release train on the 1st and 15th. The first train, on **2026-11-01**, promotes 0.5.9 and its paired browser to stable, gated on open `regression` issues. | P | [camoufox#864](https://github.com/daijro/camoufox/pull/864) |
| 2026-10-13 | Firefox 158: camera and microphone permissions, a `captureScreenshot` `imageSize`, and screencast `destinationFolder` in WebDriver. Gemini 4 Argon reached the Gemini app. | P | [MDN Firefox 158](https://developer.mozilla.org/en-US/docs/Mozilla/Firefox/Releases/158), [Google](https://blog.google/innovation-and-ai/products/gemini-app/gemini-4-argon-availability/) |
| 2026-10-12 | **Camoufox PR #852 merged.** It moves Juggler from `chrome://` to `resource://`, sets `MOZILLA_OFFICIAL`, and serves official Firefox branding. It first ships in beta.38, a prerelease. | P | [camoufox#852](https://github.com/daijro/camoufox/pull/852) |
| 2026-10-12 | The Codex CLI installs a persistent, self-updating background daemon by default (HN, 610 points). | P | [openai/codex#48195](https://github.com/openai/codex/issues/48195) |
| 2026-10-10 | **camoufox#847.** A site that validates hCaptcha on the server has rejected every Camoufox token since 2026-10-09, including human-solved ones. Reported on camoufox 0.5.8 with browser 156.0.1-beta.36, live-web's pin, and on 152.0.4-beta.30. The cause is `hsw.js` probing `new Worker("chrome://juggler/…")`. | P | [camoufox#847](https://github.com/daijro/camoufox/issues/847) |
| 2026-10-08 | Whistle, a 16.9 MB speech-to-text model (HN, 964 points). | S | [Cactus](https://cactuscompute.com/blog/whistle) |
| 2026-10-07 | Claude Haiku 5.5 was released at $0.10 / $0.50 per million tokens up to 100k input, and $0.50 / $2.50 above. Anthropic positions it for browser use and reports OSWorld 2.1 (offline subset) at 72.4%, against 15.7% for Haiku 4.5, 48.9% for GPT-6 Luna and 83.9% for Sonnet 5.5. The same day, Sonnet 5.5 cache reads fell to $0.10, and the SDKs gained browser and computer toolset classes. | P | [Anthropic](https://www.anthropic.com/news/claude-haiku-5-5), [release notes](https://platform.claude.com/docs/en/release-notes/overview) |
| 2026-10-07 | Playwright 1.64.0, with Firefox 157. It added `page.webmcp` (Chromium only), `getByRef`, and an eased cursor in videos. Playwright MCP exposes page tools as `webmcp_<tool>`. | P | [playwright releases](https://github.com/microsoft/playwright/releases), [page.webmcp](https://playwright.dev/docs/api/class-page#page-webmcp) |
| 2026-10-06 | Camoufox v156.0.1-beta.36 and the `camoufox` 0.5.8 package, live-web's pins. beta.36 is still GitHub's "latest" release. beta.37–.39 and v158.0-beta.40 are prereleases, and PyPI's 0.5.9b1–b5 still require `playwright<1.63`. whisper.cpp 1.9.5 was released. | P | [camoufox releases](https://github.com/daijro/camoufox/releases), [PyPI](https://pypi.org/pypi/camoufox/json), [whisper.cpp](https://github.com/ggml-org/whisper.cpp/releases) |
| 2026-10-02 | fingerprint-chromium 150.0.7871.186 shipped with Linux and Windows assets only, no macOS. Lightpanda 1.0 shipped. | P | [fingerprint-chromium](https://github.com/adryfish/fingerprint-chromium/releases), [lightpanda](https://github.com/lightpanda-io/browser/releases) |
| 2026-10-01 | Pi 1.0.0. Codemode tool definitions are about 40% smaller. Figma restricted its MCP server to allowlisted clients, which excludes Pi. | P (Pi), S (Figma) | [Pi codemode](https://github.com/earendil-works/pi/blob/v1.0.0/packages/coding-agent/docs/codemode.md), [Figma post](https://twitter.com/GayaniFigma/status/2105295629941350454) |
| 2026-09-30 | Gemini 4 Argon in the API. "You said no MCP": Pi added MCP to its core, called through codemode. | P | [Google](https://blog.google/innovation-and-ai/models-and-research/gemini-models/introducing-gemini-4-argon/), [Earendil](https://earendil.com/posts/you-said-no-mcp/) |
| 2026-09-29 | OpenAI DevDay: GPT-6.1 Sol, computer use in the Agents API, the Decisions API (Luna-based classifiers), plugin extensions, and MCP Events for plugin automations. Meta announced WebMCP for Ray-Ban Display web apps. | P (recap), S (details) | [OpenAI recap](https://openai.com/index/devday-2026-recap/), [Meta](https://wearables.developer.meta.com/docs/develop/webapps/agent-tools) |
| 2026-09-28 | **Chrome extended the WebMCP origin trial to Chrome 162**, ending 2027-03-30 per a secondary tracker. Chrome Status's overall status is still "Proposed". | P (extension to 162), S (end date) | [Chrome Status](https://chromestatus.com/feature/5117755740913664), [webmcp.com tracker](https://webmcp.com/ecosystem-tracker) |
| 2026-09-28 | Claude Sonnet 5.5 at $2 / $10. | P | [Sonnet 5.5](https://platform.claude.com/docs/en/models/sonnet-5-5/overview) |
| 2026-09-24 | H Company published Holo4. Holo4-35B-A3B is Apache-2.0, and its q4_k_m GGUF is 21.3 GB plus a 0.9 GB projector. Holo4-27B is **CC BY-NC-4.0**, with a 16.9 GB q4 file. Holotron4-30B-A3B is under the NVIDIA Open Model Agreement and reports OSWorld 76.3. Stagehand published its harness evals (HN, "the harness matters as much as the model"). llms-txt 0.0.7. | P | [Holo4-35B-A3B](https://huggingface.co/Hcompany/Holo4-35B-A3B), [Holo4-27B](https://huggingface.co/Hcompany/Holo4-27B), [Holotron4](https://huggingface.co/Hcompany/Holotron4-30B-A3B), [Stagehand evals](https://www.stagehand.dev/evals) |
| 2026-09-22 | Claude Opus 5.5 at $4 / $20. It requires `computer_toolset_20260801`. GPT-6 Sol and GPT-6 Luna were released. | P | [Opus 5.5](https://platform.claude.com/docs/en/models/opus-5-5/overview), [OpenAI models](https://developers.openai.com/api/docs/models) |
| 2026-09-19 | CUA-S1, a "System One" action model for computer use (Show HN). typesafe-computer-use (2026-09-16) runs a small classifier at about $0.0002 a step, against $0.032 for Opus 5. | S | [trycua/cua](https://github.com/trycua/cua), [typesafe-computer-use](https://github.com/awlevin/typesafe-computer-use) |
| 2026-09-18 | Claude Code reads `AGENTS.md` when there is no `CLAUDE.md`. Later entries turned tool search on by default, resend the skill list after compaction, preload at most 32 skills per subagent, and cap MCP tool descriptions at 16,384 characters. | P | [Claude Code changelog](https://code.claude.com/docs/en/changelog) |
| 2026-09-15 | Firefox 156: exit code 69 when the remote server cannot start, and action event timing closer to 16 ms. Firefox 157 followed on a two-week cadence. | P | [MDN Firefox 156](https://developer.mozilla.org/en-US/docs/Mozilla/Firefox/Releases/156) |
| 2026-09-04 | Playwright 1.63.0, with Firefox 155 and `ariaSnapshotJSON`. | P | [playwright releases](https://github.com/microsoft/playwright/releases) |
| 2026-09-03 | GPT-6 Astra. Stagehand's hardbench: Opus 5.5 in Claude Code 89.0% at $0.51 a task, GPT-6 Astra in Codex 87% at $3.07, Gemini 4 Argon in Pi 87%, GPT-6.1 Sol in Codex 79% at $0.305, Sonnet 5.5 79%, Haiku 5.5 74% at $0.068, GPT-6 Luna 74% at $0.0225. | P (evals page) | [Stagehand evals](https://www.stagehand.dev/evals) |
| 2026-09-02 | Background computer use in Claude Code and Cowork: on macOS 15 or later Claude works in background windows without taking the pointer or keyboard, asks before each app, and is in beta for Pro and Max on macOS and Windows. Gemini 3.8 Flash. Microsoft VibeVoice-ASR-Streaming 1.5B and 7B. | P (behaviour), S (date) | [Claude support](https://support.claude.com/en/articles/14128542-let-claude-use-your-computer-in-cowork), [9to5Mac](https://9to5mac.com/2026/09/02/anthropic-upgrades-claude-codes-computer-use-to-run-in-the-background-on-mac/), Hugging Face `microsoft` |
| 2026-09-01 | Firefox 155: the downloads panel is disabled under automation, and BiDi unsubscribe by contexts was removed. Claude Fable 5.1 and Mythos 5.1. | P | [MDN Firefox 155](https://developer.mozilla.org/en-US/docs/Mozilla/Firefox/Releases/155) |
| 2026-08-31 | Firefox meta bug 2018306, "Implement a prototype WebMCP API", last changed. It is still NEW. | P | [bug 2018306](https://bugzilla.mozilla.org/show_bug.cgi?id=2018306) |
| 2026-08-30 | ChatGPT Work: a cloud Chrome. It asks before each new site (Always ask, Auto approve or Always allow) and always confirms consequential actions. Sign-in goes through a secure form whose values the model cannot see, or on the page. The user can take over, and a phishing-review model runs. It has no access to the user's own browser, and it can run JS against the DOM. | P | [ChatGPT browser docs](https://learn.chatgpt.com/docs/browser?surface=web), [Willison](https://simonwillison.net/2026/Aug/30/understanding-chatgpt-work/) |
| 2026-08-26 | ChatGPT Desktop supports WebMCP. OpenAI ran a WebMCP Challenge. acceptmarkdown.com proposes serving Markdown to agents on `Accept: text/markdown`. UI-Venus-2-9B was released, with a 6.0 GB MLX 4-bit build. | P | [WebMCP implementation status](https://github.com/webmachinelearning/webmcp/blob/main/implementation-status.md), [OpenAI](https://openai.com/webmcp-challenge/), [acceptmarkdown](https://acceptmarkdown.com/) |
| 2026-08-25 | xlangai/Qwen-CUA: 397B-A17B, Apache-2.0, OSWorld-Verified 86.2 as a system. About 807 GB of BF16 weights, so not local. GLM-5.3 and GLM-5.3-Flash (vision). | P | [Qwen-CUA](https://huggingface.co/xlangai/Qwen-CUA), Hugging Face `zai-org` |
| 2026-08-22 | New MCP roadmap: agent-to-agent messaging, HTTP transport, agent identity (DPoP, workload identity), progressive discovery and Server Cards. | P | [MCP roadmap](https://blog.modelcontextprotocol.io/posts/2026-mcp-roadmap/) |
| 2026-08-20 | Qwen-UI-Agent released. Its technical report (2607.28227) is dated 2026-07-30. Its code is Apache-2.0, but no model weights were published with it, and Hugging Face search finds none. Claude's browser and computer toolsets reached Google Cloud. | S (licence), P (report, no weights on Hugging Face) | [project page](https://tongyi-mai.github.io/Qwen-UI-Agent/), [arXiv 2607.28227](https://arxiv.org/abs/2607.28227) |
| 2026-08-19 | Anthropic launched the browser use tool (`browser_toolset_20260801`). Computer use went GA, with zoom on by default and batched actions. | P | [browser use tool](https://platform.claude.com/docs/en/agents-and-tools/tool-use/browser-use-tool), [computer use tool](https://platform.claude.com/docs/en/agents-and-tools/tool-use/computer-use-tool) |
| 2026-08-14 | "Firefox is now the last major browser that still supports uBlock Origin" (HN, 1,765 points). | S | [PCWorld](https://www.pcworld.com/article/3212428/firefox-is-now-the-last-major-browser-that-still-supports-ublock-origin.html) |
| 2026-08-11 | NLWeb's last push. It has no releases. | P | [nlweb-ai/NLWeb](https://github.com/nlweb-ai/NLWeb) |
| 2026-08-07 | Cloudflare Kitesurf, an agent-first browser that runs in V8 isolates. | P | [Cloudflare](https://blog.cloudflare.com/kitesurf/) |
| 2026-08-05 | Mozilla's standards position on WebMCP closed as **neutral**. | P | [mozilla/standards-positions#1412](https://github.com/mozilla/standards-positions/issues/1412) |
| 2026-07-28 | MCP specification 2026-07-28, stateless. | P | [MCP blog](https://blog.modelcontextprotocol.io/posts/2026-07-28/) |
| 2026-07-24 | Playwright 1.62.0, with Firefox 153. It added virtual WebAuthn credentials and a bundled MCP server and CLI. It reached PyPI on 2026-07-31. | P | [playwright releases](https://github.com/microsoft/playwright/releases) |
| 2026-07-19 | OpenAI cut Codex's model context from 372k to 272k tokens. | P | [openai/codex#33972](https://github.com/openai/codex/pull/33972/files) |
| 2026-07-17 | Hugging Face repository for Fara1.5-4B created. MIT, 9.1 GB in bf16. | P | [Fara1.5-4B](https://huggingface.co/microsoft/Fara1.5-4B) |
| 2026-07-13 | Apple SpeechAnalyzer on macOS 26 beat Whisper Small at about 3× the speed: 2.12% against 3.74% WER on LibriSpeech test-clean, and 4.56% against 7.95% on test-other. | S | [Lyonesse benchmark](https://lyonesse.app/blog/apple-speech-api-benchmark.html) |
| 2026-07-12 | Systima measured about 33k tokens of Claude Code overhead before the prompt, against 7k for OpenCode. | S | [Systima](https://systima.ai/blog/claude-code-vs-opencode-token-overhead) |
| 2026-07-10 | ChatGPT Atlas deprecated, with sunset targeted for 2026-08-09. Its browser moved into the ChatGPT desktop app and ChatGPT Work. | S | [The Verge](https://www.theverge.com/ai-artificial-intelligence/963654/openai-chatgpt-atlas-ai-browser-shut-down-sunset) |
| 2026-07-03 | WebKit published a Safari MCP server for web developers. | P | [WebKit blog](https://webkit.org/blog/18136/introducing-the-safari-mcp-server-for-web-developers/) |
| 2026-06-24 | Gemini 3.5 Flash computer use. Gemini computer use takes screenshots only and returns an `intent` and a `safety_decision` with each action, with opt-in screenshot scanning for injection. | P | [Google](https://blog.google/innovation-and-ai/models-and-research/gemini-models/introducing-computer-use-gemini-3-5-flash/), [docs](https://ai.google.dev/gemini-api/docs/computer-use) |
| 2026-06-11 | WebKit's standards position on WebMCP closed as **oppose**. | P | [WebKit/standards-positions#670](https://github.com/WebKit/standards-positions/issues/670) |
| 2026-06-09 | Chrome opened a WebMCP origin trial. Edge has one from 150. Brave Leo has experimental support. | P | [Chrome blog](https://developer.chrome.com/blog/ai-webmcp-origin-trial), [implementation status](https://github.com/webmachinelearning/webmcp/blob/main/implementation-status.md) |

### State as of 2026-10-29

**Image input.** Claude models from 4.7 on use the high-resolution tier, up to 2,576 px on the long edge and 4,784 visual tokens. A 1920×1080 image costs 2,691 tokens there, against 1,560 on the standard tier. A 1280×800 image, live-web's default viewport, costs 1,334 on either tier ([vision](https://platform.claude.com/docs/en/build-with-claude/vision)). OpenAI's multiplier table lists only `gpt-6-astra` (1.2) among GPT-6 models, with no `gpt-6.1` entry. It recommends `detail: "original"` for computer use ([images and vision](https://developers.openai.com/api/docs/guides/images-vision)). Gemini still charges a fixed amount per `media_resolution`.

**Tools the vendors ship.** All three vendors now ship a structured browser tool next to a pixel computer tool: Anthropic's `browser_toolset_20260801` and `computer_toolset_20260801`, OpenAI's `BrowserToolset` and `ComputerToolset` ([guide](https://developers.openai.com/api/docs/guides/tools-computer-use)), and Gemini's screenshot-only computer use. #219's table of these is current.

**Small local models on a 24 GiB Mac.** No open computer-use model that matters fits alongside a 1.3–1.5 GiB browser and the user's own work. Holo4-35B-A3B needs 22.2 GB at Q4. The models that fit are 4–9B: Fara1.5-4B (9.1 GB bf16), MolmoWeb-4B (19.4 GB bf16) and UI-Venus-2-9B (6.0 GB MLX 4-bit). They are pixel-only agents scored on their own harnesses. Qwen3.8-27B (Apache-2.0, natively multimodal, 2026-08-14, S) is a general VLM of the same size class as Holo4-27B, so it is too large beside the browser at 4 bits. UI-TARS and OpenCUA have had no new release from their publishers since June. Speech is different: SpeechAnalyzer is a system framework with no model file in the app. Its assets are downloaded once from Apple and managed by the system ([AssetInventory](https://developer.apple.com/documentation/speech/assetinventory)), for about 30 locales.

**Perception research since June.** Hugging Face papers API, abstracts only:

- [Memory staleness in VLM agents](https://arxiv.org/abs/2608.04574) supports #219's warning that remembered state goes stale.
- [ASIL](https://arxiv.org/abs/2608.26991) and [StateAct](https://arxiv.org/abs/2607.22798) both read program state before pixels. They support text-first reads with `look` as the fallback.
- [Activity Frames](https://arxiv.org/abs/2608.05784) supports temporal observation.
- [Agent S4](https://arxiv.org/abs/2610.28601) covers interfaces that change under the agent.
- [InnerZoom](https://arxiv.org/abs/2606.30084) and [LookAgain](https://arxiv.org/abs/2608.09723) ground by zooming and by reflection. They support #219's arbitrary-region zoom.
- [InjecMEM](https://arxiv.org/abs/2608.23471) injects into agent memory, which bears on site maps.
- [Web$hell](https://arxiv.org/abs/2610.13416) is an attack paper.

**Agent-facing web.**

- WebMCP:
  - Chromium origin trials: Chrome 149–162, extended on 2026-09-28, and Edge 150.
  - Firefox: a prototype bug, unimplemented. WebKit opposes it.
  - Supported clients: ChatGPT Desktop, Brave Leo (experimental) and, coming, Meta Ray-Ban Display.
  - Drivers: Playwright `page.webmcp` and the CDP `WebMCP` domain, both Chromium only. Juggler still has no equivalent.
  - Chrome Stable is 157.0.8103.26 ([chromiumdash](https://chromiumdash.appspot.com/fetch_releases?channel=Stable&platform=Mac&num=3)), inside the extended trial. No shipping milestone is set.
  - Site adoption: knowngood.sh reports 580 of 647 tested sites implementing WebMCP (2026-08-31), but its sample is self-selected, not a crawl. Public registries and directories exist. No crawl-based count was found (S).
- MCP 2026-07-28 is the current specification.
- OpenAI's Apps SDK URL now redirects to **Plugins**: skills, MCP servers and optional UI, for ChatGPT and Codex ([plugins](https://developers.openai.com/plugins)). OpenAI accepts Claude Code plugins with little change ([guide](https://developers.openai.com/plugins/guides/submit-claude-plugin)).
- A2A has had no release since v1.0.1 (2026-05-28). NLWeb is quiet.
- OpenAI still identifies `ChatGPT-User` by a published IP list. Its bots page mentions no request signing ([bots](https://developers.openai.com/api/docs/bots)).

**Harness sandboxes.**

- Claude Code ([settings reference](https://code.claude.com/docs/en/settings-reference), [sandboxing](https://code.claude.com/docs/en/sandboxing)):
  - `sandbox.network.allowUnixSockets` lists socket paths on macOS. It can be set in any settings file, but repository settings are ignored when an administrator requires the sandbox. `allowAllUnixSockets` also exists.
  - `allowLocalBinding` is needed to "listen on network ports and connect to localhost on macOS".
  - The proxy refuses hostnames that resolve to local addresses, except `localhost`.
  - On Linux, Unix-socket blocking comes from an optional seccomp filter and cannot filter by path.
- Codex ([config reference](https://learn.chatgpt.com/docs/config-file/config-reference)): allowlists Unix sockets through `features.network_proxy.unix_sockets` or `permissions.<name>.network.unix_sockets`. `dangerously_allow_all_unix_sockets` is false by default.

## 2. Corrections

| Report | Claim | True now | Source |
| --- | --- | --- | --- |
| #220 action | WebMCP in Chrome: "Early preview behind flags … no origin trial and no shipping milestone" | An origin trial opened on 2026-06-09 for Chrome 149–156 and was extended to 162 on 2026-09-28. Edge 150 has one too. "Proposed" and no shipping milestone are correct. | [Chrome blog](https://developer.chrome.com/blog/ai-webmcp-origin-trial), [Chrome Status](https://chromestatus.com/feature/5117755740913664) |
| #220 action | Mozilla position "closed 2026-08-26"; WebKit "closed 2026-06-17" | Mozilla closed it as neutral on 2026-08-05. WebKit closed it as oppose on 2026-06-11. The stances are right. | [#1412](https://github.com/mozilla/standards-positions/issues/1412), [#670](https://github.com/WebKit/standards-positions/issues/670) |
| #220 action | WebMCP adoption unverified; "Firefox does not expose the API" | Firefox still does not. Adoption is visible on the client side: ChatGPT Desktop, Brave Leo, Playwright 1.64 and Meta glasses. Site-side counts are still unmeasured apart from Cloudflare's commerce injection (#222). | [implementation status](https://github.com/webmachinelearning/webmcp/blob/main/implementation-status.md) |
| #219 perception | WebMCP "in an origin trial in Chrome 149 and Edge 150, and has a pending standards position at Mozilla" | The trial is right. It now runs from 149 to 162. Mozilla's position is decided (neutral), with a prototype bug still NEW. | as above, [bug 2018306](https://bugzilla.mozilla.org/show_bug.cgi?id=2018306) |
| #219 perception | 1280×800 `look` costs about 1,200 visual tokens for GPT-6.x (32 px × 1.2) | Only `gpt-6-astra` has a published 1.2 multiplier. The figure is unverified for `gpt-6.1-sol` and `gpt-6-luna`. The 1,334 Claude figure holds on both tiers. | [OpenAI images](https://developers.openai.com/api/docs/guides/images-vision), [Claude vision](https://platform.claude.com/docs/en/build-with-claude/vision) |
| #219 perception | Holo4, Fara1.5 and Qwen-UI-Agent figures unverified | Holo4 and Fara1.5 figures match their model cards. Qwen-UI-Agent published code under Apache-2.0 but no weights, so its figures cannot be reproduced locally. | model cards above |
| #226 scale | Holo4-27B and Holo4-35B-A3B are both Apache-2.0 | Holo4-27B is CC BY-NC-4.0, so it is non-commercial. Only 35B-A3B is Apache-2.0. The Hugging Face repositories were created on 2026-09-24. | [Holo4-27B](https://huggingface.co/Hcompany/Holo4-27B) |
| #226 scale | Claude screenshots: 1920×1080 costs 1,560 tokens, "up to 1,568 on the standard tier" | That is the standard tier. Opus 5.5, Sonnet 5.5 and Haiku 5.5 use the high-resolution tier, where 1920×1080 costs 2,691 and the cap is 4,784. The 1440×814 `look` figure of about 1,560 holds, because it is under both tiers' downscale threshold. | [Claude vision](https://platform.claude.com/docs/en/build-with-claude/vision) |
| #226 scale | "The gpt-6.x multipliers were not in the table and are unverified" | `gpt-6-astra` is listed at 1.2. `gpt-6.1-*`, Sol and Luna are not. | [OpenAI images](https://developers.openai.com/api/docs/guides/images-vision) |
| #226 scale | UI-TARS-1.5-7B listed as a current open option | Still the newest UI-TARS from ByteDance-Seed. It has no successor since June. | Hugging Face `ByteDance-Seed` |
| #221 product | live-web pins 156.0.1-beta.36, "three Firefox majors behind stable" | Correct, Firefox 159 shipped on 2026-10-27. But beta.36 is also Camoufox's newest non-prerelease build, so no stable Camoufox is closer. And beta.36 carries a Juggler tell that hCaptcha now detects. | [camoufox releases](https://github.com/daijro/camoufox/releases), [#847](https://github.com/daijro/camoufox/issues/847) |
| #221 product | Playwright at 1.64.1 (2026-10-22) | Correct for PyPI. The GitHub tag is dated 2026-10-14. | [PyPI](https://pypi.org/pypi/playwright/json) |
| #221 product | Claude Code blocks Unix sockets "unless the socket path is allowlisted in user settings" | Any settings file works, including project settings, unless an administrator requires the sandbox. Separately, `localhost` TCP needs `allowLocalBinding` on macOS. | [settings reference](https://code.claude.com/docs/en/settings-reference) |
| #221 product | Codex allows no Unix-socket destination until one is added | Confirmed. `dangerously_allow_all_unix_sockets` defaults to false. | [config reference](https://learn.chatgpt.com/docs/config-file/config-reference) |
| #221 product | Atlas deprecated, sunset targeted for 2026-08-09; replaced by ChatGPT Work | Confirmed by secondary sources and OpenAI's ChatGPT browser docs. | [The Verge](https://www.theverge.com/ai-artificial-intelligence/963654/openai-chatgpt-atlas-ai-browser-shut-down-sunset), [ChatGPT browser](https://learn.chatgpt.com/docs/browser?surface=web) |
| #223 working with the user | Whether ChatGPT Atlas still ships under that name is unverified | It does not. The agent browser is ChatGPT Work's cloud Chrome and the ChatGPT desktop app. Work asks per new site, always confirms consequential actions, and offers takeover. | [ChatGPT browser](https://learn.chatgpt.com/docs/browser?surface=web) |
| #225 credentials | "OpenAI ChatGPT agent and Atlas: takeover for sign-in, model does not see what the person types … unverified today" | The behaviour is confirmed under the new name. ChatGPT Work offers a secure sign-in form whose values the model cannot see, sign-in on the page, and takeover. | [ChatGPT browser](https://learn.chatgpt.com/docs/browser?surface=web) |
| #225 credentials | Claude in Chrome: site permissions, confirmation before high-risk actions, unverified | It is on paid plans. The side panel runs as a Cowork session, and it can be driven from Claude Code and Cowork. Per-action confirmation detail was not re-read. | [support page](https://support.claude.com/en/articles/12012173-getting-started-with-claude-in-chrome) |
| #227 challenges | Firefox support for WebMCP is **U** | Unimplemented. Only a prototype bug, NEW since 2026-08-31. hCaptcha's WebMCP `requires_human` path cannot reach Camoufox. | [bug 2018306](https://bugzilla.mozilla.org/show_bug.cgi?id=2018306) |
| #227 challenges | SpeechAnalyzer: offline guarantee **U** | Assets are downloaded once from Apple's servers, then managed by the system. A secondary benchmark beats Whisper Small on English. Apple's documentation still does not state in so many words that audio never leaves the device. | [AssetInventory](https://developer.apple.com/documentation/speech/assetinventory), [Lyonesse](https://lyonesse.app/blog/apple-speech-api-benchmark.html) |
| #222 reach | fingerprint-chromium has no macOS build since 148 | Confirmed. 150.0.7871.186 (2026-10-02) has Linux and Windows assets only. | [releases](https://github.com/adryfish/fingerprint-chromium/releases) |
| #228 synthesis | WebMCP status: the reports disagree | Settled: Chromium origin trial 149–162, Firefox unimplemented, WebKit oppose. The synthesis's conclusion stands: no effect on ranking while on Camoufox. | as above |
| #228 synthesis | Marionette leaves `dom.disable_open_during_load` and `remote.prefs.recommended.applied` in `prefs.js` with recommended preferences on | True of the pinned build. Firefox 159 applies recommended preferences as defaults, so a Camoufox on 159 or later should leave none. That needs re-testing on the new pin. | [MDN Firefox 159](https://developer.mozilla.org/en-US/docs/Mozilla/Firefox/Releases/159) |
| #228 synthesis | The Marionette port is a risk "if an agent's sandbox allows loopback TCP" | In Claude Code's macOS sandbox, loopback TCP needs `allowLocalBinding`, which is off by default. Codex and unsandboxed harnesses were not checked for loopback TCP. | [settings reference](https://code.claude.com/docs/en/settings-reference) |
| #228 synthesis | Rank 5, the channel: the pin "is three Firefox majors behind on a two-week cadence" | Also: the pin has a live Juggler tell (`chrome://juggler`) that hCaptcha probes, and the fix ships only in prereleases until the 2026-11-01 train. | [#847](https://github.com/daijro/camoufox/issues/847), [#852](https://github.com/daijro/camoufox/pull/852), [#864](https://github.com/daijro/camoufox/pull/864) |
| #228 synthesis | Rank 7, input realism: the Bézier glide and teleporting ref clicks are tells | Camoufox's Juggler input layer vendors cursory-js, replaying recorded human trajectories, in beta.36 and 2.1.0 in beta.40. live-web does not turn it on: no `humanize` in `src/`. | [#833](https://github.com/daijro/camoufox/pull/833), [#911](https://github.com/daijro/camoufox/pull/911) |

## 3. What this changes in the synthesis

- **Rank 5, the tested browser channel, should move up to just after the benchmark foundation, and the Phase 0 item 7 dry run should run now.**
  - In #847, a site that validates hCaptcha on the server rejected the pinned build's tokens, human-solved ones included, so a handoff does not help either. The probe is in hCaptcha's own `hsw.js`, so any site that checks hCaptcha on the server is likely affected. That is a reach loss on the "unnoticed" axis, not only the security lag the synthesis gives.
  - Concrete path: the 2026-11-01 train promotes 0.5.9 and its browser. Run the deterministic suite against beta.38 or later now, so the move is a pin change on 2026-11-01.
  - Two constraints:
    - 0.5.9b5 still requires `playwright<1.63`, so Playwright 1.64's features stay out of reach.
    - The train's paired browser may be the 156 or the 158 line. The 158 line also brings Firefox 158's WebDriver changes.
- **Phase 0 item 1 (Marionette observability) gets cheaper and narrower.**
  - On a Firefox 159-based Camoufox, the `prefs.js` residue check should pass with recommended preferences on.
  - The "agent reaches the port over loopback" risk is closed by default in Claude Code's macOS sandbox. It stays open in unsandboxed harnesses, where the port's chrome privilege is still the concern.
  - Re-test once the new pin exists. Do not test on beta.36 alone.
- **Rank 7, input realism.** Phase 0 item 5 should add one arm: Camoufox's own cursory trajectories through `humanize`. If they score like a person on the offline trace check, rank 7 becomes a configuration change, with no code. `docs/decisions.md` keeps Camoufox as an unchanged dependency, and `humanize` is its configuration.
- **Rank 15, small-model routing, has stronger evidence.**
  - On Stagehand's hardbench, Haiku 5.5 and GPT-6 Luna reach 74% at $0.068 and $0.0225 a task, against 89% at $0.51 for Opus 5.5.
  - Anthropic markets Haiku 5.5 for browser use.
  - #226's "measure the suite on Haiku 5.5 and gpt-6-luna" experiment is now the cheapest high-value run in that report. It belongs in Phase 0, not rank 15.
  - Routing policy still lives in nix-hosts.
- **D10, local models and media.**
  - Recommend Apple's SpeechAnalyzer first: 0 GB in live-web, a system-managed asset, and better than Whisper Small on English in one secondary benchmark.
  - Keep whisper.cpp as the fallback for locales SpeechAnalyzer lacks and for non-macOS hosts.
  - The "no multi-gigabyte vision model" recommendation stands. Nothing useful fits beside the browser in 24 GiB. Holo4-35B-A3B needs 22.2 GB, and Holo4-27B is non-commercial.
- **D1 and rank 12, install for other people.**
  - OpenAI Plugins now accepts Claude Code plugins, so one plugin reaches Claude Code, Codex and ChatGPT desktop.
  - Both big harnesses still need a Unix-socket allowlist, but in Claude Code a project settings file can carry it. The README-only dogfood should test that.
  - Systima's 33k-token Claude Code overhead and Pi's 40% leaner codemode support #226: the harness context is the largest lever after model choice.
- **WebMCP stays deferred.** Nothing in Firefox moves before the Chromium switch. If the switch happens, Playwright `page.webmcp` gives a driver path with no injected script. ChatGPT Desktop and Brave show that clients, not only sites, are adopting it.
- **Perception, rank 8.** Program-state-first research (ASIL, StateAct) and zoom grounding (InnerZoom, LookAgain) support #219 A's design. Vendors' high-resolution tiers make arbitrary-region zoom cheaper than full high-resolution frames: 1,334 tokens per 1280×800 crop, against 2,691 for a full 1080p frame. No ranking change.
- **Competitor framing.** ChatGPT Work confirms consequential actions and keeps sign-in values out of the model's view, as Gemini in Chrome does per #223. This makes ranks 1–2 table stakes, not differentiators. ChatGPT Work cannot use the user's own browser, which is live-web's distinguishing reach. Claude's background computer use can, by driving the user's own apps in hidden windows, but it asks per app and is a desktop beta, not a headless broker with pacing and handoff.

## 4. Queries run

All live-web calls used `--private`. Searches ran through `live-web search`. Searches and fetches are listed in the order they ran.

**Searches before the false block (8)**

1. `computer use model release October 2026`
2. `Anthropic Claude computer use September 2026`
3. `OpenAI DevDay 2026 computer use agents`
4. `Gemini 4 computer use launch`
5. `Qwen VL GUI agent release August 2026`
6. `Gemini 4 Carbon October 28 2026`
7. `WebMCP origin trial extended Chrome 157`
8. `WebMCP Firefox Nightly prototype September 2026`

A ninth, `WebMCP adoption sites October 2026`, was refused. At 19:45 UTC live-web reported `site_cooling_down` for DuckDuckGo and Bing. The cause was a live-web classification bug, not the engines: a results page that mentioned a bot-protection vendor's name was taken for that vendor's puzzle ([#230](https://github.com/grisetio/live-web/issues/230)). Searching stopped until the cooldown expired at about 20:00 UTC.

**Searches after the cooldown, at most one a minute, with no bot-protection vendor names**

9. `WebMCP origin trial extended beyond Chrome 156`
10. `WebMCP sites registerTool adoption count October 2026`
11. `Qwen-UI-Agent weights license Hugging Face 7B 27B`
12. `Anthropic background computer use Claude Code Cowork announcement`, then a fetch of the Claude support article on computer use in Cowork (`--find background|macOS|Windows|beta`)

**Fetches (`live-web fetch --private`, with `--find` where noted)**

- aireleasetracker.com releases for July–October 2026
- anthropic.com/news, the Claude platform release notes (`--find computer|browser|image|screenshot|zoom|vision`), the Haiku 5.5 announcement, Claude vision docs, the browser use tool docs
- OpenAI DevDay 2026 recap, the images and vision guide, the computer-use guide, the bots page (`--find ChatGPT-User|sign`), the apps-sdk redirect, Plugins "build", the Claude plugin submission guide
- ai.google.dev computer use docs
- Hugging Face model cards: xlangai/Qwen-CUA, Hcompany/Holotron4-30B-A3B, Tongyi-MAI/MAI-Gym-9B, and the Qwen-UI-Agent project page
- Chrome WebMCP origin trial blog, Bugzilla 2018306
- MDN Firefox 155–159 release notes (`--find WebDriver|BiDi|Marionette|headless|CDP`)
- playwright.dev Credentials class (`--find firefox`)
- MCP roadmap post (2026-08-22), MCP 2026-07-28 post, Earendil "You said no MCP"
- code.claude.com changelog (`--find sandbox|socket|skill|plugin|context|token|AGENTS|deferred|tool search`), sandboxing doc and settings reference (`--find unix`)
- learn.chatgpt.com Codex config reference (`--find unix|socket|loopback|localhost`), learn.chatgpt.com/docs/browser
- stagehand.dev/evals, trycua/cua README (`--find S1`), awlevin/typesafe-computer-use, Systima's token-overhead post
- The Verge on the Atlas sunset, Willison on ChatGPT Work, the Claude in Chrome support page, the get-inscribe and Lyonesse SpeechAnalyzer benchmarks
- acceptmarkdown.com

**APIs (curl or `gh api`)**

- **Hugging Face models** by name: UI-TARS, Holo, OpenCUA, GUI-Owl, Qwen-UI-Agent, Fara, MolmoWeb, AutoGLM, GLM-5V, UI-Venus, GTA1, computer-use, web-agent, GUI-agent.
- **Hugging Face models** by author: ByteDance-Seed, Hcompany, xlangai, mPLUG, Tongyi-MAI, Qwen, microsoft, allenai, zai-org, inclusionAI, Salesforce, google, nvidia, mlx-community, openbmb, moonshotai.
- **Hugging Face file trees**, for sizes: Holo4 GGUF, UI-Venus-2-9B MLX, Fara1.5-4B, MolmoWeb-4B.
- **Hugging Face papers**, published on or after 2026-06-15:
  - Queries: `web agent stale observation`, `web agent accessibility tree screenshot observation`, `GUI agent set-of-mark grounding`, `web agent site map memory`, `computer use agent observation diff`, `GUI grounding zoom high resolution`.
  - Then abstracts for the nine papers cited above.
- **HN Algolia**, stories since 2026-06-15 with more than 20 points: `computer use`, `browser agent`, `WebMCP`, `Playwright`, `Camoufox`, `Firefox`, `MCP`, `llms.txt`, `NLWeb`, `A2A`, `Claude Code`, `Codex`, `Pi agent`, `agent skills`, `sandbox`, `ChatGPT Atlas`, `Comet`, `MCP Apps`, `Apps SDK`, `MLX`, `whisper`, `speech to text`, `Qwen`, `accessibility tree`, `screenshot`, `WebDriver BiDi`, `headless`, `fingerprint`.
- **GitHub releases**: microsoft/playwright, daijro/camoufox, coryking/camoufox, adryfish/fingerprint-chromium, vercel-labs/agent-browser, microsoft/playwright-mcp, ChromeDevTools/chrome-devtools-mcp, anthropics/claude-code, openai/codex, earendil-works/pi, modelcontextprotocol/modelcontextprotocol, modelcontextprotocol/ext-apps, a2aproject/A2A, nlweb-ai/NLWeb, AnswerDotAI/llms-txt, ggml-org/whisper.cpp, lightpanda-io/browser, CloakHQ/CloakBrowser, Kaliiiiiiiiii-Vinyzu/patchright, rebrowser/rebrowser-patches, ultrafunkamsterdam/nodriver, apify/fingerprint-suite.
- **GitHub detail**:
  - Camoufox: release bodies beta.36–beta.40, repository metadata and commit authors, issue #847, open `regression` issues, PRs #852, #864 and #911.
  - Playwright release bodies v1.62.0–v1.64.1, Pi release bodies v1.0.0–v1.4.0, ext-apps v2.0.0 body.
  - Repository metadata for NLWeb, llms-txt and A2A.
  - WebMCP `implementation-status.md` and commits, mozilla/standards-positions#1412, WebKit/standards-positions#670.
- **PyPI**: camoufox (including 0.5.9b5 `requires_dist`), playwright.
- **Mozilla product-details**: `firefox_versions.json`, `firefox_history_major_releases.json`.
- **Chrome Status**: feature 5117755740913664. **chromiumdash**: current Stable for Mac.
- **Apple documentation JSON** (`developer.apple.com/tutorials/data/…`) for SpeechAnalyzer, SpeechTranscriber and AssetInventory. These are documentation pages served as JSON. They were fetched before the orchestrator restated that curl is API-only, and not repeated afterwards.
- **arXiv** export API: HTTP 429 twice at about 19:55 UTC. It was not retried. The Hugging Face papers API, which indexes arXiv, was used instead.

## Unverified

- Gemini 4 Carbon's benchmarks, GPT-6.1 Terra's release date, and the Claude background computer-use date rest on secondary sources.
- Whether `ChatGPT-User` traffic is signed anywhere OpenAI did not document.
- No model was run locally, and no benchmark figure here was reproduced.
- The hCaptcha rejection in #847 is one reporter's site plus the maintainers' diagnosis. live-web's own journal was not consulted.
